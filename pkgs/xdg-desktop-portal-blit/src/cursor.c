#include <stdlib.h>
#include <string.h>

#include "ext-image-capture-source-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "portal.h"

static void enter(void *data, struct ext_image_copy_capture_cursor_session_v1 *session) {
	struct cursor *cursor = data;
	cursor->inside = true;
	cursor->changed(cursor->data);
}

static void leave(void *data, struct ext_image_copy_capture_cursor_session_v1 *session) {
	struct cursor *cursor = data;
	cursor->inside = false;
	cursor->changed(cursor->data);
}

static void position(void *data, struct ext_image_copy_capture_cursor_session_v1 *session, int32_t x, int32_t y) {
	struct cursor *cursor = data;
	cursor->x = x;
	cursor->y = y;
	cursor->changed(cursor->data);
}

static void hotspot(void *data, struct ext_image_copy_capture_cursor_session_v1 *session, int32_t x, int32_t y) {
	struct cursor *cursor = data;
	cursor->hotspot_x = x;
	cursor->hotspot_y = y;
	cursor->changed(cursor->data);
}

static const struct ext_image_copy_capture_cursor_session_v1_listener cursor_listener = {
	.enter = enter,
	.leave = leave,
	.position = position,
	.hotspot = hotspot,
};

static void image_constraints(void *data) {
	struct cursor *cursor = data;
	const struct constraints *constraints = capture_constraints(cursor->capture);
	const struct format *format = format_shm(constraints, true);
	capture_cancel(cursor->capture);
	if (cursor->buffer) {
		buffer_free(cursor->buffer);
		cursor->buffer = NULL;
	}
	if (!format || constraints->width > cursor->limit || constraints->height > cursor->limit) {
		say(LOG_WARNING, "cannot transfer a %ux%u cursor image", constraints->width, constraints->height);
		return;
	}
	if ((cursor->buffer = buffer_shm(format->drm, constraints->width, constraints->height))) {
		capture_frame(cursor->capture, cursor->buffer);
	}
}

static void image_ready(void *data, const struct frame *frame) {
	struct cursor *cursor = data;
	struct buffer *buffer = cursor->buffer;
	uint8_t *image = malloc((size_t)buffer->width * buffer->height * 4);
	if (image) {
		for (uint32_t y = 0; y < buffer->height; y++) {
			memcpy(image + (size_t)y * buffer->width * 4, (uint8_t *)buffer->map + (size_t)y * buffer->strides[0], buffer->width * 4);
		}
		free(cursor->image);
		cursor->image = image;
		cursor->width = buffer->width;
		cursor->height = buffer->height;
		cursor->format = format_drm(buffer->format);
		cursor->changed(cursor->data);
	}
	capture_frame(cursor->capture, buffer);
}

static void image_failed(void *data, bool constraints) {
	if (!constraints) {
		say(LOG_WARNING, "the cursor image could not be captured");
	}
}

static void image_stopped(void *data) {
	struct cursor *cursor = data;
	free(cursor->image);
	cursor->image = NULL;
	cursor->changed(cursor->data);
}

static const struct capture_events image_events = {
	.constraints = image_constraints,
	.ready = image_ready,
	.failed = image_failed,
	.stopped = image_stopped,
};

struct cursor *cursor_new(const struct target *target, uint32_t limit, void (*changed)(void *data), void *data) {
	struct ext_image_capture_source_v1 *source = portal.pointer ? source_create(target) : NULL;
	struct cursor *cursor = source ? calloc(1, sizeof(*cursor)) : NULL;
	if (!cursor) {
		if (source) {
			ext_image_capture_source_v1_destroy(source);
		}
		return NULL;
	}
	cursor->limit = limit;
	cursor->changed = changed;
	cursor->data = data;
	cursor->session = ext_image_copy_capture_manager_v1_create_pointer_cursor_session(portal.copy, source, portal.pointer);
	ext_image_capture_source_v1_destroy(source);
	ext_image_copy_capture_cursor_session_v1_add_listener(cursor->session, &cursor_listener, cursor);
	cursor->capture = capture_wrap(ext_image_copy_capture_cursor_session_v1_get_capture_session(cursor->session), &image_events, cursor);
	if (!cursor->capture) {
		cursor_free(cursor);
		return NULL;
	}
	return cursor;
}

void cursor_free(struct cursor *cursor) {
	if (cursor->capture) {
		capture_free(cursor->capture);
	}
	if (cursor->buffer) {
		buffer_free(cursor->buffer);
	}
	ext_image_copy_capture_cursor_session_v1_destroy(cursor->session);
	free(cursor->image);
	free(cursor);
}
