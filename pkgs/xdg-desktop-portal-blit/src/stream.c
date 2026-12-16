#include <errno.h>
#include <pipewire/pipewire.h>
#include <spa/buffer/meta.h>
#include <spa/param/video/format-utils.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "portal.h"

enum { DEFAULT_FPS = 60, MAX_FPS = 1000, MAX_PARAMS = 32, CURSOR_LIMIT = 256 };

struct stream {
	struct capture *capture;
	struct cursor *cursor;
	struct pw_stream *pw;
	struct spa_hook listener;
	struct wl_list buffers;
	const struct format *format;
	uint64_t modifier;
	uint32_t width, height, max_fps, transform;
	bool dmabuf, shm_only, streaming, started, cursor_dirty;
	uint64_t interval, last, cursor_last, sequence;
	struct pw_buffer *current;
	sd_event_source *timer, *ending;
	const struct stream_events *events;
	void *data;
};

static uint64_t now(void) {
	struct timespec t;
	clock_gettime(CLOCK_MONOTONIC, &t);
	return (uint64_t)t.tv_sec * SPA_NSEC_PER_SEC + t.tv_nsec;
}

static int ended(sd_event_source *source, void *data) {
	struct stream *stream = data;
	stream->events->ended(stream->data);
	return 0;
}

static void end(struct stream *stream) {
	if (!stream->ending) {
		sd_event_add_defer(portal.event, &stream->ending, ended, stream);
	}
}

static void capture_next(struct stream *stream);
static void cursor_next(struct stream *stream);

static int timeout(sd_event_source *source, uint64_t usec, void *data) {
	capture_next(data);
	cursor_next(data);
	return 0;
}

static void wait_until(struct stream *stream, uint64_t deadline) {
	uint64_t usec = (deadline + 999) / 1000, armed;
	int enabled;
	if (!stream->timer) {
		sd_event_add_time(portal.event, &stream->timer, CLOCK_MONOTONIC, usec, 1, timeout, stream);
		return;
	}
	bool earlier = sd_event_source_get_enabled(stream->timer, &enabled) < 0 || enabled == SD_EVENT_OFF
		|| sd_event_source_get_time(stream->timer, &armed) < 0 || usec < armed;
	if (earlier) {
		sd_event_source_set_time(stream->timer, usec);
		sd_event_source_set_enabled(stream->timer, SD_EVENT_ONESHOT);
	}
}

static uint64_t retry_interval(const struct stream *stream) {
	return stream->interval ? stream->interval : SPA_NSEC_PER_SEC / DEFAULT_FPS;
}

static void describe(struct stream *stream, struct spa_buffer *spa, const struct damage *damage, uint64_t time) {
	struct spa_meta_header *header = spa_buffer_find_meta_data(spa, SPA_META_Header, sizeof(*header));
	if (header) {
		*header = (struct spa_meta_header){ .pts = time, .seq = stream->sequence++ };
	}
	struct spa_meta_videotransform *transform = spa_buffer_find_meta_data(spa, SPA_META_VideoTransform, sizeof(*transform));
	if (transform) {
		transform->transform = stream->transform;
	}
	struct spa_meta *meta = spa_buffer_find_meta(spa, SPA_META_VideoDamage);
	if (meta) {
		struct spa_meta_region *region = spa_meta_first(meta);
		for (int i = 0; i < damage->count && spa_meta_check(region + 1, meta); i++, region++) {
			struct rect r = damage->rects[i];
			region->region = SPA_REGION(r.x, r.y, r.w, r.h);
		}
		if (spa_meta_check(region, meta)) {
			region->region = SPA_REGION(0, 0, 0, 0);
		}
	}
	const struct cursor *cursor = stream->cursor;
	struct spa_meta *cursor_meta = spa_buffer_find_meta(spa, SPA_META_Cursor);
	if (!cursor_meta || cursor_meta->size < sizeof(struct spa_meta_cursor)) {
		return;
	}
	struct spa_meta_cursor *c = cursor_meta->data;
	*c = (struct spa_meta_cursor){ .id = cursor && cursor->inside };
	if (!c->id) {
		return;
	}
	c->position = SPA_POINT(cursor->x, cursor->y);
	c->hotspot = SPA_POINT(cursor->hotspot_x, cursor->hotspot_y);
	size_t bytes = (size_t)cursor->width * cursor->height * 4;
	if (cursor->image && sizeof(*c) + sizeof(struct spa_meta_bitmap) + bytes <= cursor_meta->size) {
		c->bitmap_offset = sizeof(*c);
		struct spa_meta_bitmap *bitmap = SPA_PTROFF(c, c->bitmap_offset, struct spa_meta_bitmap);
		*bitmap = (struct spa_meta_bitmap){
			.format = cursor->format->spa,
			.size = SPA_RECTANGLE(cursor->width, cursor->height),
			.stride = cursor->width * 4,
			.offset = sizeof(*bitmap),
		};
		memcpy(SPA_PTROFF(bitmap, bitmap->offset, void), cursor->image, bytes);
	}
}

static void capture_next(struct stream *stream) {
	if (!stream->streaming || stream->current) {
		return;
	}
	uint64_t time = now();
	if (stream->last + stream->interval > time) {
		wait_until(stream, stream->last + stream->interval);
		return;
	}
	if (!(stream->current = pw_stream_dequeue_buffer(stream->pw))) {
		wait_until(stream, time + retry_interval(stream));
		return;
	}
	stream->last = time;
	capture_frame(stream->capture, stream->current->user_data);
}

static void cursor_next(struct stream *stream) {
	if (!stream->streaming || !stream->cursor_dirty) {
		return;
	}
	uint64_t time = now();
	if (stream->cursor_last + stream->interval > time) {
		wait_until(stream, stream->cursor_last + stream->interval);
		return;
	}
	struct pw_buffer *pw_buffer = pw_stream_dequeue_buffer(stream->pw);
	if (!pw_buffer) {
		wait_until(stream, time + retry_interval(stream));
		return;
	}
	stream->cursor_dirty = false;
	stream->cursor_last = time;
	struct spa_buffer *spa = pw_buffer->buffer;
	describe(stream, spa, &(struct damage){ 0 }, time);
	for (uint32_t i = 0; i < spa->n_datas; i++) {
		spa->datas[i].chunk->size = 0;
	}
	pw_stream_queue_buffer(stream->pw, pw_buffer);
	pw_stream_trigger_process(stream->pw);
}

static const struct spa_pod *format_pod(struct spa_pod_builder *b, const struct stream *stream, const struct format *format,
		const uint64_t *modifiers, size_t count, bool fixed) {
	uint32_t preferred = stream->max_fps < DEFAULT_FPS ? stream->max_fps : DEFAULT_FPS;
	struct spa_pod_frame object, choice;
	spa_pod_builder_push_object(b, &object, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
	spa_pod_builder_add(b,
		SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
		SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
		SPA_FORMAT_VIDEO_format, SPA_POD_Id(format->spa),
		SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&SPA_RECTANGLE(stream->width, stream->height)),
		SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
		SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(
			&SPA_FRACTION(preferred, 1), &SPA_FRACTION(1, 1), &SPA_FRACTION(stream->max_fps, 1)),
		0);
	if (count > 0) {
		spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY | (fixed ? 0 : SPA_POD_PROP_FLAG_DONT_FIXATE));
		if (fixed) {
			spa_pod_builder_long(b, modifiers[0]);
		} else {
			spa_pod_builder_push_choice(b, &choice, SPA_CHOICE_Enum, 0);
			spa_pod_builder_long(b, modifiers[0]);
			for (size_t i = 0; i < count; i++) {
				spa_pod_builder_long(b, modifiers[i]);
			}
			spa_pod_builder_pop(b, &choice);
		}
	}
	return spa_pod_builder_pop(b, &object);
}

static bool offers_shm(const struct constraints *constraints, uint32_t format) {
	uint32_t *entry;
	wl_array_for_each(entry, &constraints->shm) {
		if (*entry == format) {
			return true;
		}
	}
	return false;
}

static void add(const struct spa_pod **pods, uint32_t *n, const struct spa_pod *pod) {
	if (pod && *n < MAX_PARAMS) {
		pods[(*n)++] = pod;
	}
}

static uint32_t format_pods(struct stream *stream, struct spa_pod_builder *b, const struct spa_pod **pods,
		const struct format *fixed, const uint64_t *modifier) {
	const struct constraints *constraints = capture_constraints(stream->capture);
	uint32_t n = 0;
	if (fixed) {
		add(pods, &n, format_pod(b, stream, fixed, modifier, 1, true));
	}
	for (size_t i = 0; i < format_count && portal.gbm && !stream->shm_only; i++) {
		uint64_t modifiers[constraints->dmabuf.size / sizeof(struct modifier) + 1];
		size_t count = 0;
		struct modifier *entry;
		wl_array_for_each(entry, &constraints->dmabuf) {
			if (entry->format == formats[i].drm && modifier_usable(entry->format, entry->modifier)) {
				modifiers[count++] = entry->modifier;
			}
		}
		if (count > 0) {
			add(pods, &n, format_pod(b, stream, &formats[i], modifiers, count, false));
		}
	}
	for (size_t i = 0; i < format_count; i++) {
		if (offers_shm(constraints, formats[i].drm)) {
			add(pods, &n, format_pod(b, stream, &formats[i], NULL, 0, false));
		}
	}
	return n;
}

static void announce(struct stream *stream, const struct format *fixed, const uint64_t *modifier) {
	uint8_t storage[32768];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	const struct spa_pod *pods[MAX_PARAMS];
	uint32_t n = format_pods(stream, &b, pods, fixed, modifier);
	pw_stream_update_params(stream->pw, pods, n);
}

static void fixate(struct stream *stream, const struct format *format, const struct spa_pod_prop *prop) {
	uint32_t count, choice;
	const struct spa_pod *values = spa_pod_get_values(&prop->value, &count, &choice);
	const uint64_t *modifiers = SPA_POD_BODY_CONST(values);
	if (choice == SPA_CHOICE_Enum && count > 1) {
		modifiers++;
		count--;
	}
	uint64_t picked;
	if (modifier_pick(format->drm, stream->width, stream->height, modifiers, count, &picked)) {
		say(LOG_DEBUG, "fixating modifier %#llx", (unsigned long long)picked);
		announce(stream, format, &picked);
	} else {
		say(LOG_WARNING, "cannot allocate any offered modifier, falling back to shared memory");
		stream->shm_only = true;
		announce(stream, NULL, NULL);
	}
}

static void param_changed(void *data, uint32_t id, const struct spa_pod *param) {
	struct stream *stream = data;
	struct spa_video_info_raw info = { 0 };
	if (id != SPA_PARAM_Format || !param || spa_format_video_raw_parse(param, &info) < 0) {
		return;
	}
	const struct format *format = format_spa(info.format);
	if (!format) {
		return;
	}
	const struct spa_pod_prop *modifier = spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier);
	if (modifier && (modifier->flags & SPA_POD_PROP_FLAG_DONT_FIXATE)) {
		fixate(stream, format, modifier);
		return;
	}
	stream->format = format;
	stream->dmabuf = modifier;
	stream->modifier = info.modifier;
	stream->interval = info.max_framerate.num ? SPA_NSEC_PER_SEC * info.max_framerate.denom / info.max_framerate.num : 0;
	say(LOG_INFO, "streaming %ux%u in format %#x as %s, at most %u/%u frames per second", stream->width, stream->height,
		format->drm, stream->dmabuf ? "dmabuf" : "shared memory", info.max_framerate.num, info.max_framerate.denom);
	uint32_t blocks = stream->dmabuf ? modifier_planes(format->drm, stream->modifier) : 1;
	uint32_t type = stream->dmabuf ? SPA_DATA_DmaBuf : SPA_DATA_MemFd;
	uint32_t regions = sizeof(struct spa_meta_region) * (DAMAGE_RECTS + 1);
	uint32_t cursor = sizeof(struct spa_meta_cursor) + sizeof(struct spa_meta_bitmap) + CURSOR_LIMIT * CURSOR_LIMIT * 4;
	uint8_t storage[2048];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	const struct spa_pod *pods[MAX_PARAMS];
	uint32_t n = 0;
	add(pods, &n, spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
		SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
		SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(blocks),
		SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(1 << type)));
	add(pods, &n, spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
		SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
		SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_header))));
	add(pods, &n, spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
		SPA_PARAM_META_type, SPA_POD_Id(SPA_META_VideoTransform),
		SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_videotransform))));
	add(pods, &n, spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
		SPA_PARAM_META_type, SPA_POD_Id(SPA_META_VideoDamage),
		SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(regions, sizeof(struct spa_meta_region), regions)));
	if (stream->cursor) {
		add(pods, &n, spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
			SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Cursor),
			SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(cursor, sizeof(struct spa_meta_cursor), cursor)));
	}
	pw_stream_update_params(stream->pw, pods, n);
}

static void add_buffer(void *data, struct pw_buffer *pw_buffer) {
	struct stream *stream = data;
	uint32_t format = stream->format->drm;
	struct buffer *buffer = stream->dmabuf
		? buffer_dmabuf(format, stream->width, stream->height, stream->modifier)
		: buffer_shm(format, stream->width, stream->height);
	if (!buffer || (uint32_t)buffer->planes != pw_buffer->buffer->n_datas) {
		if (buffer) {
			buffer_free(buffer);
		}
		say(LOG_ERROR, "cannot allocate stream buffers");
		pw_stream_set_error(stream->pw, -ENOMEM, "cannot allocate buffers");
		return;
	}
	wl_list_insert(&stream->buffers, &buffer->link);
	pw_buffer->user_data = buffer;
	for (int i = 0; i < buffer->planes; i++) {
		struct spa_data *d = &pw_buffer->buffer->datas[i];
		d->type = stream->dmabuf ? SPA_DATA_DmaBuf : SPA_DATA_MemFd;
		d->flags = SPA_DATA_FLAG_READABLE | (stream->dmabuf ? 0 : SPA_DATA_FLAG_MAPPABLE);
		d->fd = buffer->fds[i];
		d->mapoffset = 0;
		d->maxsize = buffer->offsets[i] + buffer->strides[i] * buffer->height;
		d->data = NULL;
	}
}

static void remove_buffer(void *data, struct pw_buffer *pw_buffer) {
	struct stream *stream = data;
	if (pw_buffer == stream->current) {
		capture_cancel(stream->capture);
		stream->current = NULL;
	}
	if (pw_buffer->user_data) {
		buffer_free(pw_buffer->user_data);
		pw_buffer->user_data = NULL;
	}
}

static void process(void *data) {
	capture_next(data);
	cursor_next(data);
}

static void state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
	struct stream *stream = data;
	stream->streaming = state == PW_STREAM_STATE_STREAMING;
	uint32_t node = pw_stream_get_node_id(stream->pw);
	say(LOG_DEBUG, "stream %u is %s%s%s", node, pw_stream_state_as_string(state), error ? ": " : "", error ? error : "");
	if (state == PW_STREAM_STATE_ERROR || state == PW_STREAM_STATE_UNCONNECTED) {
		end(stream);
	} else if (state == PW_STREAM_STATE_PAUSED && !stream->started && node != SPA_ID_INVALID) {
		stream->started = true;
		stream->events->started(stream->data, node);
	} else if (stream->streaming) {
		pw_stream_trigger_process(stream->pw);
	}
}

static const struct pw_stream_events pw_events = {
	PW_VERSION_STREAM_EVENTS,
	.state_changed = state_changed,
	.param_changed = param_changed,
	.add_buffer = add_buffer,
	.remove_buffer = remove_buffer,
	.process = process,
};

static void connect(struct stream *stream) {
	stream->pw = pw_stream_new(portal.core, "xdg-desktop-portal-blit", pw_properties_new(PW_KEY_MEDIA_CLASS, "Video/Source", NULL));
	if (!stream->pw) {
		end(stream);
		return;
	}
	pw_stream_add_listener(stream->pw, &stream->listener, &pw_events, stream);
	uint8_t storage[32768];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	const struct spa_pod *pods[MAX_PARAMS];
	uint32_t n = format_pods(stream, &b, pods, NULL, NULL);
	enum pw_stream_flags flags = PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_ALLOC_BUFFERS;
	if (n == 0) {
		say(LOG_ERROR, "the compositor offers no usable buffer format");
	}
	if (n == 0 || pw_stream_connect(stream->pw, PW_DIRECTION_OUTPUT, PW_ID_ANY, flags, pods, n) < 0) {
		end(stream);
	}
}

static void constraints(void *data) {
	struct stream *stream = data;
	const struct constraints *constraints = capture_constraints(stream->capture);
	if (constraints->device && !gbm_open(constraints->device)) {
		say(LOG_WARNING, "cannot open the compositor's render device, using shared memory");
	}
	stream->width = constraints->width;
	stream->height = constraints->height;
	if (stream->pw) {
		announce(stream, NULL, NULL);
	} else {
		connect(stream);
	}
}

static void ready(void *data, const struct frame *frame) {
	struct stream *stream = data;
	struct pw_buffer *pw_buffer = stream->current;
	stream->current = NULL;
	if (!pw_buffer) {
		return;
	}
	struct buffer *buffer = pw_buffer->user_data, *other;
	wl_list_for_each(other, &stream->buffers, link) {
		if (other != buffer) {
			damage_merge(&other->damage, &frame->damage);
		}
	}
	struct spa_buffer *spa = pw_buffer->buffer;
	stream->transform = frame->transform;
	stream->cursor_dirty = false;
	stream->cursor_last = now();
	describe(stream, spa, &frame->damage, frame->time);
	for (uint32_t i = 0; i < spa->n_datas; i++) {
		*spa->datas[i].chunk = (struct spa_chunk){
			.offset = buffer->offsets[i],
			.stride = buffer->strides[i],
			.size = buffer->strides[i] * buffer->height,
		};
	}
	pw_stream_queue_buffer(stream->pw, pw_buffer);
	pw_stream_trigger_process(stream->pw);
}

static void failed(void *data, bool constraints) {
	struct stream *stream = data;
	if (stream->current) {
		pw_stream_return_buffer(stream->pw, stream->current);
		stream->current = NULL;
	}
	wait_until(stream, now() + retry_interval(stream));
}

static void stopped(void *data) {
	say(LOG_INFO, "the captured source is gone");
	end(data);
}

static const struct capture_events capture_events = {
	.constraints = constraints,
	.ready = ready,
	.failed = failed,
	.stopped = stopped,
};

static void cursor_changed(void *data) {
	struct stream *stream = data;
	stream->cursor_dirty = true;
	cursor_next(stream);
}

struct stream *stream_new(const struct target *target, enum cursor_mode cursor_mode, const struct stream_events *events, void *data) {
	struct stream *stream = calloc(1, sizeof(*stream));
	if (!stream) {
		return NULL;
	}
	wl_list_init(&stream->buffers);
	stream->events = events;
	stream->data = data;
	stream->max_fps = config_number("max-fps", MAX_FPS, 1, MAX_FPS);
	if (!(stream->capture = capture_new(target, cursor_mode == CURSOR_EMBEDDED, &capture_events, stream))) {
		free(stream);
		return NULL;
	}
	if (cursor_mode == CURSOR_METADATA && !(stream->cursor = cursor_new(target, CURSOR_LIMIT, cursor_changed, stream))) {
		say(LOG_WARNING, "the cursor cannot be captured separately, so the stream shows none");
	}
	return stream;
}

void stream_free(struct stream *stream) {
	if (stream->cursor) {
		cursor_free(stream->cursor);
	}
	capture_free(stream->capture);
	if (stream->pw) {
		spa_hook_remove(&stream->listener);
		pw_stream_destroy(stream->pw);
	}
	struct buffer *buffer, *next;
	wl_list_for_each_safe(buffer, next, &stream->buffers, link) {
		buffer_free(buffer);
	}
	sd_event_source_unref(stream->timer);
	sd_event_source_unref(stream->ending);
	free(stream);
}
