#include <pipewire/pipewire.h>
#include <spa/buffer/meta.h>
#include <spa/param/video/format-utils.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

struct consumer {
	struct pw_main_loop *loop;
	struct pw_stream *stream;
	int wanted, frames, cursor_only, cursor_visible, cursor_bitmaps, max_regions;
	bool dmabuf;
	uint32_t pixel;
	struct timespec start;
};

static double elapsed(const struct consumer *c) {
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (now.tv_sec - c->start.tv_sec) + (now.tv_nsec - c->start.tv_nsec) / 1e9;
}

static void param_changed(void *data, uint32_t id, const struct spa_pod *param) {
	struct consumer *c = data;
	struct spa_video_info_raw info = { 0 };
	if (id != SPA_PARAM_Format || !param || spa_format_video_raw_parse(param, &info) < 0) {
		return;
	}
	const struct spa_pod_prop *modifier = spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier);
	if (modifier && modifier->flags & SPA_POD_PROP_FLAG_DONT_FIXATE) {
		return;
	}
	c->dmabuf = modifier;
	printf("format %u size %ux%u dmabuf %d modifier %#llx maxfps %u/%u\n", info.format, info.size.width, info.size.height,
		c->dmabuf, (unsigned long long)info.modifier, info.max_framerate.num, info.max_framerate.denom);
	uint8_t storage[1024];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	int cursor = sizeof(struct spa_meta_cursor) + sizeof(struct spa_meta_bitmap) + 256 * 256 * 4;
	int regions = sizeof(struct spa_meta_region) * 16;
	const struct spa_pod *params[] = {
		spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
			SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(1 << (c->dmabuf ? SPA_DATA_DmaBuf : SPA_DATA_MemFd))),
		spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
			SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Cursor),
			SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(cursor, sizeof(struct spa_meta_cursor), cursor)),
		spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
			SPA_PARAM_META_type, SPA_POD_Id(SPA_META_VideoDamage),
			SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(regions, sizeof(struct spa_meta_region), regions)),
	};
	pw_stream_update_params(c->stream, params, 3);
	clock_gettime(CLOCK_MONOTONIC, &c->start);
}

static void process(void *data) {
	struct consumer *c = data;
	struct pw_buffer *buffer = pw_stream_dequeue_buffer(c->stream);
	if (!buffer) {
		return;
	}
	struct spa_buffer *spa = buffer->buffer;
	struct spa_meta_cursor *cursor = spa_buffer_find_meta_data(spa, SPA_META_Cursor, sizeof(*cursor));
	if (cursor && cursor->id) {
		c->cursor_visible++;
		c->cursor_bitmaps += cursor->bitmap_offset != 0;
	}
	struct spa_meta *damage = spa_buffer_find_meta(spa, SPA_META_VideoDamage);
	if (damage) {
		int count = 0;
		struct spa_meta_region *region;
		spa_meta_for_each(region, damage) {
			if (region->region.size.width == 0) {
				break;
			}
			count++;
		}
		c->max_regions = count > c->max_regions ? count : c->max_regions;
	}
	if (spa->datas[0].chunk->size == 0) {
		c->cursor_only++;
	} else {
		if (spa->datas[0].data && !c->dmabuf) {
			const uint8_t *row = (const uint8_t *)spa->datas[0].data + spa->datas[0].chunk->offset + 10 * spa->datas[0].chunk->stride;
			memcpy(&c->pixel, row + 40, sizeof(c->pixel));
		}
		c->frames++;
	}
	pw_stream_queue_buffer(c->stream, buffer);
	if (c->frames >= c->wanted) {
		pw_main_loop_quit(c->loop);
	}
}

static const struct pw_stream_events events = {
	PW_VERSION_STREAM_EVENTS,
	.param_changed = param_changed,
	.process = process,
};

int main(int argc, char **argv) {
	if (argc < 4) {
		fprintf(stderr, "usage: %s NODE FRAMES FPS [MODIFIER...]\n", argv[0]);
		return 2;
	}
	pw_init(&argc, &argv);
	struct consumer c = { .wanted = atoi(argv[2]) };
	uint32_t node = strtoul(argv[1], NULL, 10), fps = strtoul(argv[3], NULL, 10);
	c.loop = pw_main_loop_new(NULL);
	c.stream = pw_stream_new_simple(pw_main_loop_get_loop(c.loop), "blit-consumer",
		pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen", NULL), &events, &c);
	uint8_t storage[4096];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	struct spa_pod_frame object, choice;
	spa_pod_builder_push_object(&b, &object, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
	spa_pod_builder_add(&b,
		SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
		SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
		SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA),
		SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&SPA_RECTANGLE(320, 240), &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(8192, 8192)),
		SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
		SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(fps, 1), &SPA_FRACTION(1, 1), &SPA_FRACTION(fps, 1)),
		0);
	if (argc > 4) {
		spa_pod_builder_prop(&b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE);
		spa_pod_builder_push_choice(&b, &choice, SPA_CHOICE_Enum, 0);
		spa_pod_builder_long(&b, strtoull(argv[4], NULL, 0));
		for (int i = 4; i < argc; i++) {
			spa_pod_builder_long(&b, strtoull(argv[i], NULL, 0));
		}
		spa_pod_builder_pop(&b, &choice);
	}
	const struct spa_pod *format = spa_pod_builder_pop(&b, &object);
	pw_stream_connect(c.stream, PW_DIRECTION_INPUT, node, PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, &format, 1);
	pw_main_loop_run(c.loop);
	printf("frames %d seconds %.2f pixel %#x cursor-only %d cursor-visible %d cursor-bitmaps %d damage-regions %d\n",
		c.frames, elapsed(&c), c.pixel, c.cursor_only, c.cursor_visible, c.cursor_bitmaps, c.max_regions);
	return c.frames >= c.wanted ? 0 : 1;
}
