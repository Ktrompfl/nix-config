#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <zlib.h>

#include "portal.h"

enum { SUCCESS = 0, CANCELLED = 1, FAILED = 2 };

static const uint64_t timeout_usec = 10 * 1000000;
static const time_t keep_seconds = 5 * 60;

struct part {
	struct shot *shot;
	struct capture *capture;
	struct buffer *buffer;
	struct rect logical;
	uint32_t transform;
	bool done;
};

struct shot {
	sd_bus_message *call;
	struct request request;
	struct pick *pick;
	sd_event_source *timeout;
	struct rect bounds;
	bool color;
	size_t count;
	struct part *parts;
};

static struct properties {
	uint32_t version;
} properties = { 2 };

static void shot_free(struct shot *shot) {
	if (shot->pick) {
		pick_cancel(shot->pick);
	}
	request_unexport(&shot->request);
	for (size_t i = 0; i < shot->count; i++) {
		if (shot->parts[i].capture) {
			capture_free(shot->parts[i].capture);
		}
		if (shot->parts[i].buffer) {
			buffer_free(shot->parts[i].buffer);
		}
	}
	free(shot->parts);
	sd_event_source_unref(shot->timeout);
	sd_bus_message_unref(shot->call);
	free(shot);
}

static void finish(struct shot *shot, uint32_t response, const char *uri) {
	if (shot->color) {
		sd_bus_reply_method_return(shot->call, "ua{sv}", response, 0);
	} else if (uri) {
		sd_bus_reply_method_return(shot->call, "ua{sv}", response, 1, "uri", "s", uri);
	} else {
		sd_bus_reply_method_return(shot->call, "ua{sv}", response, 0);
	}
	shot_free(shot);
}

static uint32_t shown_width(const struct part *part) {
	return part->transform & 1 ? part->buffer->height : part->buffer->width;
}

static uint32_t shown_height(const struct part *part) {
	return part->transform & 1 ? part->buffer->width : part->buffer->height;
}

static const uint8_t *pixel_at(const struct part *part, int32_t x, int32_t y) {
	int32_t p = 2 * x + 1 - (int32_t)shown_width(part), q = 2 * y + 1 - (int32_t)shown_height(part);
	if (part->transform & WL_OUTPUT_TRANSFORM_FLIPPED) {
		p = -p;
	}
	int32_t rotated[4][2] = { { p, q }, { q, -p }, { -p, -q }, { -q, p } };
	const int32_t *u = rotated[part->transform & 3];
	const struct buffer *buffer = part->buffer;
	int32_t bx = (u[0] + (int32_t)buffer->width - 1) / 2, by = (u[1] + (int32_t)buffer->height - 1) / 2;
	return (const uint8_t *)buffer->map + (size_t)by * buffer->strides[0] + (size_t)bx * 4;
}

static void to_rgb(uint8_t *target, const uint8_t *pixel, const struct format *format) {
	uint32_t value, mask = (1u << format->depth) - 1, shift = format->depth - 8;
	memcpy(&value, pixel, sizeof(value));
	target[0] = ((value >> format->red) & mask) >> shift;
	target[1] = ((value >> format->green) & mask) >> shift;
	target[2] = ((value >> format->blue) & mask) >> shift;
}

static void layout(const struct shot *shot, struct rect *extents) {
	int32_t right = 0;
	for (size_t i = 0; i < shot->count; i++) {
		const struct part *part = &shot->parts[i];
		bool known = part->logical.w > 0 && part->logical.h > 0;
		extents[i] = known ? part->logical : (struct rect){ right, 0, shown_width(part), shown_height(part) };
		right = extents[i].x + extents[i].w > right ? extents[i].x + extents[i].w : right;
	}
}

static int64_t clamp(int64_t value, int64_t low, int64_t high) {
	return value < low ? low : value > high ? high : value;
}

static uint8_t *compose(const struct shot *shot, uint32_t *width, uint32_t *height) {
	struct rect extents[shot->count], all = shot->bounds;
	double scale = 0;
	layout(shot, extents);
	for (size_t i = 0; i < shot->count; i++) {
		all = rect_empty(shot->bounds) ? rect_union(all, extents[i]) : all;
		scale = fmax(scale, (double)shown_width(&shot->parts[i]) / extents[i].w);
	}
	*width = ceil(all.w * scale);
	*height = ceil(all.h * scale);
	size_t row = (size_t)*width * 3 + 1;
	uint8_t *rows = *width && *height ? calloc(row, *height) : NULL;
	for (size_t i = 0; rows && i < shot->count; i++) {
		const struct part *part = &shot->parts[i];
		const struct format *format = format_drm(part->buffer->format);
		int64_t x0 = llround((extents[i].x - all.x) * scale), y0 = llround((extents[i].y - all.y) * scale);
		int64_t w = llround(extents[i].w * scale), h = llround(extents[i].h * scale);
		for (int64_t y = clamp(y0, 0, *height); y < clamp(y0 + h, 0, *height); y++) {
			uint8_t *target = rows + y * row + 1;
			for (int64_t x = clamp(x0, 0, *width); x < clamp(x0 + w, 0, *width); x++) {
				int32_t sx = (x - x0) * shown_width(part) / w, sy = (y - y0) * shown_height(part) / h;
				to_rgb(target + x * 3, pixel_at(part, sx, sy), format);
			}
		}
	}
	return rows;
}

static void put32(FILE *file, uint32_t value) {
	uint8_t bytes[] = { value >> 24, value >> 16, value >> 8, value };
	fwrite(bytes, 1, sizeof(bytes), file);
}

static void chunk(FILE *file, const char *type, const uint8_t *data, uint32_t length) {
	put32(file, length);
	fwrite(type, 1, 4, file);
	fwrite(data, 1, length, file);
	put32(file, crc32(crc32(0, (const Bytef *)type, 4), data, length));
}

static bool png(FILE *file, const uint8_t *rows, uint32_t width, uint32_t height) {
	uLong size = ((uLong)width * 3 + 1) * height;
	uLongf compressed = compressBound(size);
	uint8_t *data = malloc(compressed);
	if (!data || compress2(data, &compressed, rows, size, 1) != Z_OK) {
		free(data);
		return false;
	}
	uint8_t header[] = { width >> 24, width >> 16, width >> 8, width, height >> 24, height >> 16, height >> 8, height, 8, 2, 0, 0, 0 };
	fwrite("\x89PNG\r\n\x1a\n", 1, 8, file);
	chunk(file, "IHDR", header, sizeof(header));
	chunk(file, "IDAT", data, compressed);
	chunk(file, "IEND", (const uint8_t *)"", 0);
	free(data);
	return !ferror(file);
}

static bool make_directories(char *path) {
	for (char *slash = strchr(path + 1, '/'); slash; slash = strchr(slash + 1, '/')) {
		*slash = '\0';
		bool made = mkdir(path, 0700) == 0 || errno == EEXIST;
		*slash = '/';
		if (!made) {
			return false;
		}
	}
	return mkdir(path, 0700) == 0 || errno == EEXIST;
}

static char *directory(bool *temporary) {
	char *configured = config_value("screenshots"), *path = NULL;
	const char *home = getenv("HOME"), *runtime = getenv("XDG_RUNTIME_DIR");
	if (configured && configured[0] == '~' && configured[1] == '/' && home) {
		if (asprintf(&path, "%s%s", home, configured + 1) < 0) {
			path = NULL;
		}
	} else if (configured && configured[0] == '/') {
		path = strdup(configured);
	} else if (configured) {
		say(LOG_WARNING, "ignoring screenshots=%s, the directory must be absolute or start with ~/", configured);
	}
	*temporary = !path;
	if (!path && runtime && asprintf(&path, "%s/xdg-desktop-portal-blit", runtime) < 0) {
		path = NULL;
	}
	free(configured);
	if (path && !make_directories(path)) {
		say(LOG_ERROR, "cannot create the screenshot directory %s", path);
		free(path);
		path = NULL;
	}
	return path;
}

static void forget_old(const char *dir) {
	DIR *d = opendir(dir);
	if (!d) {
		return;
	}
	time_t limit = time(NULL) - keep_seconds;
	struct dirent *entry;
	while ((entry = readdir(d))) {
		const char *name = entry->d_name;
		size_t length = strlen(name);
		struct stat st;
		bool ours = !strncmp(name, "screenshot-", 11) && length > 15 && !strcmp(name + length - 4, ".png");
		if (ours && fstatat(dirfd(d), name, &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(st.st_mode) && st.st_mtime < limit
				&& unlinkat(dirfd(d), name, 0) == 0) {
			say(LOG_DEBUG, "removed the old screenshot %s/%s", dir, name);
		}
	}
	closedir(d);
}

static FILE *create(char **path) {
	bool temporary;
	char *dir = directory(&temporary);
	if (dir && temporary) {
		forget_old(dir);
	}
	if (!dir || asprintf(path, "%s/screenshot-XXXXXX.png", dir) < 0) {
		free(dir);
		return NULL;
	}
	free(dir);
	int fd = mkstemps(*path, 4);
	FILE *file = fd >= 0 ? fdopen(fd, "w") : NULL;
	if (!file) {
		if (fd >= 0) {
			close(fd);
			unlink(*path);
		}
		say(LOG_ERROR, "cannot create %s", *path);
		free(*path);
	}
	return file;
}

static char *save(const struct shot *shot) {
	char *path, *uri;
	FILE *file = create(&path);
	if (!file) {
		return NULL;
	}
	uint32_t width, height;
	uint8_t *rows = compose(shot, &width, &height);
	bool written = rows && png(file, rows, width, height);
	free(rows);
	written = fclose(file) == 0 && written;
	if (!written || asprintf(&uri, "file://%s", path) < 0) {
		unlink(path);
		uri = NULL;
	}
	free(path);
	return uri;
}

static void part_constraints(void *data) {
	struct part *part = data;
	const struct constraints *constraints = capture_constraints(part->capture);
	capture_cancel(part->capture);
	if (part->buffer) {
		buffer_free(part->buffer);
		part->buffer = NULL;
	}
	const struct format *format = format_shm(constraints, false);
	if (!format || !(part->buffer = buffer_shm(format->drm, constraints->width, constraints->height))) {
		finish(part->shot, FAILED, NULL);
		return;
	}
	part->done = false;
	capture_frame(part->capture, part->buffer);
}

static void reply_color(struct shot *shot) {
	uint32_t width, height;
	uint8_t *rows = compose(shot, &width, &height);
	if (!rows) {
		say(LOG_ERROR, "cannot read the picked color");
		finish(shot, FAILED, NULL);
		return;
	}
	double r = rows[1] / 255.0, g = rows[2] / 255.0, b = rows[3] / 255.0;
	free(rows);
	say(LOG_INFO, "picked the color %.3f %.3f %.3f", r, g, b);
	sd_bus_reply_method_return(shot->call, "ua{sv}", SUCCESS, 1, "color", "(ddd)", r, g, b);
	shot_free(shot);
}

static void part_ready(void *data, const struct frame *frame) {
	struct part *part = data;
	struct shot *shot = part->shot;
	part->transform = frame->transform;
	part->done = true;
	for (size_t i = 0; i < shot->count; i++) {
		if (!shot->parts[i].done) {
			return;
		}
	}
	if (shot->color) {
		reply_color(shot);
		return;
	}
	char *uri = save(shot);
	say(uri ? LOG_INFO : LOG_ERROR, "%s%s", uri ? "saved the screenshot " : "cannot save the screenshot", uri ? uri : "");
	finish(shot, uri ? SUCCESS : FAILED, uri);
	free(uri);
}

static void part_failed(void *data, bool constraints) {
	struct part *part = data;
	if (!constraints) {
		finish(part->shot, FAILED, NULL);
	}
}

static void part_stopped(void *data) {
	struct part *part = data;
	finish(part->shot, FAILED, NULL);
}

static const struct capture_events part_events = {
	.constraints = part_constraints,
	.ready = part_ready,
	.failed = part_failed,
	.stopped = part_stopped,
};

static int expired(sd_event_source *source, uint64_t usec, void *data) {
	say(LOG_WARNING, "the compositor delivered no screenshot within %llu seconds", (unsigned long long)(timeout_usec / 1000000));
	finish(data, FAILED, NULL);
	return 0;
}

static void shoot(struct shot *shot, const struct target *targets, const struct rect *logical, size_t count) {
	if (count == 0 || !(shot->parts = calloc(count, sizeof(*shot->parts)))
			|| sd_event_add_time_relative(portal.event, &shot->timeout, CLOCK_MONOTONIC, timeout_usec, 0, expired, shot) < 0) {
		finish(shot, FAILED, NULL);
		return;
	}
	shot->count = count;
	for (size_t i = 0; i < count; i++) {
		shot->parts[i] = (struct part){ .shot = shot, .logical = logical[i] };
		if (!(shot->parts[i].capture = capture_new(&targets[i], false, &part_events, &shot->parts[i]))) {
			finish(shot, FAILED, NULL);
			return;
		}
	}
}

static void shoot_outputs(struct shot *shot, struct rect bounds) {
	size_t count = wl_list_length(&portal.outputs), n = 0;
	struct target targets[count + 1];
	struct rect logical[count + 1];
	struct output *output;
	wl_list_for_each(output, &portal.outputs, link) {
		if (output->id && (rect_empty(bounds) || rect_overlaps(bounds, output->logical))) {
			targets[n] = (struct target){ .kind = OUTPUT, .id = output->id };
			logical[n++] = output->logical;
		}
	}
	shot->bounds = bounds;
	shoot(shot, targets, logical, n);
}

static void picked(void *data, struct target *target) {
	struct shot *shot = data;
	shot->pick = NULL;
	request_unexport(&shot->request);
	if (!target) {
		finish(shot, CANCELLED, NULL);
	} else if (!target_exists(target)) {
		say(LOG_WARNING, "the picked source does not exist");
		finish(shot, FAILED, NULL);
	} else if (target->kind == WORKSPACE && !workspace_shown(target->id)) {
		say(LOG_WARNING, "workspace %s is hidden, and hidden workspaces have no image to capture", target->id);
		finish(shot, FAILED, NULL);
	} else if (target->kind == REGION || target->kind == POINT) {
		shoot_outputs(shot, target->region);
	} else {
		shoot(shot, target, &(struct rect){ 0 }, 1);
	}
}

static void picked_point(void *data, struct target *target) {
	struct shot *shot = data;
	shot->pick = NULL;
	request_unexport(&shot->request);
	if (!target) {
		finish(shot, CANCELLED, NULL);
	} else if (target->kind != POINT && target->kind != REGION) {
		say(LOG_WARNING, "the chooser answered %s, but picking a color needs a point", target->id);
		finish(shot, FAILED, NULL);
	} else if (!target_exists(target)) {
		say(LOG_WARNING, "the picked point is on no output");
		finish(shot, FAILED, NULL);
	} else {
		shoot_outputs(shot, (struct rect){ target->region.x, target->region.y, 1, 1 });
	}
}

static void abandon(void *data) {
	finish(data, CANCELLED, NULL);
}

static int interactive_option(sd_bus_message *message, const char *key, void *data) {
	int *interactive = data;
	return strcmp(key, "interactive") ? 0 : sd_bus_message_read(message, "v", "b", interactive);
}

static int screenshot(sd_bus_message *message, void *data, sd_bus_error *error) {
	const char *handle, *app, *parent;
	int interactive = false;
	int r = sd_bus_message_read(message, "oss", &handle, &app, &parent);
	if (r < 0 || (r = read_options(message, interactive_option, &interactive)) < 0) {
		return r;
	}
	struct shot *shot = calloc(1, sizeof(*shot));
	if (!shot) {
		return -ENOMEM;
	}
	shot->call = sd_bus_message_ref(message);
	if (!interactive) {
		shoot_outputs(shot, (struct rect){ 0 });
	} else if (!(shot->pick = pick_start(KIND_OUTPUT | KIND_TOPLEVEL | KIND_WORKSPACE | KIND_REGION, false, picked, shot))) {
		finish(shot, FAILED, NULL);
	} else {
		request_export(&shot->request, handle, abandon, shot);
	}
	return 1;
}

static int pick_color(sd_bus_message *message, void *data, sd_bus_error *error) {
	const char *handle, *app, *parent;
	int r = sd_bus_message_read(message, "oss", &handle, &app, &parent);
	if (r < 0 || (r = sd_bus_message_skip(message, "a{sv}")) < 0) {
		return r;
	}
	struct shot *shot = calloc(1, sizeof(*shot));
	if (!shot) {
		return -ENOMEM;
	}
	shot->call = sd_bus_message_ref(message);
	shot->color = true;
	if (!(shot->pick = pick_start(KIND_POINT, false, picked_point, shot))) {
		finish(shot, FAILED, NULL);
	} else {
		request_export(&shot->request, handle, abandon, shot);
	}
	return 1;
}

static const sd_bus_vtable screenshot_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Screenshot", "ossa{sv}", "ua{sv}", screenshot, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("PickColor", "ossa{sv}", "ua{sv}", pick_color, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_PROPERTY("version", "u", NULL, offsetof(struct properties, version), SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_VTABLE_END,
};

int screenshot_init(void) {
	return sd_bus_add_object_vtable(portal.bus, NULL, "/org/freedesktop/portal/desktop",
		"org.freedesktop.impl.portal.Screenshot", screenshot_vtable, &properties);
}
