#include <drm_fourcc.h>
#include <fcntl.h>
#include <gbm.h>
#include <spa/param/video/raw.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xf86drm.h>

#include "linux-dmabuf-v1-client-protocol.h"
#include "portal.h"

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
