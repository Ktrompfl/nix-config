#include <stdlib.h>
#include <string.h>

#include "ext-image-capture-source-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "portal.h"

struct capture {
	struct ext_image_copy_capture_session_v1 *session;
	struct ext_image_copy_capture_frame_v1 *frame;
	struct constraints pending, current;
	struct frame next;
	const struct capture_events *events;
	void *data;
};

static void constraints_init(struct constraints *constraints) {
	*constraints = (struct constraints){ 0 };
	wl_array_init(&constraints->shm);
	wl_array_init(&constraints->dmabuf);
}

static void constraints_release(struct constraints *constraints) {
	wl_array_release(&constraints->shm);
	wl_array_release(&constraints->dmabuf);
}

static void buffer_size(void *data, struct ext_image_copy_capture_session_v1 *session, uint32_t width, uint32_t height) {
	struct capture *capture = data;
	capture->pending.width = width;
	capture->pending.height = height;
}

static void shm_format(void *data, struct ext_image_copy_capture_session_v1 *session, uint32_t format) {
	struct capture *capture = data;
	uint32_t *entry = wl_array_add(&capture->pending.shm, sizeof(*entry));
	if (entry) {
		*entry = drm_from_shm(format);
	}
}

static void dmabuf_device(void *data, struct ext_image_copy_capture_session_v1 *session, struct wl_array *device) {
	struct capture *capture = data;
	if (device->size == sizeof(dev_t)) {
		memcpy(&capture->pending.device, device->data, sizeof(dev_t));
	}
}

static void dmabuf_format(void *data, struct ext_image_copy_capture_session_v1 *session, uint32_t format, struct wl_array *modifiers) {
	struct capture *capture = data;
	uint64_t *modifier;
	wl_array_for_each(modifier, modifiers) {
		struct modifier *entry = wl_array_add(&capture->pending.dmabuf, sizeof(*entry));
		if (entry) {
			*entry = (struct modifier){ format, *modifier };
		}
	}
}

static void done(void *data, struct ext_image_copy_capture_session_v1 *session) {
	struct capture *capture = data;
	constraints_release(&capture->current);
	capture->current = capture->pending;
	constraints_init(&capture->pending);
	capture->events->constraints(capture->data);
}

static void stopped(void *data, struct ext_image_copy_capture_session_v1 *session) {
	struct capture *capture = data;
	capture_cancel(capture);
	capture->events->stopped(capture->data);
}

static const struct ext_image_copy_capture_session_v1_listener session_listener = {
	.buffer_size = buffer_size,
	.shm_format = shm_format,
	.dmabuf_device = dmabuf_device,
	.dmabuf_format = dmabuf_format,
	.done = done,
	.stopped = stopped,
};

static void transform(void *data, struct ext_image_copy_capture_frame_v1 *frame, uint32_t transform) {
	struct capture *capture = data;
	capture->next.transform = transform;
}

static void damage(void *data, struct ext_image_copy_capture_frame_v1 *frame, int32_t x, int32_t y, int32_t w, int32_t h) {
	struct capture *capture = data;
	damage_add(&capture->next.damage, (struct rect){ x, y, w, h });
}

static void presentation_time(void *data, struct ext_image_copy_capture_frame_v1 *frame, uint32_t high, uint32_t low, uint32_t nsec) {
	struct capture *capture = data;
	capture->next.time = (((uint64_t)high << 32) | low) * 1000000000 + nsec;
}

static void ready(void *data, struct ext_image_copy_capture_frame_v1 *frame) {
	struct capture *capture = data;
	struct frame result = capture->next;
	capture_cancel(capture);
	capture->events->ready(capture->data, &result);
}

static void failed(void *data, struct ext_image_copy_capture_frame_v1 *frame, uint32_t reason) {
	struct capture *capture = data;
	capture_cancel(capture);
	if (reason != EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_STOPPED) {
		capture->events->failed(capture->data, reason == EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_BUFFER_CONSTRAINTS);
	}
}

static const struct ext_image_copy_capture_frame_v1_listener frame_listener = {
	.transform = transform,
	.damage = damage,
	.presentation_time = presentation_time,
	.ready = ready,
	.failed = failed,
};

struct capture *capture_wrap(struct ext_image_copy_capture_session_v1 *session, const struct capture_events *events, void *data) {
	struct capture *capture = calloc(1, sizeof(*capture));
	if (!capture) {
		ext_image_copy_capture_session_v1_destroy(session);
		return NULL;
	}
	constraints_init(&capture->pending);
	constraints_init(&capture->current);
	capture->session = session;
	capture->events = events;
	capture->data = data;
	ext_image_copy_capture_session_v1_add_listener(session, &session_listener, capture);
	return capture;
}

struct capture *capture_new(const struct target *target, bool cursors, const struct capture_events *events, void *data) {
	struct ext_image_capture_source_v1 *source = source_create(target);
	if (!source) {
		return NULL;
	}
	uint32_t options = cursors ? EXT_IMAGE_COPY_CAPTURE_MANAGER_V1_OPTIONS_PAINT_CURSORS : 0;
	struct ext_image_copy_capture_session_v1 *session = ext_image_copy_capture_manager_v1_create_session(portal.copy, source, options);
	ext_image_capture_source_v1_destroy(source);
	return capture_wrap(session, events, data);
}

const struct constraints *capture_constraints(const struct capture *capture) {
	return &capture->current;
}

void capture_frame(struct capture *capture, struct buffer *buffer) {
	capture_cancel(capture);
	capture->frame = ext_image_copy_capture_session_v1_create_frame(capture->session);
	ext_image_copy_capture_frame_v1_add_listener(capture->frame, &frame_listener, capture);
	ext_image_copy_capture_frame_v1_attach_buffer(capture->frame, buffer->wl);
	for (int i = 0; i < buffer->damage.count; i++) {
		struct rect d = buffer->damage.rects[i];
		ext_image_copy_capture_frame_v1_damage_buffer(capture->frame, d.x, d.y, d.w, d.h);
	}
	ext_image_copy_capture_frame_v1_capture(capture->frame);
	buffer->damage = (struct damage){ 0 };
}

void capture_cancel(struct capture *capture) {
	if (capture->frame) {
		ext_image_copy_capture_frame_v1_destroy(capture->frame);
		capture->frame = NULL;
	}
	capture->next = (struct frame){ 0 };
}

void capture_free(struct capture *capture) {
	capture_cancel(capture);
	ext_image_copy_capture_session_v1_destroy(capture->session);
	constraints_release(&capture->pending);
	constraints_release(&capture->current);
	free(capture);
}
