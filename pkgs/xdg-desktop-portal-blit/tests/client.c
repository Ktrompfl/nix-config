#include <pipewire/pipewire.h>
#include <spa/buffer/meta.h>
#include <spa/param/video/format-utils.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <systemd/sd-bus.h>
#include <time.h>
#include <unistd.h>

static const char portal[] = "org.freedesktop.impl.portal.desktop.blit";
static const char object[] = "/org/freedesktop/portal/desktop";
static const char screencast[] = "org.freedesktop.impl.portal.ScreenCast";

static sd_bus *bus;
static char session[64];
static struct pw_main_loop *loop;
static struct pw_core *core;
static struct pw_stream *stream;
static struct spa_video_info_raw info;
static struct spa_source *linker;
static struct pw_proxy *link_proxy;
static uint32_t node;
static int link_attempts;
static bool linked;
static int wanted = 0, frames, cursor_only, cursor_visible, cursor_bitmaps;
static uint32_t pixel;
static struct timespec start;

static double elapsed(void) {
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return (now.tv_sec - start.tv_sec) + (now.tv_nsec - start.tv_nsec) / 1e9;
}

static int call(const char *method, sd_bus_message **reply, const char *types, uint32_t cursor, const char *restore) {
	static unsigned requests;
	char handle[64];
	snprintf(handle, sizeof(handle), "/r/%d/%u", getpid(), ++requests);
	sd_bus_message *m = NULL;
	sd_bus_error error = SD_BUS_ERROR_NULL;
	int r = sd_bus_message_new_method_call(bus, &m, portal, object, screencast, method);
	if (r >= 0) {
		r = sd_bus_message_append(m, "oo", handle, session);
	}
	if (r >= 0 && !strcmp(method, "CreateSession")) {
		r = sd_bus_message_append(m, "sa{sv}", "app", 0);
	} else if (r >= 0 && !strcmp(method, "Start")) {
		r = sd_bus_message_append(m, "ssa{sv}", "app", "", 0);
	} else if (r >= 0) {
		char vendor[64] = "", target[256] = "", app_id[256] = "";
		if (restore) {
			sscanf(restore, "%63[^,],%255[^,],%255s", vendor, target, app_id);
		}
		r = sd_bus_message_append(m, "s", "app");
		if (r >= 0) {
			r = sd_bus_message_open_container(m, 'a', "{sv}");
		}
		if (r >= 0) {
			r = sd_bus_message_append(m, "{sv}{sv}{sv}", "types", "u", (uint32_t)strtoul(types, NULL, 10), "cursor_mode", "u", cursor, "persist_mode", "u", 2);
		}
		if (r >= 0 && restore) {
			r = sd_bus_message_append(m, "{sv}", "restore_data", "(suv)", vendor, 2, "a{sv}", 2, "target", "s", target, "app_id", "s", app_id);
		}
		if (r >= 0) {
			r = sd_bus_message_close_container(m);
		}
	}
	if (r >= 0) {
		r = sd_bus_call(bus, m, 60 * 1000000, &error, reply);
	}
	if (r < 0) {
		printf("error %s %s\n", method, error.message ? error.message : strerror(-r));
	}
	sd_bus_error_free(&error);
	sd_bus_message_unref(m);
	return r;
}

static uint32_t response(sd_bus_message *reply) {
	uint32_t value = 2;
	sd_bus_message_read(reply, "u", &value);
	return value;
}

static int print_started(sd_bus_message *reply, uint32_t *node) {
	const char *key, *target = "", *app_id = "", *vendor, *k1, *k2;
	uint32_t code = response(reply), type, version;
	int r = sd_bus_message_enter_container(reply, 'a', "{sv}");
	while (r >= 0 && (r = sd_bus_message_enter_container(reply, 'e', "sv")) > 0) {
		r = sd_bus_message_read(reply, "s", &key);
		if (r >= 0 && !strcmp(key, "streams")) {
			r = sd_bus_message_read(reply, "v", "a(ua{sv})", 1, node, 1, &k1, "u", &type);
		} else if (r >= 0 && !strcmp(key, "restore_data")) {
			r = sd_bus_message_read(reply, "v", "(suv)", &vendor, &version, "a{sv}", 2, &k1, "s", &target, &k2, "s", &app_id);
		} else if (r >= 0) {
			r = sd_bus_message_skip(reply, "v");
		}
		if (r >= 0) {
			r = sd_bus_message_exit_container(reply);
		}
	}
	printf("started %u node %u target %s app_id %s\n", code, *node, target, app_id);
	return r;
}

static int closed(sd_bus_message *message, void *data, sd_bus_error *error) {
	printf("closed\n");
	pw_main_loop_quit(loop);
	return 0;
}

static void param_changed(void *data, uint32_t id, const struct spa_pod *param) {
	if (id != SPA_PARAM_Format || !param || spa_format_video_raw_parse(param, &info) < 0) {
		return;
	}
	printf("format %ux%u maxfps %u/%u\n", info.size.width, info.size.height, info.max_framerate.num, info.max_framerate.denom);
	uint8_t storage[1024];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	int cursor = sizeof(struct spa_meta_cursor) + sizeof(struct spa_meta_bitmap) + 256 * 256 * 4;
	const struct spa_pod *params[] = {
		spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
			SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(1 << SPA_DATA_MemFd)),
		spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
			SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Cursor),
			SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(cursor, sizeof(struct spa_meta_cursor), cursor)),
	};
	pw_stream_update_params(stream, params, 2);
}

static void process(void *data) {
	struct pw_buffer *buffer = pw_stream_dequeue_buffer(stream);
	if (!buffer) {
		return;
	}
	struct spa_buffer *spa = buffer->buffer;
	struct spa_meta_cursor *cursor = spa_buffer_find_meta_data(spa, SPA_META_Cursor, sizeof(*cursor));
	if (cursor && cursor->id) {
		cursor_visible++;
		cursor_bitmaps += cursor->bitmap_offset != 0;
	}
	struct spa_data *d = &spa->datas[0];
	if (d->chunk->size == 0) {
		cursor_only++;
	} else {
		if (d->data) {
			size_t offset = d->chunk->offset + (size_t)d->chunk->stride * (info.size.height / 2) + (info.size.width / 2) * 4;
			memcpy(&pixel, (const uint8_t *)d->data + offset, sizeof(pixel));
		}
		if (frames++ == 0) {
			clock_gettime(CLOCK_MONOTONIC, &start);
		}
	}
	pw_stream_queue_buffer(stream, buffer);
	if (frames >= wanted) {
		pw_main_loop_quit(loop);
	}
}

static void link_nodes(void *data, uint64_t expirations) {
	struct pw_properties *props = pw_properties_new(NULL, NULL);
	pw_properties_setf(props, PW_KEY_LINK_OUTPUT_NODE, "%u", node);
	pw_properties_setf(props, PW_KEY_LINK_INPUT_NODE, "%u", pw_stream_get_node_id(stream));
	if (link_proxy) {
		pw_proxy_destroy(link_proxy);
	}
	link_proxy = pw_core_create_object(core, "link-factory", PW_TYPE_INTERFACE_Link, PW_VERSION_LINK, &props->dict, 0);
	pw_properties_free(props);
}

static void link_soon(void) {
	pw_loop_update_timer(pw_main_loop_get_loop(loop), linker, &(struct timespec){ 0, 50000000 }, NULL, false);
}

static void state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
	if (state == PW_STREAM_STATE_PAUSED && !linked) {
		linked = true;
		link_soon();
	} else if (state == PW_STREAM_STATE_ERROR || (linked && state == PW_STREAM_STATE_UNCONNECTED)) {
		printf("stream %s %s\n", pw_stream_state_as_string(state), error ? error : "");
		pw_main_loop_quit(loop);
	}
}

static const struct pw_stream_events events = {
	PW_VERSION_STREAM_EVENTS,
	.state_changed = state_changed,
	.param_changed = param_changed,
	.process = process,
};

static void core_error(void *data, uint32_t id, int seq, int res, const char *message) {
	if (strstr(message, "link-factory") && ++link_attempts < 100) {
		link_soon();
		return;
	}
	printf("error pipewire %s\n", message);
	pw_main_loop_quit(loop);
}

static const struct pw_core_events core_events = {
	PW_VERSION_CORE_EVENTS,
	.error = core_error,
};

static void bus_event(void *data, int fd, uint32_t mask) {
	while (sd_bus_process(bus, NULL) > 0) {
	}
}

static void timeout(void *data, uint64_t expirations) {
	pw_main_loop_quit(loop);
}

static void consume(uint32_t fps, int seconds) {
	struct pw_loop *l = pw_main_loop_get_loop(loop);
	struct pw_context *context = pw_context_new(l, NULL, 0);
	core = pw_context_connect(context, NULL, 0);
	if (!core) {
		printf("error pipewire\n");
		return;
	}
	struct spa_hook core_listener;
	pw_core_add_listener(core, &core_listener, &core_events, NULL);
	stream = pw_stream_new(core, "blit-test", pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", NULL));
	struct spa_hook listener;
	pw_stream_add_listener(stream, &listener, &events, NULL);
	linker = pw_loop_add_timer(l, link_nodes, NULL);
	uint8_t storage[1024];
	struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
	const struct spa_pod *format = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
		SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
		SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
		SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA),
		SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&SPA_RECTANGLE(320, 240), &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(8192, 8192)),
		SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
		SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(fps, 1), &SPA_FRACTION(1, 1), &SPA_FRACTION(fps, 1)));
	pw_stream_connect(stream, PW_DIRECTION_INPUT, PW_ID_ANY, PW_STREAM_FLAG_MAP_BUFFERS, &format, 1);
	pw_loop_add_io(l, sd_bus_get_fd(bus), SPA_IO_IN, false, bus_event, NULL);
	struct spa_source *timer = pw_loop_add_timer(l, timeout, NULL);
	pw_loop_update_timer(l, timer, &(struct timespec){ seconds, 0 }, NULL, false);
	bus_event(NULL, 0, 0);
	pw_main_loop_run(loop);
	printf("frames %d seconds %.2f pixel %#x cursor-only %d cursor-visible %d cursor-bitmaps %d\n",
		frames, frames > 1 ? elapsed() : 0, pixel & 0xffffff, cursor_only, cursor_visible, cursor_bitmaps);
	spa_hook_remove(&listener);
	pw_stream_destroy(stream);
	pw_core_disconnect(core);
	pw_context_destroy(context);
}

int main(int argc, char **argv) {
	const char *types = "1", *restore = NULL;
	uint32_t cursor = 1, fps = 60;
	int seconds = 10, opt;
	bool reselect = false, close = false;
	while ((opt = getopt(argc, argv, "t:c:r:Rn:f:w:x")) != -1) {
		switch (opt) {
		case 't': types = optarg; break;
		case 'c': cursor = strtoul(optarg, NULL, 10); break;
		case 'r': restore = optarg; break;
		case 'R': reselect = true; break;
		case 'n': wanted = atoi(optarg); break;
		case 'f': fps = strtoul(optarg, NULL, 10); break;
		case 'w': seconds = atoi(optarg); break;
		case 'x': close = true; break;
		default:
			fprintf(stderr, "usage: %s [-t types] [-c cursor] [-r vendor,target,app_id] [-R] [-n frames] [-f fps] [-w seconds] [-x]\n", argv[0]);
			return 2;
		}
	}
	setvbuf(stdout, NULL, _IOLBF, 0);
	pw_init(&argc, &argv);
	loop = pw_main_loop_new(NULL);
	if (sd_bus_open_user(&bus) < 0) {
		printf("error bus\n");
		return 1;
	}
	snprintf(session, sizeof(session), "/s/%d", getpid());
	printf("session %s\n", session);
	sd_bus_match_signal(bus, NULL, portal, session, "org.freedesktop.impl.portal.Session", "Closed", closed, NULL);
	sd_bus_message *reply = NULL;
	uint32_t code = 2;
	if (call("CreateSession", &reply, NULL, 0, NULL) >= 0) {
		reply = sd_bus_message_unref(reply);
		for (int i = 0; i < 1 + reselect; i++) {
			if (call("SelectSources", &reply, types, cursor, i ? NULL : restore) >= 0) {
				printf("selected %u\n", code = response(reply));
				reply = sd_bus_message_unref(reply);
			}
		}
	}
	if (code == 0 && call("Start", &reply, NULL, 0, NULL) >= 0) {
		print_started(reply, &node);
		reply = sd_bus_message_unref(reply);
	}
	if (node && wanted) {
		consume(fps, seconds);
	}
	if (close) {
		sd_bus_call_method(bus, portal, session, "org.freedesktop.impl.portal.Session", "Close", NULL, NULL, "");
	}
	sd_bus_flush_close_unref(bus);
	pw_main_loop_destroy(loop);
	return 0;
}
