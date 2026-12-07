/* Headless Xwayland Present fixture. Run under Weston with Xwayland -shm. */
#define _POSIX_C_SOURCE 200809L

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <xcb/present.h>

enum { frames = 5 };

static xcb_connection_t *connection;
static xcb_special_event_t *events;
static xcb_window_t window;
static xcb_pixmap_t pixmaps[frames];
static uint32_t serial;
static const char *pacing_socket = "limen-xwayland-pacing.sock";

static uint64_t
now_ms(void)
{
    struct timespec now;
    assert(clock_gettime(CLOCK_MONOTONIC, &now) == 0);
    return (uint64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static void
wait_ms(unsigned ms)
{
    struct timespec delay = { .tv_sec = ms / 1000, .tv_nsec = ms % 1000 * 1000000 };
    assert(nanosleep(&delay, NULL) == 0);
}

static void
lease(unsigned char hz, size_t length)
{
    unsigned char bytes[] = { hz, 0 };
    struct sockaddr_un address = { .sun_family = AF_UNIX };
    int size = snprintf(address.sun_path, sizeof(address.sun_path),
                        "%s/%s", getenv("XDG_RUNTIME_DIR"), pacing_socket);
    assert(size > 0 && (size_t)size < sizeof(address.sun_path));
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    assert(fd >= 0);
    assert(sendto(fd, bytes, length, 0, (struct sockaddr *)&address,
                  sizeof(address)) == (ssize_t)length);
    close(fd);
}

static void
queue(uint32_t options, unsigned count)
{
    for (unsigned i = 0; i < count; ++i) {
        xcb_present_pixmap(connection, window, pixmaps[i], ++serial, 0, 0, 0, 0,
                           0, 0, 0, XCB_PRESENT_OPTION_COPY | options, 0, 0, 0, 0, NULL);
    }
    assert(xcb_flush(connection) > 0);
}

static void
collect(const char *label, unsigned count, unsigned minimum_gap, unsigned max_span,
        int restore_after_first)
{
    unsigned idle = 0, complete = 0;
    uint64_t started = now_ms(), first_idle = 0, last_idle = 0, min_gap = UINT64_MAX;
    uint32_t first_serial = serial - count + 1;
    unsigned completions = 0;
    while (idle < count || complete < count) {
        xcb_generic_event_t *raw = xcb_wait_for_special_event(connection, events);
        assert(raw);
        xcb_present_generic_event_t *event = (void *)raw;
        if (event->evtype == XCB_PRESENT_IDLE_NOTIFY) {
            xcb_present_idle_notify_event_t *notification = (void *)raw;
            assert(idle < count && notification->serial == first_serial + idle);
            uint64_t now = now_ms();
            if (idle) {
                uint64_t gap = now - last_idle;
                if (gap < min_gap)
                    min_gap = gap;
            } else {
                first_idle = now;
                if (restore_after_first)
                    lease(0, 1);
            }
            last_idle = now;
            ++idle;
        } else if (event->evtype == XCB_PRESENT_COMPLETE_NOTIFY) {
            xcb_present_complete_notify_event_t *notification = (void *)raw;
            assert(notification->kind == XCB_PRESENT_COMPLETE_KIND_PIXMAP);
            assert(notification->serial >= first_serial &&
                   notification->serial < first_serial + count);
            unsigned bit = 1U << (notification->serial - first_serial);
            assert(!(completions & bit));
            completions |= bit;
            ++complete;
        }
        free(raw);
    }
    printf("%s idle=%u complete=%u min_idle_gap_ms=%llu idle_span_ms=%llu total_ms=%llu\n",
           label, idle, complete, (unsigned long long)(count > 1 ? min_gap : 0),
           (unsigned long long)(last_idle - first_idle),
           (unsigned long long)(now_ms() - started));
    fflush(stdout);
    assert(count <= 1 || min_gap >= minimum_gap);
    assert(last_idle - first_idle < max_span);
    assert(now_ms() - started < max_span);
}

int
main(int argc, char **argv)
{
    assert(argc <= 2);
    if (argc == 2)
        pacing_socket = argv[1];
    connection = xcb_connect(NULL, NULL);
    assert(!xcb_connection_has_error(connection));
    xcb_screen_t *screen = xcb_setup_roots_iterator(xcb_get_setup(connection)).data;
    window = xcb_generate_id(connection);
    xcb_create_window(connection, XCB_COPY_FROM_PARENT, window, screen->root,
                      0, 0, 128, 128, 0, XCB_WINDOW_CLASS_INPUT_OUTPUT,
                      screen->root_visual, 0, NULL);
    for (unsigned i = 0; i < frames; ++i) {
        pixmaps[i] = xcb_generate_id(connection);
        xcb_create_pixmap(connection, screen->root_depth, pixmaps[i], window, 128, 128);
    }
    xcb_map_window(connection, window);

    xcb_present_event_t event_id = xcb_generate_id(connection);
    uint32_t stamp = 0;
    events = xcb_register_for_special_xge(connection, &xcb_present_id, event_id, &stamp);
    assert(events);
    xcb_void_cookie_t selected = xcb_present_select_input_checked(connection, event_id, window,
        XCB_PRESENT_EVENT_MASK_COMPLETE_NOTIFY | XCB_PRESENT_EVENT_MASK_IDLE_NOTIFY);
    assert(!xcb_request_check(connection, selected));
    wait_ms(100);

    queue(XCB_PRESENT_OPTION_ASYNC, frames);
    collect("visible async copy", frames, 0, 300, 0);

    lease(10, 1);
    wait_ms(30);
    lease(0, 2);
    lease(31, 1);
    queue(XCB_PRESENT_OPTION_ASYNC, frames);
    collect("hidden async copy", frames, 90, 800, 0);

    lease(10, 1);
    queue(0, frames);
    collect("hidden MSC copy", frames, 90, 800, 0);

    lease(0, 1);
    wait_ms(30);
    queue(XCB_PRESENT_OPTION_ASYNC, 1);
    collect("visible reset", 1, 0, 300, 0);
    lease(1, 1);
    wait_ms(30);
    queue(XCB_PRESENT_OPTION_ASYNC, frames);
    collect("restore flush at 1 Hz", frames, 0, 300, 1);

    lease(10, 1);
    wait_ms(3100);
    queue(XCB_PRESENT_OPTION_ASYNC, frames);
    collect("expired lease", frames, 0, 300, 0);

    xcb_unregister_for_special_event(connection, events);
    xcb_disconnect(connection);
    return 0;
}
