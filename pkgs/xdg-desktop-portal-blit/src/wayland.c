#include <stdlib.h>
#include <string.h>

#include "ext-foreign-toplevel-list-v1-client-protocol.h"
#include "ext-image-capture-source-v1-client-protocol.h"
#include "blit-workspace-capture-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "ext-workspace-v1-client-protocol.h"
#include "linux-dmabuf-v1-client-protocol.h"
#include "portal.h"
#include "xdg-output-unstable-v1-client-protocol.h"

struct portal portal;

static void noop() {}

static struct handle *handle_add(struct wl_list *list, void *proxy) {
	struct handle *handle = calloc(1, sizeof(*handle));
	if (handle) {
		handle->proxy = proxy;
		wl_list_insert(list->prev, &handle->link);
	}
	return handle;
}

static void replace(char **field, const char *value) {
	free(*field);
	*field = strdup(value);
}

static void handle_remove(struct handle *handle) {
	wl_list_remove(&handle->link);
	free(handle->id);
	free(handle->name);
	free(handle->detail);
	free(handle);
}

static struct handle *handle_find(struct wl_list *list, const char *id) {
	struct handle *handle;
	wl_list_for_each(handle, list, link) {
		if (handle->id && !strcmp(handle->id, id)) {
			return handle;
		}
	}
	return NULL;
}

static struct output *output_find(const char *id) {
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		if (output->id && !strcmp(output->id, id)) {
			return output;
		}
	}
	return NULL;
}

static void output_name(void *data, struct wl_output *wl, const char *name) {
	struct output *output = data;
	replace(&output->id, name);
}

static void output_description(void *data, struct wl_output *wl, const char *description) {
	struct output *output = data;
	replace(&output->description, description);
}

static const struct wl_output_listener output_listener = {
	.geometry = noop,
	.mode = noop,
	.done = noop,
	.scale = noop,
	.name = output_name,
	.description = output_description,
};

static void logical_position(void *data, struct zxdg_output_v1 *xdg, int32_t x, int32_t y) {
	struct output *output = data;
	output->logical.x = x;
	output->logical.y = y;
}

static void logical_size(void *data, struct zxdg_output_v1 *xdg, int32_t w, int32_t h) {
	struct output *output = data;
	output->logical.w = w;
	output->logical.h = h;
}

static void xdg_output_name(void *data, struct zxdg_output_v1 *xdg, const char *name) {
	struct output *output = data;
	if (!output->id) {
		output->id = strdup(name);
	}
}

static const struct zxdg_output_v1_listener xdg_output_listener = {
	.logical_position = logical_position,
	.logical_size = logical_size,
	.done = noop,
	.name = xdg_output_name,
	.description = noop,
};

static void output_describe(struct output *output) {
	if (portal.xdg_outputs && !output->xdg) {
		output->xdg = zxdg_output_manager_v1_get_xdg_output(portal.xdg_outputs, output->wl);
		zxdg_output_v1_add_listener(output->xdg, &xdg_output_listener, output);
	}
}

static void output_add(struct wl_registry *registry, uint32_t global, uint32_t version) {
	struct output *output = calloc(1, sizeof(*output));
	if (!output) {
		return;
	}
	output->global = global;
	output->wl = wl_registry_bind(registry, global, &wl_output_interface, version < 4 ? version : 4);
	wl_output_add_listener(output->wl, &output_listener, output);
	output_describe(output);
	wl_list_insert(portal.outputs.prev, &output->link);
}

static void output_remove(struct output *output) {
	if (output->xdg) {
		zxdg_output_v1_destroy(output->xdg);
	}
	if (wl_output_get_version(output->wl) >= WL_OUTPUT_RELEASE_SINCE_VERSION) {
		wl_output_release(output->wl);
	} else {
		wl_output_destroy(output->wl);
	}
	wl_list_remove(&output->link);
	free(output->id);
	free(output->description);
	free(output);
}

static void toplevel_closed(void *data, struct ext_foreign_toplevel_handle_v1 *proxy) {
	ext_foreign_toplevel_handle_v1_destroy(proxy);
	handle_remove(data);
}

static void toplevel_identifier(void *data, struct ext_foreign_toplevel_handle_v1 *proxy, const char *id) {
	struct handle *handle = data;
	replace(&handle->id, id);
}

static void toplevel_app(void *data, struct ext_foreign_toplevel_handle_v1 *proxy, const char *app_id) {
	struct handle *handle = data;
	replace(&handle->name, app_id);
}

static void toplevel_title(void *data, struct ext_foreign_toplevel_handle_v1 *proxy, const char *title) {
	struct handle *handle = data;
	replace(&handle->detail, title);
}

static const struct ext_foreign_toplevel_handle_v1_listener toplevel_listener = {
	.closed = toplevel_closed,
	.done = noop,
	.title = toplevel_title,
	.app_id = toplevel_app,
	.identifier = toplevel_identifier,
};

static void toplevel_added(void *data, struct ext_foreign_toplevel_list_v1 *list, struct ext_foreign_toplevel_handle_v1 *proxy) {
	struct handle *handle = handle_add(&portal.toplevels, proxy);
	if (handle) {
		ext_foreign_toplevel_handle_v1_add_listener(proxy, &toplevel_listener, handle);
	} else {
		ext_foreign_toplevel_handle_v1_destroy(proxy);
	}
}

static void toplevels_finished(void *data, struct ext_foreign_toplevel_list_v1 *list) {
	ext_foreign_toplevel_list_v1_destroy(list);
	portal.toplevel_list = NULL;
}

static const struct ext_foreign_toplevel_list_v1_listener toplevel_list_listener = {
	.toplevel = toplevel_added,
	.finished = toplevels_finished,
};

static void workspace_id(void *data, struct ext_workspace_handle_v1 *proxy, const char *id) {
	struct handle *handle = data;
	replace(&handle->id, id);
}

static void workspace_name(void *data, struct ext_workspace_handle_v1 *proxy, const char *name) {
	struct handle *handle = data;
	replace(&handle->name, name);
}

static void workspace_state(void *data, struct ext_workspace_handle_v1 *proxy, uint32_t state) {
	struct handle *handle = data;
	handle->pending_shown = state & EXT_WORKSPACE_HANDLE_V1_STATE_ACTIVE;
}

static void workspace_removed(void *data, struct ext_workspace_handle_v1 *proxy) {
	ext_workspace_handle_v1_destroy(proxy);
	handle_remove(data);
}

static const struct ext_workspace_handle_v1_listener workspace_listener = {
	.id = workspace_id,
	.name = workspace_name,
	.coordinates = noop,
	.state = workspace_state,
	.capabilities = noop,
	.removed = workspace_removed,
};

static void group_removed(void *data, struct ext_workspace_group_handle_v1 *group) {
	ext_workspace_group_handle_v1_destroy(group);
}

static const struct ext_workspace_group_handle_v1_listener group_listener = {
	.capabilities = noop,
	.output_enter = noop,
	.output_leave = noop,
	.workspace_enter = noop,
	.workspace_leave = noop,
	.removed = group_removed,
};

static void group_added(void *data, struct ext_workspace_manager_v1 *manager, struct ext_workspace_group_handle_v1 *group) {
	ext_workspace_group_handle_v1_add_listener(group, &group_listener, NULL);
}

static void workspace_added(void *data, struct ext_workspace_manager_v1 *manager, struct ext_workspace_handle_v1 *proxy) {
	struct handle *handle = handle_add(&portal.workspaces, proxy);
	if (handle) {
		ext_workspace_handle_v1_add_listener(proxy, &workspace_listener, handle);
	} else {
		ext_workspace_handle_v1_destroy(proxy);
	}
}

static void workspaces_done(void *data, struct ext_workspace_manager_v1 *manager) {
	struct handle *handle;
	wl_list_for_each(handle, &portal.workspaces, link) {
		handle->shown = handle->pending_shown;
	}
}

static void workspaces_finished(void *data, struct ext_workspace_manager_v1 *manager) {
	ext_workspace_manager_v1_destroy(manager);
	portal.workspace_manager = NULL;
}

static const struct ext_workspace_manager_v1_listener workspace_manager_listener = {
	.workspace_group = group_added,
	.workspace = workspace_added,
	.done = workspaces_done,
	.finished = workspaces_finished,
};

static void seat_capabilities(void *data, struct wl_seat *seat, uint32_t capabilities) {
	if (capabilities & WL_SEAT_CAPABILITY_POINTER && !portal.pointer) {
		portal.pointer = wl_seat_get_pointer(seat);
	} else if (!(capabilities & WL_SEAT_CAPABILITY_POINTER) && portal.pointer) {
		wl_pointer_destroy(portal.pointer);
		portal.pointer = NULL;
	}
}

static const struct wl_seat_listener seat_listener = {
	.capabilities = seat_capabilities,
	.name = noop,
};

static const struct {
	const struct wl_interface *interface;
	uint32_t version;
	void **proxy;
	const void *listener;
} singletons[] = {
	{ &wl_seat_interface, 1, (void **)&portal.seat, &seat_listener },
	{ &wl_shm_interface, 1, (void **)&portal.shm, NULL },
	{ &zwp_linux_dmabuf_v1_interface, 3, (void **)&portal.dmabuf, NULL },
	{ &zxdg_output_manager_v1_interface, 3, (void **)&portal.xdg_outputs, NULL },
	{ &ext_image_copy_capture_manager_v1_interface, 1, (void **)&portal.copy, NULL },
	{ &ext_output_image_capture_source_manager_v1_interface, 1, (void **)&portal.output_sources, NULL },
	{ &ext_foreign_toplevel_image_capture_source_manager_v1_interface, 1, (void **)&portal.toplevel_sources, NULL },
	{ &blit_workspace_image_capture_source_manager_v1_interface, 1, (void **)&portal.workspace_sources, NULL },
	{ &ext_foreign_toplevel_list_v1_interface, 1, (void **)&portal.toplevel_list, &toplevel_list_listener },
	{ &ext_workspace_manager_v1_interface, 1, (void **)&portal.workspace_manager, &workspace_manager_listener },
};

static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version) {
	if (!strcmp(interface, wl_output_interface.name)) {
		output_add(registry, name, version);
		return;
	}
	for (size_t i = 0; i < sizeof(singletons) / sizeof(singletons[0]); i++) {
		if (!strcmp(interface, singletons[i].interface->name) && version >= singletons[i].version && !*singletons[i].proxy) {
			*singletons[i].proxy = wl_registry_bind(registry, name, singletons[i].interface, singletons[i].version);
			if (singletons[i].listener) {
				wl_proxy_add_listener(*singletons[i].proxy, (void (**)(void))singletons[i].listener, NULL);
			}
		}
	}
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		if (output->global == name) {
			output_remove(output);
			return;
		}
	}
}

static const struct wl_registry_listener registry_listener = {
	.global = global,
	.global_remove = global_remove,
};

int wayland_init(void) {
	wl_list_init(&portal.outputs);
	wl_list_init(&portal.toplevels);
	wl_list_init(&portal.workspaces);
	if (!(portal.display = wl_display_connect(NULL))) {
		return -1;
	}
	struct wl_registry *registry = wl_display_get_registry(portal.display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	if (wl_display_roundtrip(portal.display) < 0 || !portal.shm) {
		return -1;
	}
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		output_describe(output);
	}
	return wl_display_roundtrip(portal.display) < 0 ? -1 : 0;
}

unsigned kinds_available(void) {
	if (!portal.copy) {
		return 0;
	}
	return (portal.output_sources ? KIND_OUTPUT : 0)
		| (portal.output_sources && portal.xdg_outputs ? KIND_REGION | KIND_POINT : 0)
		| (portal.toplevel_sources && portal.toplevel_list ? KIND_TOPLEVEL : 0)
		| (portal.workspace_sources && portal.workspace_manager ? KIND_WORKSPACE : 0);
}

const char *toplevel_app_id(const char *id) {
	struct handle *handle = handle_find(&portal.toplevels, id);
	return handle ? handle->name : NULL;
}

const char *toplevel_with_app_id(const char *app_id) {
	struct handle *handle, *found = NULL;
	wl_list_for_each(handle, &portal.toplevels, link) {
		if (handle->id && handle->name && !strcmp(handle->name, app_id)) {
			if (found) {
				return NULL;
			}
			found = handle;
		}
	}
	return found ? found->id : NULL;
}

bool workspace_shown(const char *id) {
	struct handle *handle = handle_find(&portal.workspaces, id);
	return handle && handle->shown;
}

bool region_to_output(struct target *target) {
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		struct rect l = output->logical, r = target->region;
		if (output->id && l.x == r.x && l.y == r.y && l.w == r.w && l.h == r.h) {
			char *id = strdup(output->id);
			if (!id) {
				return false;
			}
			target_clear(target);
			*target = (struct target){ .kind = OUTPUT, .id = id };
			return true;
		}
	}
	return false;
}

static const char *or(const char *value, const char *fallback) {
	return value && *value ? value : fallback;
}

void candidates_write(FILE *file, unsigned kinds, bool hidden) {
	kinds &= kinds_available();
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		if (kinds & KIND_OUTPUT && output->id) {
			fprintf(file, "output:%s\t%s\n", output->id, or(output->description, output->id));
		}
	}
	struct handle *handle;
	wl_list_for_each(handle, &portal.workspaces, link) {
		if (kinds & KIND_WORKSPACE && handle->id && (hidden || handle->shown)) {
			fprintf(file, "workspace:%s\tworkspace %s\n", handle->id, or(handle->name, handle->id));
		}
	}
	wl_list_for_each(handle, &portal.toplevels, link) {
		if (kinds & KIND_TOPLEVEL && handle->id) {
			fprintf(file, "toplevel:%s\t%s: %s\n", handle->id, or(handle->name, "?"), or(handle->detail, ""));
		}
	}
}

struct ext_image_capture_source_v1 *source_create(const struct target *target) {
	if (!(kinds_available() & 1u << target->kind)) {
		return NULL;
	}
	if (target->kind == OUTPUT) {
		struct output *output = output_find(target->id);
		return output ? ext_output_image_capture_source_manager_v1_create_source(portal.output_sources, output->wl) : NULL;
	}
	if (target->kind == TOPLEVEL) {
		struct handle *handle = handle_find(&portal.toplevels, target->id);
		return handle ? ext_foreign_toplevel_image_capture_source_manager_v1_create_source(portal.toplevel_sources, handle->proxy) : NULL;
	}
	if (target->kind == WORKSPACE) {
		struct handle *handle = handle_find(&portal.workspaces, target->id);
		return handle ? blit_workspace_image_capture_source_manager_v1_create_source(portal.workspace_sources, handle->proxy) : NULL;
	}
	return NULL;
}

bool target_exists(const struct target *target) {
	if (!target->id) {
		return false;
	}
	switch (target->kind) {
	case OUTPUT:
		return output_find(target->id);
	case TOPLEVEL:
		return handle_find(&portal.toplevels, target->id);
	case WORKSPACE:
		return handle_find(&portal.workspaces, target->id);
	case REGION:
	case POINT:;
		struct output *output;
		wl_list_for_each(output, &portal.outputs, link) {
			if (rect_overlaps(output->logical, target->region)) {
				return true;
			}
		}
	}
	return false;
}
