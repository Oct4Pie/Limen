#include <arpa/inet.h>
#include <errno.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <libslirp.h>

#define ASTERION_MAX_POLL_FDS 1024

typedef ssize_t (*asterion_send_packet_cb)(const uint8_t *data, size_t len, void *opaque);

struct AsterionSlirp {
    Slirp *slirp;
    SlirpConfig config;
    SlirpCb callbacks;
    asterion_send_packet_cb send_packet;
    void *opaque;
};

struct AsterionPollState {
    struct pollfd fds[ASTERION_MAX_POLL_FDS];
    int count;
};

static ssize_t asterion_send_packet(const void *buf, size_t len, void *opaque) {
    struct AsterionSlirp *state = opaque;
    if (!state || !state->send_packet) {
        return -1;
    }
    return state->send_packet(buf, len, state->opaque);
}

static void asterion_guest_error(const char *message, void *opaque) {
    (void)opaque;
    if (message) {
        fprintf(stderr, "libslirp guest error: %s\n", message);
    }
}

static int64_t asterion_clock_get_ns(void *opaque) {
    (void)opaque;
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (int64_t)ts.tv_sec * 1000000000LL + ts.tv_nsec;
}

static void asterion_register_poll_socket(slirp_os_socket socket, void *opaque) {
    (void)socket;
    (void)opaque;
}

static void asterion_unregister_poll_socket(slirp_os_socket socket, void *opaque) {
    (void)socket;
    (void)opaque;
}

static void asterion_notify(void *opaque) {
    (void)opaque;
}

static int asterion_add_poll(slirp_os_socket fd, int events, void *opaque) {
    struct AsterionPollState *state = opaque;
    if (!state || state->count >= ASTERION_MAX_POLL_FDS) {
        return -1;
    }

    short poll_events = 0;
    if (events & SLIRP_POLL_IN) {
        poll_events |= POLLIN;
    }
    if (events & SLIRP_POLL_OUT) {
        poll_events |= POLLOUT;
    }
    if (events & SLIRP_POLL_PRI) {
        poll_events |= POLLPRI;
    }

    const int index = state->count++;
    state->fds[index].fd = fd;
    state->fds[index].events = poll_events;
    state->fds[index].revents = 0;
    return index;
}

static int asterion_get_revents(int index, void *opaque) {
    struct AsterionPollState *state = opaque;
    if (!state || index < 0 || index >= state->count) {
        return 0;
    }

    const short revents = state->fds[index].revents;
    int events = 0;
    if (revents & POLLIN) {
        events |= SLIRP_POLL_IN;
    }
    if (revents & POLLOUT) {
        events |= SLIRP_POLL_OUT;
    }
    if (revents & POLLPRI) {
        events |= SLIRP_POLL_PRI;
    }
    if (revents & (POLLERR | POLLNVAL)) {
        events |= SLIRP_POLL_ERR;
    }
    if (revents & POLLHUP) {
        events |= SLIRP_POLL_HUP;
    }
    return events;
}

static int set_ipv4(struct in_addr *address, const char *text) {
    return inet_pton(AF_INET, text, address) == 1;
}

struct AsterionSlirp *asterion_slirp_new(asterion_send_packet_cb send_packet,
                                         void *opaque) {
    struct AsterionSlirp *state = calloc(1, sizeof(*state));
    if (!state) {
        return NULL;
    }

    state->send_packet = send_packet;
    state->opaque = opaque;

    state->config.version = 6;
    state->config.restricted = 0;
    state->config.in_enabled = true;
    state->config.in6_enabled = false;
    state->config.disable_host_loopback = true;
    state->config.enable_emu = false;

    if (!set_ipv4(&state->config.vnetwork, "10.0.2.0") ||
        !set_ipv4(&state->config.vnetmask, "255.255.255.0") ||
        !set_ipv4(&state->config.vhost, "10.0.2.2") ||
        !set_ipv4(&state->config.vdhcp_start, "10.0.2.15") ||
        !set_ipv4(&state->config.vnameserver, "10.0.2.3")) {
        free(state);
        return NULL;
    }

    state->callbacks.send_packet = asterion_send_packet;
    state->callbacks.guest_error = asterion_guest_error;
    state->callbacks.clock_get_ns = asterion_clock_get_ns;
    state->callbacks.notify = asterion_notify;
    state->callbacks.register_poll_socket = asterion_register_poll_socket;
    state->callbacks.unregister_poll_socket = asterion_unregister_poll_socket;

    state->slirp = slirp_new(&state->config, &state->callbacks, state);
    if (!state->slirp) {
        free(state);
        return NULL;
    }

    return state;
}

void asterion_slirp_free(struct AsterionSlirp *state) {
    if (!state) {
        return;
    }
    if (state->slirp) {
        slirp_cleanup(state->slirp);
    }
    free(state);
}

int asterion_slirp_input(struct AsterionSlirp *state,
                         const uint8_t *packet,
                         size_t length) {
    if (!state || !state->slirp || !packet || length > INT32_MAX) {
        return EINVAL;
    }
    slirp_input(state->slirp, packet, (int)length);
    return 0;
}

int asterion_slirp_poll(struct AsterionSlirp *state) {
    if (!state || !state->slirp) {
        return EINVAL;
    }

    struct AsterionPollState poll_state;
    memset(&poll_state, 0, sizeof(poll_state));

    uint32_t timeout = 0;
    slirp_pollfds_fill_socket(state->slirp, &timeout, asterion_add_poll, &poll_state);

    int result = 0;
    if (poll_state.count > 0) {
        result = poll(poll_state.fds, (nfds_t)poll_state.count, 0);
        if (result < 0) {
            if (errno == EINTR) {
                return 0;
            }
            return errno;
        }
    }

    slirp_pollfds_poll(state->slirp, 0, asterion_get_revents, &poll_state);
    return 0;
}

const char *asterion_slirp_version(void) {
    return slirp_version_string();
}
