#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/types.h>
#include <systemd/sd-bus.h>
#include <systemd/sd-event.h>
#include <wayland-client.h>

struct ext_image_copy_capture_session_v1;

enum kind { OUTPUT, TOPLEVEL, WORKSPACE, REGION, POINT };

enum {
	KIND_OUTPUT = 1 << OUTPUT,
	KIND_TOPLEVEL = 1 << TOPLEVEL,
	KIND_WORKSPACE = 1 << WORKSPACE,
	KIND_REGION = 1 << REGION,
	KIND_POINT = 1 << POINT,
};

enum cursor_mode { CURSOR_HIDDEN = 1, CURSOR_EMBEDDED = 2, CURSOR_METADATA = 4 };

enum level { LOG_ERROR, LOG_WARNING, LOG_INFO, LOG_DEBUG };

enum { DAMAGE_RECTS = 4 };

struct rect {
	int32_t x, y, w, h;
};

struct damage {
	int count;
	struct rect rects[DAMAGE_RECTS];
};

struct target {
	enum kind kind;
	char *id;
	struct rect region;
};

struct output {
	struct wl_list link;
	uint32_t global;
	struct wl_output *wl;
	struct zxdg_output_v1 *xdg;
	char *id, *description;
	struct rect logical;
};

struct handle {
	struct wl_list link;
	void *proxy;
	char *id, *name, *detail;
	bool shown, pending_shown;
};

struct format {
	uint32_t drm, spa;
	uint8_t depth, red, green, blue;
	bool alpha;
};

struct modifier {
	uint32_t format;
	uint64_t modifier;
};

struct constraints {
	uint32_t width, height;
	struct wl_array shm;
	struct wl_array dmabuf;
	dev_t device;
};

struct buffer {
	struct wl_list link;
	struct wl_buffer *wl;
	uint32_t format, width, height;
	int planes;
	int fds[4];
	uint32_t strides[4], offsets[4], sizes[4];
	void *map;
	size_t size;
	struct damage damage;
};

struct frame {
	struct damage damage;
	uint64_t time;
	uint32_t transform;
};

struct cursor {
	struct ext_image_copy_capture_cursor_session_v1 *session;
	struct capture *capture;
	struct buffer *buffer;
	bool inside;
	int32_t x, y, hotspot_x, hotspot_y;
	uint8_t *image;
	uint32_t width, height, limit;
	const struct format *format;
	void (*changed)(void *data);
	void *data;
};

struct capture_events {
	void (*constraints)(void *data);
	void (*ready)(void *data, const struct frame *frame);
	void (*failed)(void *data, bool constraints);
	void (*stopped)(void *data);
};

struct stream_events {
	void (*started)(void *data, uint32_t node);
	void (*ended)(void *data);
};

struct request {
	sd_bus_slot *slot;
	void (*close)(void *data);
	void *data;
};

extern struct portal {
	sd_event *event;
	sd_bus *bus;
	struct wl_display *display;
	struct wl_shm *shm;
	struct zwp_linux_dmabuf_v1 *dmabuf;
	struct zxdg_output_manager_v1 *xdg_outputs;
	struct ext_image_copy_capture_manager_v1 *copy;
	struct ext_output_image_capture_source_manager_v1 *output_sources;
	struct ext_foreign_toplevel_image_capture_source_manager_v1 *toplevel_sources;
	struct blit_workspace_image_capture_source_manager_v1 *workspace_sources;
	struct ext_foreign_toplevel_list_v1 *toplevel_list;
	struct ext_workspace_manager_v1 *workspace_manager;
	struct wl_seat *seat;
	struct wl_pointer *pointer;
	struct wl_list outputs, toplevels, workspaces;
	struct gbm_device *gbm;
	dev_t gbm_device;
	struct pw_loop *loop;
	struct pw_core *core;
} portal;

extern const struct format formats[];
extern const size_t format_count;

const struct format *format_drm(uint32_t drm);
const struct format *format_spa(uint32_t spa);
const struct format *format_shm(const struct constraints *constraints, bool alpha);
uint32_t drm_from_shm(uint32_t shm);
struct rect rect_union(struct rect a, struct rect b);
bool rect_empty(struct rect rect);
bool rect_overlaps(struct rect a, struct rect b);
void damage_add(struct damage *damage, struct rect rect);
void damage_merge(struct damage *damage, const struct damage *other);
bool gbm_open(dev_t device);
bool modifier_usable(uint32_t format, uint64_t modifier);
bool modifier_pick(uint32_t format, uint32_t width, uint32_t height, const uint64_t *modifiers, size_t count, uint64_t *picked);
uint32_t modifier_planes(uint32_t format, uint64_t modifier);
struct buffer *buffer_shm(uint32_t format, uint32_t width, uint32_t height);
struct buffer *buffer_dmabuf(uint32_t format, uint32_t width, uint32_t height, uint64_t modifier);
void buffer_free(struct buffer *buffer);

int wayland_init(void);
unsigned kinds_available(void);
const char *toplevel_app_id(const char *id);
const char *toplevel_with_app_id(const char *app_id);
bool region_to_output(struct target *target);
void candidates_write(FILE *file, unsigned kinds, bool hidden);
bool workspace_shown(const char *id);
struct ext_image_capture_source_v1 *source_create(const struct target *target);
bool target_exists(const struct target *target);

struct capture *capture_new(const struct target *target, bool cursors, const struct capture_events *events, void *data);
struct capture *capture_wrap(struct ext_image_copy_capture_session_v1 *session, const struct capture_events *events, void *data);
const struct constraints *capture_constraints(const struct capture *capture);
void capture_frame(struct capture *capture, struct buffer *buffer);
void capture_cancel(struct capture *capture);
void capture_free(struct capture *capture);

struct cursor *cursor_new(const struct target *target, uint32_t limit, void (*changed)(void *data), void *data);
void cursor_free(struct cursor *cursor);

struct stream *stream_new(const struct target *target, enum cursor_mode cursor_mode, const struct stream_events *events, void *data);
void stream_free(struct stream *stream);

bool target_parse(const char *text, struct target *target);
char *target_string(const struct target *target);
void target_move(struct target *to, struct target *from);
void target_clear(struct target *target);
struct pick *pick_start(unsigned kinds, bool hidden, void (*done)(void *data, struct target *picked), void *data);
void pick_cancel(struct pick *pick);

void say(enum level level, const char *format, ...) __attribute__((format(printf, 2, 3)));
void log_init(void);
char *config_value(const char *key);
long config_number(const char *key, long fallback, long min, long max);

int read_options(sd_bus_message *message, int (*option)(sd_bus_message *message, const char *key, void *data), void *data);
int request_export(struct request *request, const char *path, void (*close)(void *data), void *data);
void request_unexport(struct request *request);

int screencast_init(void);
int screenshot_init(void);
