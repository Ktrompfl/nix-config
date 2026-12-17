#include <drm_fourcc.h>
#include <fcntl.h>
#include <gbm.h>
#include <spa/param/video/raw.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xf86drm.h>

#include "ext-foreign-toplevel-list-v1-client-protocol.h"
#include "ext-image-capture-source-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "ext-workspace-v1-client-protocol.h"
#include "linux-dmabuf-v1-client-protocol.h"
#include "blit-workspace-capture-v1-client-protocol.h"
#include "portal.h"
#include "xdg-output-unstable-v1-client-protocol.h"

struct portal portal;

const struct format formats[] = {
	{ DRM_FORMAT_XRGB8888, SPA_VIDEO_FORMAT_BGRx, 8, 16, 8, 0, false },
	{ DRM_FORMAT_ARGB8888, SPA_VIDEO_FORMAT_BGRA, 8, 16, 8, 0, true },
	{ DRM_FORMAT_XBGR8888, SPA_VIDEO_FORMAT_RGBx, 8, 0, 8, 16, false },
	{ DRM_FORMAT_ABGR8888, SPA_VIDEO_FORMAT_RGBA, 8, 0, 8, 16, true },
	{ DRM_FORMAT_RGBX8888, SPA_VIDEO_FORMAT_xBGR, 8, 24, 16, 8, false },
	{ DRM_FORMAT_RGBA8888, SPA_VIDEO_FORMAT_ABGR, 8, 24, 16, 8, true },
	{ DRM_FORMAT_BGRX8888, SPA_VIDEO_FORMAT_xRGB, 8, 8, 16, 24, false },
	{ DRM_FORMAT_BGRA8888, SPA_VIDEO_FORMAT_ARGB, 8, 8, 16, 24, true },
	{ DRM_FORMAT_XRGB2101010, SPA_VIDEO_FORMAT_xRGB_210LE, 10, 20, 10, 0, false },
	{ DRM_FORMAT_ARGB2101010, SPA_VIDEO_FORMAT_ARGB_210LE, 10, 20, 10, 0, true },
	{ DRM_FORMAT_XBGR2101010, SPA_VIDEO_FORMAT_xBGR_210LE, 10, 0, 10, 20, false },
	{ DRM_FORMAT_ABGR2101010, SPA_VIDEO_FORMAT_ABGR_210LE, 10, 0, 10, 20, true },
};
const size_t format_count = sizeof(formats) / sizeof(formats[0]);

static void noop() {}

const struct format *format_drm(uint32_t drm) {
	for (size_t i = 0; i < format_count; i++) {
		if (formats[i].drm == drm) {
			return &formats[i];
		}
	}
	return NULL;
}

const struct format *format_spa(uint32_t spa) {
	for (size_t i = 0; i < format_count; i++) {
		if (formats[i].spa == spa) {
			return &formats[i];
		}
	}
	return NULL;
}

const struct format *format_shm(const struct constraints *constraints, bool alpha) {
	const struct format *found = NULL;
	for (size_t i = 0; i < format_count; i++) {
		uint32_t *entry;
		wl_array_for_each(entry, &constraints->shm) {
			bool better = !found || (alpha && formats[i].alpha && !found->alpha);
			found = *entry == formats[i].drm && better ? &formats[i] : found;
		}
	}
	return found;
}

uint32_t drm_from_shm(uint32_t shm) {
	switch (shm) {
	case WL_SHM_FORMAT_ARGB8888:
		return DRM_FORMAT_ARGB8888;
	case WL_SHM_FORMAT_XRGB8888:
		return DRM_FORMAT_XRGB8888;
	default:
		return shm;
	}
}

static uint32_t shm_from_drm(uint32_t drm) {
	switch (drm) {
	case DRM_FORMAT_ARGB8888:
		return WL_SHM_FORMAT_ARGB8888;
	case DRM_FORMAT_XRGB8888:
		return WL_SHM_FORMAT_XRGB8888;
	default:
		return drm;
	}
}

bool rect_empty(struct rect rect) {
	return rect.w <= 0 || rect.h <= 0;
}

struct rect rect_union(struct rect a, struct rect b) {
	if (rect_empty(a)) {
		return b;
	}
	if (rect_empty(b)) {
		return a;
	}
	int32_t x = a.x < b.x ? a.x : b.x, y = a.y < b.y ? a.y : b.y;
	int32_t right = a.x + a.w > b.x + b.w ? a.x + a.w : b.x + b.w;
	int32_t bottom = a.y + a.h > b.y + b.h ? a.y + a.h : b.y + b.h;
	return (struct rect){ x, y, right - x, bottom - y };
}

bool rect_overlaps(struct rect a, struct rect b) {
	return !rect_empty(a) && !rect_empty(b) && a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

static int64_t area(struct rect rect) {
	return (int64_t)rect.w * rect.h;
}

void damage_add(struct damage *damage, struct rect rect) {
	if (rect_empty(rect)) {
		return;
	}
	for (int i = 0; i < damage->count; i++) {
		if (area(rect_union(damage->rects[i], rect)) == area(damage->rects[i])) {
			return;
		}
	}
	if (damage->count < DAMAGE_RECTS) {
		damage->rects[damage->count++] = rect;
		return;
	}
	int best = 0;
	for (int i = 1; i < damage->count; i++) {
		int64_t growth = area(rect_union(damage->rects[i], rect)) - area(damage->rects[i]);
		best = growth < area(rect_union(damage->rects[best], rect)) - area(damage->rects[best]) ? i : best;
	}
	damage->rects[best] = rect_union(damage->rects[best], rect);
}

void damage_merge(struct damage *damage, const struct damage *other) {
	for (int i = 0; i < other->count; i++) {
		damage_add(damage, other->rects[i]);
	}
}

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
		| (portal.output_sources && portal.xdg_outputs ? KIND_REGION : 0)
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
	case REGION:;
		struct output *output;
		wl_list_for_each(output, &portal.outputs, link) {
			if (rect_overlaps(output->logical, target->region)) {
				return true;
			}
		}
	}
	return false;
}

bool gbm_open(dev_t device) {
	if (portal.gbm && portal.gbm_device == device) {
		return true;
	}
	drmDevice *drm;
	if (drmGetDeviceFromDevId(device, 0, &drm) != 0) {
		return false;
	}
	int fd = drm->available_nodes & (1 << DRM_NODE_RENDER) ? open(drm->nodes[DRM_NODE_RENDER], O_RDWR | O_CLOEXEC) : -1;
	drmFreeDevice(&drm);
	struct gbm_device *gbm = fd >= 0 ? gbm_create_device(fd) : NULL;
	if (!gbm) {
		if (fd >= 0) {
			close(fd);
		}
		return false;
	}
	if (portal.gbm) {
		int old = gbm_device_get_fd(portal.gbm);
		gbm_device_destroy(portal.gbm);
		close(old);
	}
	portal.gbm = gbm;
	portal.gbm_device = device;
	return true;
}

bool modifier_usable(uint32_t format, uint64_t modifier) {
	return modifier == DRM_FORMAT_MOD_INVALID || gbm_device_get_format_modifier_plane_count(portal.gbm, format, modifier) > 0;
}

uint32_t modifier_planes(uint32_t format, uint64_t modifier) {
	int planes = modifier == DRM_FORMAT_MOD_INVALID ? 1 : gbm_device_get_format_modifier_plane_count(portal.gbm, format, modifier);
	return planes > 0 ? planes : 1;
}

static struct gbm_bo *allocate(uint32_t format, uint32_t width, uint32_t height, const uint64_t *modifiers, size_t count) {
	uint64_t explicit[count + 1];
	size_t n = 0;
	bool implicit = false;
	for (size_t i = 0; i < count; i++) {
		if (modifiers[i] == DRM_FORMAT_MOD_INVALID) {
			implicit = true;
		} else {
			explicit[n++] = modifiers[i];
		}
	}
	struct gbm_bo *bo = n ? gbm_bo_create_with_modifiers2(portal.gbm, width, height, format, explicit, n, GBM_BO_USE_RENDERING) : NULL;
	return bo || !implicit ? bo : gbm_bo_create(portal.gbm, width, height, format, GBM_BO_USE_RENDERING);
}

bool modifier_pick(uint32_t format, uint32_t width, uint32_t height, const uint64_t *modifiers, size_t count, uint64_t *picked) {
	struct gbm_bo *bo = portal.gbm ? allocate(format, width, height, modifiers, count) : NULL;
	if (!bo) {
		return false;
	}
	*picked = gbm_bo_get_modifier(bo);
	gbm_bo_destroy(bo);
	return true;
}

static struct buffer *buffer_new(uint32_t format, uint32_t width, uint32_t height) {
	struct buffer *buffer = calloc(1, sizeof(*buffer));
	if (buffer) {
		*buffer = (struct buffer){
			.format = format,
			.width = width,
			.height = height,
			.fds = { -1, -1, -1, -1 },
			.damage = { 1, { { 0, 0, width, height } } },
		};
		wl_list_init(&buffer->link);
	}
	return buffer;
}

struct buffer *buffer_shm(uint32_t format, uint32_t width, uint32_t height) {
	struct buffer *buffer = buffer_new(format, width, height);
	if (!buffer) {
		return NULL;
	}
	buffer->planes = 1;
	buffer->strides[0] = width * 4;
	buffer->size = (size_t)buffer->strides[0] * height;
	buffer->sizes[0] = buffer->size;
	buffer->fds[0] = memfd_create("blit", MFD_CLOEXEC);
	if (buffer->fds[0] < 0 || ftruncate(buffer->fds[0], buffer->size) < 0
			|| (buffer->map = mmap(NULL, buffer->size, PROT_READ | PROT_WRITE, MAP_SHARED, buffer->fds[0], 0)) == MAP_FAILED) {
		buffer->map = NULL;
		buffer_free(buffer);
		return NULL;
	}
	struct wl_shm_pool *pool = wl_shm_create_pool(portal.shm, buffer->fds[0], buffer->size);
	buffer->wl = wl_shm_pool_create_buffer(pool, 0, width, height, buffer->strides[0], shm_from_drm(format));
	wl_shm_pool_destroy(pool);
	return buffer;
}

struct buffer *buffer_dmabuf(uint32_t format, uint32_t width, uint32_t height, uint64_t modifier) {
	struct gbm_bo *bo = portal.gbm && portal.dmabuf ? allocate(format, width, height, &modifier, 1) : NULL;
	struct buffer *buffer = bo ? buffer_new(format, width, height) : NULL;
	if (!buffer) {
		if (bo) {
			gbm_bo_destroy(bo);
		}
		return NULL;
	}
	buffer->planes = gbm_bo_get_plane_count(bo);
	struct zwp_linux_buffer_params_v1 *params = zwp_linux_dmabuf_v1_create_params(portal.dmabuf);
	bool complete = buffer->planes > 0 && buffer->planes <= 4;
	for (int i = 0; complete && i < buffer->planes; i++) {
		buffer->fds[i] = gbm_bo_get_fd_for_plane(bo, i);
		buffer->strides[i] = gbm_bo_get_stride_for_plane(bo, i);
		buffer->offsets[i] = gbm_bo_get_offset(bo, i);
		complete = buffer->fds[i] >= 0;
		off_t end = complete ? lseek(buffer->fds[i], 0, SEEK_END) : -1;
		buffer->sizes[i] = end > buffer->offsets[i] ? end - buffer->offsets[i] : buffer->strides[i] * height;
		if (complete) {
			zwp_linux_buffer_params_v1_add(params, buffer->fds[i], i, buffer->offsets[i], buffer->strides[i], modifier >> 32, modifier & 0xffffffff);
		}
	}
	if (complete) {
		buffer->wl = zwp_linux_buffer_params_v1_create_immed(params, width, height, format, 0);
	}
	zwp_linux_buffer_params_v1_destroy(params);
	gbm_bo_destroy(bo);
	if (!buffer->wl) {
		buffer_free(buffer);
		return NULL;
	}
	return buffer;
}

void buffer_free(struct buffer *buffer) {
	if (buffer->wl) {
		wl_buffer_destroy(buffer->wl);
	}
	if (buffer->map) {
		munmap(buffer->map, buffer->size);
	}
	for (int i = 0; i < 4; i++) {
		if (buffer->fds[i] >= 0) {
			close(buffer->fds[i]);
		}
	}
	wl_list_remove(&buffer->link);
	free(buffer);
}
