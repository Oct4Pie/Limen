// The low-level XPC bootstrap deliberately has a tiny C boundary. Rust owns
// the typed launch/presentation messages; libxpc owns service activation and
// secure capability transfer.

#include <dispatch/dispatch.h>
#include <CoreFoundation/CoreFoundation.h>
#include <IOSurface/IOSurface.h>
#include <stdint.h>
#include <unistd.h>
#include <xpc/xpc.h>

enum {
    ASTERION_XPC_OK = 0,
    ASTERION_XPC_BAD_REPLY = 1,
    ASTERION_XPC_NO_REPLY = 2,
    ASTERION_XPC_TIMED_OUT = 3,
    ASTERION_XPC_INVALID_ARGUMENT = 4,
};

static const char *const OPERATION_KEY = "operation";
static const char *const OPERATION_PING = "ping";
static const char *const OPERATION_SURFACE_ECHO = "surface-echo";
static const char *const STATUS_KEY = "status";
static const char *const STATUS_READY = "ready";
static const char *const PID_KEY = "pid";
static const char *const SURFACE_KEY = "surface";
static const int64_t PING_TIMEOUT_NANOSECONDS = 5LL * NSEC_PER_SEC;

static IOSurfaceRef create_bgra_surface(uint32_t width, uint32_t height) {
    if (width == 0 || height == 0 || width > INT32_MAX / 4 || height > INT32_MAX) {
        return NULL;
    }
    int32_t values[] = {
        (int32_t)width,
        (int32_t)height,
        0x42475241,  // 'BGRA'
        4,
        (int32_t)(width * 4),
    };
    const CFStringRef keys[] = {
        kIOSurfaceWidth,
        kIOSurfaceHeight,
        kIOSurfacePixelFormat,
        kIOSurfaceBytesPerElement,
        kIOSurfaceBytesPerRow,
    };
    CFNumberRef numbers[sizeof(values) / sizeof(values[0])] = {NULL};
    for (size_t index = 0; index < sizeof(values) / sizeof(values[0]); ++index) {
        numbers[index] = CFNumberCreate(NULL, kCFNumberSInt32Type, &values[index]);
        if (numbers[index] == NULL) {
            while (index > 0) {
                --index;
                CFRelease(numbers[index]);
            }
            return NULL;
        }
    }
    const void *dictionary_values[sizeof(numbers) / sizeof(numbers[0])];
    for (size_t index = 0; index < sizeof(numbers) / sizeof(numbers[0]); ++index) {
        dictionary_values[index] = numbers[index];
    }
    CFDictionaryRef properties = CFDictionaryCreate(
        NULL, (const void **)keys, dictionary_values,
        (CFIndex)(sizeof(keys) / sizeof(keys[0])),
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    for (size_t index = 0; index < sizeof(numbers) / sizeof(numbers[0]); ++index) {
        CFRelease(numbers[index]);
    }
    if (properties == NULL) {
        return NULL;
    }
    IOSurfaceRef surface = IOSurfaceCreate(properties);
    CFRelease(properties);
    return surface;
}

int asterion_xpc_ping_vmm_service(const char *service_name, int32_t *pid) {
    xpc_connection_t connection = xpc_connection_create(
        service_name, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
    if (connection == NULL) {
        return ASTERION_XPC_NO_REPLY;
    }
    xpc_connection_set_event_handler(connection, ^(xpc_object_t event) {
        (void)event;
    });
    xpc_connection_resume(connection);

    xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(request, OPERATION_KEY, OPERATION_PING);
    dispatch_semaphore_t completion = dispatch_semaphore_create(0);
    __block int status = ASTERION_XPC_NO_REPLY;
    __block int32_t service_pid = 0;
    xpc_connection_send_message_with_reply(
        connection, request, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0),
        ^(xpc_object_t reply) {
            if (reply != NULL && xpc_get_type(reply) == XPC_TYPE_DICTIONARY &&
                xpc_dictionary_get_string(reply, STATUS_KEY) != NULL &&
                __builtin_strcmp(xpc_dictionary_get_string(reply, STATUS_KEY), STATUS_READY) == 0) {
                int64_t received_pid = xpc_dictionary_get_int64(reply, PID_KEY);
                if (received_pid > 0 && received_pid <= INT32_MAX) {
                    service_pid = (int32_t)received_pid;
                    status = ASTERION_XPC_OK;
                } else {
                    status = ASTERION_XPC_BAD_REPLY;
                }
            }
            dispatch_semaphore_signal(completion);
        });
    if (dispatch_semaphore_wait(
            completion,
            dispatch_time(DISPATCH_TIME_NOW, PING_TIMEOUT_NANOSECONDS)) != 0) {
        status = ASTERION_XPC_TIMED_OUT;
    } else if (status == ASTERION_XPC_OK) {
        *pid = service_pid;
    }
    xpc_release(request);
    xpc_connection_cancel(connection);
    xpc_release(connection);
    return status;
}

int asterion_xpc_round_trip_surface(
    const char *service_name, uint32_t width, uint32_t height) {
    IOSurfaceRef surface = create_bgra_surface(width, height);
    if (surface == NULL) {
        return ASTERION_XPC_INVALID_ARGUMENT;
    }
    xpc_connection_t connection = xpc_connection_create(
        service_name, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
    if (connection == NULL) {
        CFRelease(surface);
        return ASTERION_XPC_NO_REPLY;
    }
    xpc_connection_set_event_handler(connection, ^(xpc_object_t event) {
        (void)event;
    });
    xpc_connection_resume(connection);

    xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(request, OPERATION_KEY, OPERATION_SURFACE_ECHO);
    xpc_object_t surface_object = IOSurfaceCreateXPCObject(surface);
    xpc_dictionary_set_value(request, SURFACE_KEY, surface_object);
    xpc_release(surface_object);
    CFRelease(surface);

    dispatch_semaphore_t completion = dispatch_semaphore_create(0);
    __block int status = ASTERION_XPC_NO_REPLY;
    xpc_connection_send_message_with_reply(
        connection, request, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0),
        ^(xpc_object_t reply) {
            if (reply != NULL && xpc_get_type(reply) == XPC_TYPE_DICTIONARY) {
                xpc_object_t echoed_object = xpc_dictionary_get_value(reply, SURFACE_KEY);
                IOSurfaceRef echoed = echoed_object == NULL ? NULL : IOSurfaceLookupFromXPCObject(echoed_object);
                if (echoed != NULL) {
                    status = IOSurfaceGetWidth(echoed) == width && IOSurfaceGetHeight(echoed) == height
                        ? ASTERION_XPC_OK
                        : ASTERION_XPC_BAD_REPLY;
                    CFRelease(echoed);
                } else {
                    status = ASTERION_XPC_BAD_REPLY;
                }
            }
            dispatch_semaphore_signal(completion);
        });
    if (dispatch_semaphore_wait(
            completion,
            dispatch_time(DISPATCH_TIME_NOW, PING_TIMEOUT_NANOSECONDS)) != 0) {
        status = ASTERION_XPC_TIMED_OUT;
    }
    xpc_release(request);
    xpc_connection_cancel(connection);
    xpc_release(connection);
    return status;
}

static void receive_request(xpc_connection_t connection, xpc_object_t event) {
    if (xpc_get_type(event) != XPC_TYPE_DICTIONARY ||
        xpc_dictionary_get_string(event, OPERATION_KEY) == NULL) {
        return;
    }
    const char *operation = xpc_dictionary_get_string(event, OPERATION_KEY);
    xpc_object_t reply = xpc_dictionary_create_reply(event);
    if (reply == NULL) {
        return;
    }
    if (__builtin_strcmp(operation, OPERATION_PING) == 0) {
        xpc_dictionary_set_string(reply, STATUS_KEY, STATUS_READY);
        xpc_dictionary_set_int64(reply, PID_KEY, (int64_t)getpid());
    } else if (__builtin_strcmp(operation, OPERATION_SURFACE_ECHO) == 0) {
        xpc_object_t surface_object = xpc_dictionary_get_value(event, SURFACE_KEY);
        IOSurfaceRef surface = surface_object == NULL ? NULL : IOSurfaceLookupFromXPCObject(surface_object);
        if (surface == NULL) {
            xpc_release(reply);
            return;
        }
        xpc_object_t echoed_object = IOSurfaceCreateXPCObject(surface);
        CFRelease(surface);
        xpc_dictionary_set_value(reply, SURFACE_KEY, echoed_object);
        xpc_release(echoed_object);
    } else {
        xpc_release(reply);
        return;
    }
    xpc_connection_send_message(connection, reply);
    xpc_release(reply);
}

static void accept_connection(xpc_connection_t connection) {
    xpc_connection_set_event_handler(connection, ^(xpc_object_t event) {
        receive_request(connection, event);
    });
    xpc_connection_resume(connection);
}

static void service_main_handler(xpc_connection_t connection) {
    accept_connection(connection);
}

int asterion_xpc_service_main(void) {
    xpc_main(service_main_handler);
    return 0;
}
