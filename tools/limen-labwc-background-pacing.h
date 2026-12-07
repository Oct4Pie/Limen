/* SPDX-License-Identifier: GPL-2.0-only */
/* Limen-local experiment, built against labwc 0.9.8 and wlroots 0.19.0.
 * Included by output.c. Keep the socket and timers on the Wayland event loop.
 */
#include <errno.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#define LIMEN_PACING_LEASE_MS 3000
#define LIMEN_PACING_MAX_HZ 30

static unsigned limen_pacing_hz;
static int limen_pacing_fd = -1;
static struct sockaddr_un limen_pacing_address = { .sun_family = AF_UNIX };
static struct wl_event_source *limen_pacing_control;
static struct wl_event_source *limen_pacing_lease;

static void
limen_send_xwayland_pacing(unsigned char hz)
{
	const char *runtime = getenv("XDG_RUNTIME_DIR");
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	int length = snprintf(address.sun_path, sizeof(address.sun_path),
		"%s/limen-xwayland-pacing.sock", runtime);
	if (length < 0 || (size_t)length >= sizeof(address.sun_path)) {
		return;
	}
	/* Xwayland can start lazily. The next lease renewal will reach it. */
	sendto(limen_pacing_fd, &hz, sizeof(hz), 0,
		(struct sockaddr *)&address, sizeof(address));
}

static void
limen_set_pacing(struct server *server, unsigned hz)
{
	if (hz == limen_pacing_hz) {
		return;
	}
	limen_pacing_hz = hz;
	struct output *output;
	wl_list_for_each(output, &server->outputs, link) {
		output->limen_last_frame_ms = 0;
		if (output->limen_frame_timer) {
			wl_event_source_timer_update(output->limen_frame_timer, 0);
		}
		if (output_is_usable(output)) {
			wlr_output_schedule_frame(output->wlr_output);
		}
	}
	wlr_log(WLR_INFO, "LIMEN_BACKGROUND_PACING:hz=%u", hz);
}

static int
limen_pacing_expired(void *data)
{
	limen_send_xwayland_pacing(0);
	limen_set_pacing(data, 0);
	return 0;
}

static int
limen_pacing_request(int fd, uint32_t mask, void *data)
{
	(void)mask;
	unsigned char bytes[2];
	ssize_t length = recv(fd, bytes, sizeof(bytes), 0);
	if (length != 1 || bytes[0] > LIMEN_PACING_MAX_HZ) {
		return 0;
	}
	unsigned hz = bytes[0];
	if (wl_event_source_timer_update(limen_pacing_lease,
			hz ? LIMEN_PACING_LEASE_MS : 0) < 0) {
		hz = 0;
	}
	limen_send_xwayland_pacing(hz);
	limen_set_pacing(data, hz);
	return 0;
}

static void
limen_pacing_finish(void)
{
	if (limen_pacing_control) {
		wl_event_source_remove(limen_pacing_control);
		limen_pacing_control = NULL;
	}
	if (limen_pacing_lease) {
		wl_event_source_remove(limen_pacing_lease);
		limen_pacing_lease = NULL;
	}
	if (limen_pacing_fd >= 0) {
		close(limen_pacing_fd);
		unlink(limen_pacing_address.sun_path);
		limen_pacing_fd = -1;
	}
}

static void
limen_pacing_init(struct server *server)
{
	const char *runtime = getenv("XDG_RUNTIME_DIR");
	if (!runtime || !*runtime) {
		return;
	}
	int length = snprintf(limen_pacing_address.sun_path,
		sizeof(limen_pacing_address.sun_path), "%s/limen-pacing.sock", runtime);
	if (length < 0 || (size_t)length >= sizeof(limen_pacing_address.sun_path)) {
		return;
	}
	int fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
	if (fd < 0) {
		return;
	}
	/* One labwc per Limen guest session. Remove the name left by a crash. */
	unlink(limen_pacing_address.sun_path);
	if (bind(fd, (struct sockaddr *)&limen_pacing_address,
			sizeof(limen_pacing_address)) < 0) {
		wlr_log(WLR_ERROR, "Limen pacing socket bind failed: %s", strerror(errno));
		close(fd);
		return;
	}
	limen_pacing_fd = fd;
	struct wl_event_loop *loop = wl_display_get_event_loop(server->wl_display);
	limen_pacing_lease = wl_event_loop_add_timer(loop, limen_pacing_expired, server);
	limen_pacing_control = wl_event_loop_add_fd(loop, fd,
		WL_EVENT_READABLE, limen_pacing_request, server);
	if (!limen_pacing_lease || !limen_pacing_control) {
		limen_pacing_finish();
	}
}

static int
limen_schedule_paced_frame(void *data)
{
	struct output *output = data;
	if (output_is_usable(output)) {
		wlr_output_schedule_frame(output->wlr_output);
	}
	return 0;
}

static bool
limen_defer_frame(struct output *output)
{
	if (!limen_pacing_hz) {
		return false;
	}
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	uint64_t ms = (uint64_t)now.tv_sec * 1000 + (uint64_t)now.tv_nsec / 1000000;
	unsigned interval = (1000 + limen_pacing_hz - 1) / limen_pacing_hz;
	uint64_t due = output->limen_last_frame_ms + interval;
	if (ms < due) {
		if (!output->limen_frame_timer) {
			output->limen_frame_timer = wl_event_loop_add_timer(
				wl_display_get_event_loop(output->server->wl_display),
				limen_schedule_paced_frame, output);
		}
		if (output->limen_frame_timer && wl_event_source_timer_update(
				output->limen_frame_timer, (int)(due - ms)) == 0) {
			return true;
		}
	} else if (output->limen_frame_timer) {
		wl_event_source_timer_update(output->limen_frame_timer, 0);
	}
	output->limen_last_frame_ms = ms;
	return false;
}
