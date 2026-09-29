#include <IOSurface/IOSurface.h>
#include <mach/mach.h>
#include <mach/mach_param.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Limen's per-launch parent/child rendezvous. The parent temporarily places
// one send right in an otherwise-unused registered-port slot while spawning the
// VMM, then immediately restores its original registered-port table. The child
// receives only this capability; there is no global service name or IOSurface ID.

enum {
    ASTERION_RELAY_OK = 0,
    ASTERION_RELAY_INVALID_ARGUMENT = 1,
    ASTERION_RELAY_MACH_FAILURE = 2,
    ASTERION_RELAY_TOO_LARGE = 3,
    ASTERION_RELAY_STOPPED = 4,
    ASTERION_RELAY_NO_FREE_SLOT = 5,
};

enum {
    RELAY_MESSAGE_ID = 0x4153524c, // 'ASRL'
    RELAY_STOP_ID = 0x41535354,    // 'ASST'
    RELAY_MAX_PAYLOAD = 256 * 1024,
    RELAY_TIMEOUT_MS = 5000,
};

typedef struct {
    mach_port_t receive_port;
} RelayServer;

typedef struct {
    mach_port_t server_port;
} RelayClient;

typedef struct {
    mach_port_array_t original_ports;
    mach_msg_type_number_t original_count;
    int installed;
} RelayInheritance;

typedef struct {
    mach_msg_header_t header;
    uint32_t length;
    uint8_t payload[];
} PlainMessage;

typedef struct {
    mach_msg_header_t header;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t surface;
    uint32_t length;
    uint8_t payload[];
} SurfaceMessage;

static int valid_payload(const uint8_t *payload, size_t length) {
    return length <= RELAY_MAX_PAYLOAD && (length == 0 || payload != NULL);
}

static size_t aligned_message_size(size_t base, size_t payload) {
    return (base + payload + 3u) & ~(size_t)3u;
}

static void release_port_array(mach_port_array_t ports, mach_msg_type_number_t count) {
    if (ports == NULL) return;
    for (mach_msg_type_number_t i = 0; i < count; ++i) {
        if (ports[i] != MACH_PORT_NULL) {
            (void)mach_port_deallocate(mach_task_self(), ports[i]);
        }
    }
    (void)vm_deallocate(
        mach_task_self(), (vm_address_t)ports, (vm_size_t)(count * sizeof(mach_port_t)));
}

void *asterion_mach_relay_server_create(void) {
    RelayServer *server = calloc(1, sizeof(*server));
    if (server == NULL) return NULL;
    kern_return_t kr = mach_port_allocate(
        mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &server->receive_port);
    if (kr != KERN_SUCCESS) {
        free(server);
        return NULL;
    }
    kr = mach_port_insert_right(
        mach_task_self(), server->receive_port, server->receive_port,
        MACH_MSG_TYPE_MAKE_SEND);
    if (kr != KERN_SUCCESS) {
        (void)mach_port_destruct(mach_task_self(), server->receive_port, 1, 0);
        free(server);
        return NULL;
    }
    return server;
}

void asterion_mach_relay_server_destroy(void *opaque) {
    RelayServer *server = (RelayServer *)opaque;
    if (server == NULL) return;
    if (server->receive_port != MACH_PORT_NULL) {
        (void)mach_port_destruct(mach_task_self(), server->receive_port, 1, 0);
    }
    free(server);
}

int asterion_mach_relay_install_for_spawn(
    void *opaque, uint32_t *slot_out, void **inheritance_out) {
    RelayServer *server = (RelayServer *)opaque;
    if (server == NULL || slot_out == NULL || inheritance_out == NULL) {
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }
    mach_port_array_t current = NULL;
    mach_msg_type_number_t count = 0;
    kern_return_t kr = mach_ports_lookup(mach_task_self(), &current, &count);
    if (kr != KERN_SUCCESS || current == NULL || count == 0 ||
        count > TASK_PORT_REGISTER_MAX) {
        if (current != NULL) release_port_array(current, count);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    uint32_t slot = UINT32_MAX;
    for (mach_msg_type_number_t i = 0; i < count; ++i) {
        if (current[i] == MACH_PORT_NULL) {
            slot = i;
            break;
        }
    }
    if (slot == UINT32_MAX) {
        release_port_array(current, count);
        return ASTERION_RELAY_NO_FREE_SLOT;
    }

    mach_port_t replacement[TASK_PORT_REGISTER_MAX] = {MACH_PORT_NULL};
    for (mach_msg_type_number_t i = 0; i < count; ++i) {
        replacement[i] = current[i];
    }
    replacement[slot] = server->receive_port;
    kr = mach_ports_register(mach_task_self(), replacement, count);
    if (kr != KERN_SUCCESS) {
        release_port_array(current, count);
        return ASTERION_RELAY_MACH_FAILURE;
    }

    RelayInheritance *inheritance = calloc(1, sizeof(*inheritance));
    if (inheritance == NULL) {
        (void)mach_ports_register(mach_task_self(), current, count);
        release_port_array(current, count);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    inheritance->original_ports = current;
    inheritance->original_count = count;
    inheritance->installed = 1;
    *slot_out = slot;
    *inheritance_out = inheritance;
    return ASTERION_RELAY_OK;
}

int asterion_mach_relay_restore_after_spawn(void *opaque) {
    RelayInheritance *inheritance = (RelayInheritance *)opaque;
    if (inheritance == NULL) return ASTERION_RELAY_INVALID_ARGUMENT;
    int status = ASTERION_RELAY_OK;
    if (inheritance->installed) {
        kern_return_t kr = mach_ports_register(
            mach_task_self(), inheritance->original_ports, inheritance->original_count);
        if (kr != KERN_SUCCESS) status = ASTERION_RELAY_MACH_FAILURE;
        inheritance->installed = 0;
    }
    release_port_array(inheritance->original_ports, inheritance->original_count);
    free(inheritance);
    return status;
}

void *asterion_mach_relay_client_connect(uint32_t slot) {
    mach_port_array_t ports = NULL;
    mach_msg_type_number_t count = 0;
    kern_return_t kr = mach_ports_lookup(mach_task_self(), &ports, &count);
    if (kr != KERN_SUCCESS || ports == NULL || slot >= count ||
        ports[slot] == MACH_PORT_NULL) {
        if (ports != NULL) release_port_array(ports, count);
        return NULL;
    }
    RelayClient *client = calloc(1, sizeof(*client));
    if (client == NULL) {
        release_port_array(ports, count);
        return NULL;
    }
    client->server_port = ports[slot];
    ports[slot] = MACH_PORT_NULL; // transfer this lookup reference to RelayClient.
    release_port_array(ports, count);
    return client;
}

void asterion_mach_relay_client_disconnect(void *opaque) {
    RelayClient *client = (RelayClient *)opaque;
    if (client == NULL) return;
    if (client->server_port != MACH_PORT_NULL) {
        (void)mach_port_deallocate(mach_task_self(), client->server_port);
    }
    free(client);
}

int asterion_mach_relay_server_wake(void *opaque) {
    RelayServer *server = (RelayServer *)opaque;
    if (server == NULL) return ASTERION_RELAY_INVALID_ARGUMENT;
    mach_msg_header_t header = {0};
    header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
    header.msgh_size = (mach_msg_size_t)sizeof(header);
    header.msgh_remote_port = server->receive_port;
    header.msgh_id = RELAY_STOP_ID;
    mach_msg_return_t mr = mach_msg(
        &header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, header.msgh_size, 0,
        MACH_PORT_NULL, RELAY_TIMEOUT_MS, MACH_PORT_NULL);
    return mr == MACH_MSG_SUCCESS ? ASTERION_RELAY_OK : ASTERION_RELAY_MACH_FAILURE;
}

int asterion_mach_relay_receive(
    void *opaque, uint8_t *payload, size_t capacity, size_t *length_out,
    uint32_t *reply_port_out) {
    RelayServer *server = (RelayServer *)opaque;
    if (server == NULL || payload == NULL || length_out == NULL ||
        reply_port_out == NULL || capacity == 0) {
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }
    size_t allocation = sizeof(PlainMessage) + RELAY_MAX_PAYLOAD + 512;
    PlainMessage *message = calloc(1, allocation);
    if (message == NULL) return ASTERION_RELAY_MACH_FAILURE;
    mach_msg_return_t mr = mach_msg(
        &message->header, MACH_RCV_MSG, 0, (mach_msg_size_t)allocation,
        server->receive_port, MACH_MSG_TIMEOUT_NONE, MACH_PORT_NULL);
    if (mr != MACH_MSG_SUCCESS) {
        free(message);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    if (message->header.msgh_id == RELAY_STOP_ID) {
        free(message);
        return ASTERION_RELAY_STOPPED;
    }
    if (message->header.msgh_id != RELAY_MESSAGE_ID ||
        (message->header.msgh_bits & MACH_MSGH_BITS_COMPLEX) != 0 ||
        message->header.msgh_size < sizeof(PlainMessage)) {
        free(message);
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }
    size_t length = message->length;
    size_t available = message->header.msgh_size - sizeof(PlainMessage);
    if (length > available || length > capacity || length > RELAY_MAX_PAYLOAD) {
        free(message);
        return ASTERION_RELAY_TOO_LARGE;
    }
    memcpy(payload, message->payload, length);
    *length_out = length;
    *reply_port_out = message->header.msgh_remote_port;
    free(message);
    return ASTERION_RELAY_OK;
}

int asterion_mach_relay_reply(
    uint32_t reply_port, const uint8_t *payload, size_t length, void *surface) {
    if (reply_port == MACH_PORT_NULL || !valid_payload(payload, length)) {
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }
    if (surface == NULL) {
        size_t size = aligned_message_size(sizeof(PlainMessage), length);
        PlainMessage *message = calloc(1, size);
        if (message == NULL) return ASTERION_RELAY_MACH_FAILURE;
        message->header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0);
        message->header.msgh_size = (mach_msg_size_t)size;
        message->header.msgh_remote_port = (mach_port_t)reply_port;
        message->header.msgh_id = RELAY_MESSAGE_ID;
        message->length = (uint32_t)length;
        memcpy(message->payload, payload, length);
        mach_msg_return_t mr = mach_msg(
            &message->header, MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            message->header.msgh_size, 0, MACH_PORT_NULL, RELAY_TIMEOUT_MS,
            MACH_PORT_NULL);
        if (mr != MACH_MSG_SUCCESS) {
            fprintf(stderr,
                    "Limen relay plain reply failed: mach=%d port=%u size=%u\\n",
                    mr, (unsigned)reply_port, message->header.msgh_size);
        }
        free(message);
        return mr == MACH_MSG_SUCCESS ? ASTERION_RELAY_OK : ASTERION_RELAY_MACH_FAILURE;
    }

    mach_port_t surface_port = IOSurfaceCreateMachPort((IOSurfaceRef)surface);
    if (surface_port == MACH_PORT_NULL) return ASTERION_RELAY_MACH_FAILURE;
    size_t size = aligned_message_size(sizeof(SurfaceMessage), length);
    SurfaceMessage *message = calloc(1, size);
    if (message == NULL) {
        (void)mach_port_deallocate(mach_task_self(), surface_port);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    message->header.msgh_bits = MACH_MSGH_BITS_COMPLEX |
        MACH_MSGH_BITS(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0);
    message->header.msgh_size = (mach_msg_size_t)size;
    message->header.msgh_remote_port = (mach_port_t)reply_port;
    message->header.msgh_id = RELAY_MESSAGE_ID;
    message->body.msgh_descriptor_count = 1;
    message->surface.name = surface_port;
    message->surface.disposition = MACH_MSG_TYPE_MOVE_SEND;
    message->surface.type = MACH_MSG_PORT_DESCRIPTOR;
    message->length = (uint32_t)length;
    memcpy(message->payload, payload, length);
    mach_msg_return_t mr = mach_msg(
        &message->header, MACH_SEND_MSG | MACH_SEND_TIMEOUT,
        message->header.msgh_size, 0, MACH_PORT_NULL, RELAY_TIMEOUT_MS,
        MACH_PORT_NULL);
    if (mr != MACH_MSG_SUCCESS) {
        fprintf(stderr,
                "Limen relay surface reply failed: mach=%d port=%u surface_port=%u size=%u\\n",
                mr, (unsigned)reply_port, (unsigned)surface_port,
                message->header.msgh_size);
        (void)mach_port_deallocate(mach_task_self(), surface_port);
    }
    free(message);
    return mr == MACH_MSG_SUCCESS ? ASTERION_RELAY_OK : ASTERION_RELAY_MACH_FAILURE;
}

int asterion_mach_relay_call(
    void *opaque, const uint8_t *request, size_t request_length,
    uint8_t *response, size_t response_capacity, size_t *response_length,
    void **surface_out) {
    RelayClient *client = (RelayClient *)opaque;
    if (client == NULL || response == NULL || response_length == NULL ||
        surface_out == NULL || !valid_payload(request, request_length) ||
        response_capacity == 0) {
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }
    *surface_out = NULL;
    *response_length = 0;
    mach_port_t reply = MACH_PORT_NULL;
    kern_return_t kr = mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &reply);
    if (kr != KERN_SUCCESS) return ASTERION_RELAY_MACH_FAILURE;

    size_t request_size = aligned_message_size(sizeof(PlainMessage), request_length);
    PlainMessage *outgoing = calloc(1, request_size);
    if (outgoing == NULL) {
        (void)mach_port_destruct(mach_task_self(), reply, 0, 0);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    outgoing->header.msgh_bits = MACH_MSGH_BITS(
        MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
    outgoing->header.msgh_size = (mach_msg_size_t)request_size;
    outgoing->header.msgh_remote_port = client->server_port;
    outgoing->header.msgh_local_port = reply;
    outgoing->header.msgh_id = RELAY_MESSAGE_ID;
    outgoing->length = (uint32_t)request_length;
    memcpy(outgoing->payload, request, request_length);
    mach_msg_return_t mr = mach_msg(
        &outgoing->header, MACH_SEND_MSG | MACH_SEND_TIMEOUT,
        outgoing->header.msgh_size, 0, MACH_PORT_NULL, RELAY_TIMEOUT_MS,
        MACH_PORT_NULL);
    free(outgoing);
    if (mr != MACH_MSG_SUCCESS) {
        fprintf(stderr,
                "Limen relay request send failed: mach=%d server_port=%u reply_port=%u size=%u\\n",
                mr, (unsigned)client->server_port, (unsigned)reply,
                (unsigned)request_size);
        (void)mach_port_destruct(mach_task_self(), reply, 0, 0);
        return ASTERION_RELAY_MACH_FAILURE;
    }

    size_t allocation = sizeof(SurfaceMessage) + RELAY_MAX_PAYLOAD + 512;
    SurfaceMessage *incoming = calloc(1, allocation);
    if (incoming == NULL) {
        (void)mach_port_destruct(mach_task_self(), reply, 0, 0);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    mr = mach_msg(
        &incoming->header, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0,
        (mach_msg_size_t)allocation, reply, RELAY_TIMEOUT_MS, MACH_PORT_NULL);
    (void)mach_port_destruct(mach_task_self(), reply, 0, 0);
    if (mr != MACH_MSG_SUCCESS) {
        fprintf(stderr,
                "Limen relay response receive failed: mach=%d reply_port=%u\\n",
                mr, (unsigned)reply);
        free(incoming);
        return ASTERION_RELAY_MACH_FAILURE;
    }
    if (incoming->header.msgh_id != RELAY_MESSAGE_ID) {
        free(incoming);
        return ASTERION_RELAY_INVALID_ARGUMENT;
    }

    uint32_t length = 0;
    const uint8_t *payload = NULL;
    if ((incoming->header.msgh_bits & MACH_MSGH_BITS_COMPLEX) != 0) {
        if (incoming->body.msgh_descriptor_count != 1 ||
            incoming->surface.type != MACH_MSG_PORT_DESCRIPTOR ||
            incoming->surface.name == MACH_PORT_NULL ||
            incoming->header.msgh_size < sizeof(SurfaceMessage)) {
            free(incoming);
            return ASTERION_RELAY_INVALID_ARGUMENT;
        }
        length = incoming->length;
        payload = incoming->payload;
        IOSurfaceRef imported = IOSurfaceLookupFromMachPort(incoming->surface.name);
        (void)mach_port_deallocate(mach_task_self(), incoming->surface.name);
        if (imported == NULL) {
            free(incoming);
            return ASTERION_RELAY_MACH_FAILURE;
        }
        *surface_out = imported;
        if (length > incoming->header.msgh_size - sizeof(SurfaceMessage)) {
            CFRelease(imported);
            *surface_out = NULL;
            free(incoming);
            return ASTERION_RELAY_INVALID_ARGUMENT;
        }
    } else {
        PlainMessage *plain = (PlainMessage *)incoming;
        if (incoming->header.msgh_size < sizeof(PlainMessage)) {
            free(incoming);
            return ASTERION_RELAY_INVALID_ARGUMENT;
        }
        length = plain->length;
        payload = plain->payload;
        if (length > incoming->header.msgh_size - sizeof(PlainMessage)) {
            free(incoming);
            return ASTERION_RELAY_INVALID_ARGUMENT;
        }
    }
    if (length > response_capacity || length > RELAY_MAX_PAYLOAD) {
        if (*surface_out != NULL) {
            CFRelease((IOSurfaceRef)*surface_out);
            *surface_out = NULL;
        }
        free(incoming);
        return ASTERION_RELAY_TOO_LARGE;
    }
    memcpy(response, payload, length);
    *response_length = length;
    free(incoming);
    return ASTERION_RELAY_OK;
}
