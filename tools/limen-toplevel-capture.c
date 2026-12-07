// SPDX-License-Identifier: GPL-2.0-only
// Capture build only. Upstream: labwc #2968 and #3519.
#include <limits.h>
#include <unistd.h>
#include <string.h>
#include <wayland-server-core.h>
#include <wlr/interfaces/wlr_ext_image_capture_source_v1.h>
#include <wlr/types/wlr_ext_image_capture_source_v1.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/xwayland.h>
#include "common/mem.h"
#include "labwc.h"
#include "output.h"
#include "view.h"
#include "foreign-toplevel/foreign.h"
#include "input/cursor.h"
#include "ssd-internal.h"
#include "limen-toplevel-capture-v1-protocol.h"

void limen_capture_popup_map(struct wlr_xwayland_surface *xsurface);
void limen_capture_popup_moved(struct wlr_xwayland_surface *xsurface);
void limen_capture_popup_unmap(struct wlr_xwayland_surface *xsurface);
void limen_capture_move(struct view *view, bool moving);

/* Override-redirect X11 surfaces, each with its own scene to capture. */
struct capture_popup {
	struct wl_list link;
	uint32_t id;
	struct wlr_xwayland_surface *xsurface;
	struct wlr_scene *scene;
	struct wlr_ext_image_capture_source_v1 *source;
	struct wl_listener source_destroy;
};

static struct wl_list popups = {&popups, &popups};
static struct wl_list managers = {&managers, &managers};
static uint32_t next_popup_id;

struct capture_scan {
	struct wlr_surface *surface;
	bool found;
	int surface_x, surface_y;
	int x_min, y_min, x_max, y_max;
};

static void
scan_buffer(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	struct capture_scan *scan = data;
	struct wlr_scene_surface *scene_surface =
		wlr_scene_surface_try_from_buffer(buffer);
	if (scene_surface && scene_surface->surface == scan->surface && !scan->found) {
		scan->found = true;
		scan->surface_x = sx;
		scan->surface_y = sy;
	}
	int width = buffer->dst_width, height = buffer->dst_height;
	if ((width <= 0 || height <= 0) && buffer->buffer) {
		width = buffer->buffer->width;
		height = buffer->buffer->height;
	}
	if (width <= 0 || height <= 0) {
		return;
	}
	if (sx < scan->x_min) {
		scan->x_min = sx;
	}
	if (sy < scan->y_min) {
		scan->y_min = sy;
	}
	if (sx + width > scan->x_max) {
		scan->x_max = sx + width;
	}
	if (sy + height > scan->y_max) {
		scan->y_max = sy + height;
	}
}

static void
scan_node(struct wlr_scene_node *node, struct wlr_surface *surface,
		struct capture_scan *scan)
{
	*scan = (struct capture_scan){
		.surface = surface,
		.x_min = INT_MAX, .y_min = INT_MAX,
		.x_max = INT_MIN, .y_max = INT_MIN,
	};
	int lx = 0, ly = 0;
	wlr_scene_node_coords(node, &lx, &ly);
	wlr_scene_node_for_each_buffer(node, scan_buffer, scan);
	scan->surface_x += lx;
	scan->surface_y += ly;
	scan->x_min += lx;
	scan->y_min += ly;
	scan->x_max += lx;
	scan->y_max += ly;
}

/* Layout box of the capture image: desktop surface origin minus the
 * surface's origin inside the capture scene, plus the capture extents. */
static bool
capture_box(struct view *view, struct wlr_box *box)
{
	if (!view->mapped || !view->surface || !view->content_tree
			|| !view->capture.scene) {
		return false;
	}
	struct capture_scan desktop, capture;
	scan_node(&view->content_tree->node, view->surface, &desktop);
	scan_node(&view->capture.scene->tree.node, view->surface, &capture);
	if (!desktop.found || !capture.found || capture.x_max <= capture.x_min
			|| capture.y_max <= capture.y_min) {
		return false;
	}
	box->x = desktop.surface_x - capture.surface_x + capture.x_min;
	box->y = desktop.surface_y - capture.surface_y + capture.y_min;
	box->width = capture.x_max - capture.x_min;
	box->height = capture.y_max - capture.y_min;
	return true;
}

static struct view *
find_view(struct wl_resource *selected)
{
	if (strcmp(wl_resource_get_class(selected),
			"zwlr_foreign_toplevel_handle_v1")) {
		return NULL;
	}
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (foreign_toplevel_has_resource(view->foreign_toplevel, selected)) {
			return view;
		}
	}
	return NULL;
}

static void
query(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected)
{
	struct view *view = find_view(selected);
	const char *identifier = view
		? foreign_toplevel_capture_identifier(view->foreign_toplevel) : "";
	limen_toplevel_capture_manager_v1_send_identity(resource, selected, identifier);
	if (wl_resource_get_version(resource)
			< LIMEN_TOPLEVEL_CAPTURE_MANAGER_V1_GEOMETRY_SINCE_VERSION) {
		return;
	}
	struct wlr_box box = {0};
	if (!view || !capture_box(view, &box)) {
		box = (struct wlr_box){0};
	}
	limen_toplevel_capture_manager_v1_send_geometry(resource, selected,
		box.x, box.y, box.width, box.height);
}

static void
move(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, int32_t x, int32_t y)
{
	struct view *view = find_view(selected);
	struct wlr_box box;
	if (!view || !capture_box(view, &box)) {
		return;
	}
	view_move(view, view->current.x + (x - box.x), view->current.y + (y - box.y));
}

/* Resize so the capture image is width x height; size hints still apply. */
static void
resize(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, int32_t width, int32_t height)
{
	struct view *view = find_view(selected);
	struct wlr_box box;
	if (!view || !view_is_floating(view) || !capture_box(view, &box)) {
		return;
	}
	struct wlr_box geometry = view->pending;
	geometry.width += width - box.width;
	geometry.height += height - box.height;
	view_adjust_size(view, &geometry.width, &geometry.height);
	if (geometry.width != view->pending.width
			|| geometry.height != view->pending.height) {
		view_move_resize(view, geometry);
	}
}

static void
destroy(struct wl_client *client, struct wl_resource *resource)
{
	wl_resource_destroy(resource);
}

static struct capture_popup *
find_popup_by_id(uint32_t id)
{
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		if (popup->id == id) {
			return popup;
		}
	}
	return NULL;
}

static struct capture_popup *
find_popup(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		if (popup->xsurface == xsurface) {
			return popup;
		}
	}
	return NULL;
}

/* The mapped X11 view it belongs to: its transient parent, else the
 * active view of the same client, else any mapped view of that client. */
static struct view *
popup_parent(struct wlr_xwayland_surface *xsurface)
{
	for (struct wlr_xwayland_surface *parent = xsurface->parent; parent;
			parent = parent->parent) {
		struct view *view;
		wl_list_for_each(view, &server.views, link) {
			if (view->mapped && view->surface && view->surface == parent->surface) {
				return view;
			}
		}
	}
	struct view *fallback = NULL;
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (!view->mapped || !view->surface || view->type != LAB_XWAYLAND_VIEW) {
			continue;
		}
		struct wlr_xwayland_surface *owner =
			wlr_xwayland_surface_try_from_wlr_surface(view->surface);
		if (!owner || owner->pid != xsurface->pid || xsurface->pid <= 0) {
			continue;
		}
		if (view == server.active_view) {
			return view;
		}
		if (!fallback) {
			fallback = view;
		}
	}
	return fallback;
}

static void
send_popup(struct wl_resource *resource, struct capture_popup *popup)
{
	if (wl_resource_get_version(resource)
			< LIMEN_TOPLEVEL_CAPTURE_MANAGER_V1_POPUP_SINCE_VERSION) {
		return;
	}
	struct view *parent = popup_parent(popup->xsurface);
	const char *identifier = parent
		? foreign_toplevel_capture_identifier(parent->foreign_toplevel) : "";
	struct wlr_xwayland_surface *xsurface = popup->xsurface;
	limen_toplevel_capture_manager_v1_send_popup(resource, popup->id, identifier,
		xsurface->x, xsurface->y, xsurface->width, xsurface->height);
}

void
limen_capture_popup_map(struct wlr_xwayland_surface *xsurface)
{
	if (!xsurface->surface || find_popup(xsurface)) {
		return;
	}
	struct capture_popup *popup = znew(*popup);
	popup->xsurface = xsurface;
	popup->id = ++next_popup_id ? next_popup_id : ++next_popup_id;
	popup->scene = wlr_scene_create();
	popup->scene->restack_xwayland_surfaces = false;
	wlr_scene_surface_create(&popup->scene->tree, xsurface->surface);
	wl_list_init(&popup->source_destroy.link);
	wl_list_insert(popups.prev, &popup->link);
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		send_popup(resource, popup);
	}
}

void
limen_capture_popup_moved(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup = find_popup(xsurface);
	if (!popup) {
		return;
	}
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		send_popup(resource, popup);
	}
}

void
limen_capture_popup_unmap(struct wlr_xwayland_surface *xsurface)
{
	struct capture_popup *popup = find_popup(xsurface);
	if (!popup) {
		return;
	}
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		if (wl_resource_get_version(resource)
				>= LIMEN_TOPLEVEL_CAPTURE_MANAGER_V1_POPUP_CLOSED_SINCE_VERSION) {
			limen_toplevel_capture_manager_v1_send_popup_closed(resource, popup->id);
		}
	}
	wl_list_remove(&popup->link);
	/* Destroys the source and stops its sessions. */
	wlr_scene_node_destroy(&popup->scene->tree.node);
	wl_list_remove(&popup->source_destroy.link);
	free(popup);
}

static void
handle_popup_source_destroy(struct wl_listener *listener, void *data)
{
	struct capture_popup *popup = wl_container_of(listener, popup, source_destroy);
	popup->source = NULL;
	wl_list_remove(&listener->link);
	wl_list_init(&listener->link);
}

static void
capture_popup(struct wl_client *client, struct wl_resource *resource,
		uint32_t new_id, uint32_t id)
{
	struct capture_popup *popup = find_popup_by_id(id);
	if (popup && !popup->source) {
		popup->source = wlr_ext_image_capture_source_v1_create_with_scene_node(
			&popup->scene->tree.node, server.wl_event_loop,
			server.allocator, server.renderer);
		if (popup->source) {
			popup->source_destroy.notify = handle_popup_source_destroy;
			wl_signal_add(&popup->source->events.destroy, &popup->source_destroy);
		}
	}
	wlr_ext_image_capture_source_v1_create_resource(popup ? popup->source : NULL,
		client, new_id);
}

static void
repaint(struct wl_client *client, struct wl_resource *resource)
{
	struct output *output;
	wl_list_for_each(output, &server.outputs, link) {
		if (output->scene_output) {
			wlr_damage_ring_add_whole(&output->scene_output->damage_ring);
			wlr_output_schedule_frame(output->wlr_output);
		}
	}
}

/* Called by interactive.c when a move begins and when it ends. */
void
limen_capture_move(struct view *view, bool moving)
{
	const char *identifier = view->foreign_toplevel
		? foreign_toplevel_capture_identifier(view->foreign_toplevel) : "";
	if (!identifier || !*identifier) {
		return;
	}
	/* The view hasn't moved yet when the move begins. */
	struct wlr_box box = {0};
	capture_box(view, &box);
	int x = (int)server.grab_x - box.x;
	int y = (int)server.grab_y - box.y;
	struct wl_resource *resource;
	wl_resource_for_each(resource, &managers) {
		if (wl_resource_get_version(resource)
				>= LIMEN_TOPLEVEL_CAPTURE_MANAGER_V1_MOVING_SINCE_VERSION) {
			limen_toplevel_capture_manager_v1_send_moving(resource,
				identifier, moving ? 1 : 0, x, y);
		}
	}
}

static void
end_move(struct wl_client *client, struct wl_resource *resource)
{
	if (server.input_mode == LAB_INPUT_STATE_MOVE && server.grabbed_view) {
		interactive_cancel(server.grabbed_view);
	}
}

static void
set_buffer_opacity(struct wlr_scene_buffer *buffer, int sx, int sy, void *data)
{
	wlr_scene_buffer_set_opacity(buffer, *(float *)data);
}

/*
 * A concealed window. wlroots sets each scene buffer's opacity again on
 * every surface commit (alpha-modifier), so hide it again after each one;
 * this listener is added after the scene's and runs after it.
 */
struct concealed {
	struct wl_list link;
	struct view *view;
	struct wlr_surface *surface;
	struct wl_listener commit;
	struct wl_listener surface_destroy;
};

static struct wl_list concealed_views = {&concealed_views, &concealed_views};

static void
hide_view(struct view *view, bool hidden)
{
	float opacity = hidden ? 0.0f : 1.0f;
	wlr_scene_node_for_each_buffer(&view->content_tree->node,
		set_buffer_opacity, &opacity);
	if (view->ssd) {
		wlr_scene_node_set_enabled(&view->ssd->tree->node, !hidden);
	}
}

static void
concealed_remove(struct concealed *entry)
{
	wl_list_remove(&entry->commit.link);
	wl_list_remove(&entry->surface_destroy.link);
	wl_list_remove(&entry->link);
	free(entry);
}

static void
handle_concealed_commit(struct wl_listener *listener, void *data)
{
	struct concealed *entry = wl_container_of(listener, entry, commit);
	/* The view may be gone while an X11 surface lives on. */
	struct view *view;
	wl_list_for_each(view, &server.views, link) {
		if (view == entry->view && view->surface == entry->surface
				&& view->content_tree) {
			hide_view(view, true);
			return;
		}
	}
	concealed_remove(entry);
}

/* A remapped window gets a new surface; the next conceal request follows it. */
static void
handle_concealed_surface_destroy(struct wl_listener *listener, void *data)
{
	struct concealed *entry = wl_container_of(listener, entry, surface_destroy);
	concealed_remove(entry);
}

static struct concealed *
find_concealed(struct view *view)
{
	struct concealed *entry;
	wl_list_for_each(entry, &concealed_views, link) {
		if (entry->view == view) {
			return entry;
		}
	}
	return NULL;
}

static void
conceal(struct wl_client *client, struct wl_resource *resource,
		struct wl_resource *selected, uint32_t hidden)
{
	struct view *view = find_view(selected);
	if (!view || !view->content_tree) {
		return;
	}
	struct concealed *entry = find_concealed(view);
	if (entry && (!hidden || entry->surface != view->surface)) {
		concealed_remove(entry);
		entry = NULL;
	}
	if (hidden && !entry && view->surface) {
		entry = znew(*entry);
		entry->view = view;
		entry->surface = view->surface;
		entry->commit.notify = handle_concealed_commit;
		wl_signal_add(&view->surface->events.commit, &entry->commit);
		entry->surface_destroy.notify = handle_concealed_surface_destroy;
		wl_signal_add(&view->surface->events.destroy, &entry->surface_destroy);
		wl_list_insert(&concealed_views, &entry->link);
	}
	hide_view(view, hidden);
}

static void
manager_resource_destroy(struct wl_resource *resource)
{
	wl_list_remove(wl_resource_get_link(resource));
}

static const struct limen_toplevel_capture_manager_v1_interface impl = {
	.query = query,
	.destroy = destroy,
	.move = move,
	.resize = resize,
	.capture_popup = capture_popup,
	.repaint = repaint,
	.end_move = end_move,
	.conceal = conceal,
};

static void
bind_manager(struct wl_client *client, void *data, uint32_t version, uint32_t id)
{
	uid_t uid;
	wl_client_get_credentials(client, NULL, &uid, NULL);
	if (uid != getuid()) {
		wl_client_post_implementation_error(client, "Capture identity requires compositor owner");
		return;
	}
	struct wl_resource *resource = wl_resource_create(client,
		&limen_toplevel_capture_manager_v1_interface, version < 5 ? version : 5, id);
	if (!resource) {
		wl_client_post_no_memory(client);
		return;
	}
	wl_resource_set_implementation(resource, &impl, NULL, manager_resource_destroy);
	wl_list_insert(&managers, wl_resource_get_link(resource));
	struct capture_popup *popup;
	wl_list_for_each(popup, &popups, link) {
		send_popup(resource, popup);
	}
}

void
limen_toplevel_capture_init(void)
{
	wl_global_create(server.wl_display,
		&limen_toplevel_capture_manager_v1_interface, 5, NULL, bind_manager);
}
