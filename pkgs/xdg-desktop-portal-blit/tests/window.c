#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>

#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "xdg-shell-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm_base;
static struct zwlr_virtual_pointer_manager_v1 *pointers;
static struct wl_surface *surface;
static struct wl_callback *callback;
static int32_t width = 320, height = 240;
static uint32_t color;
static volatile sig_atomic_t animate = 1, closed;
static bool configured;

static void toggle(int signal) {
	animate = !animate;
}

static void draw(void);

static void frame_done(void *data, struct wl_callback *cb, uint32_t time) {
	wl_callback_destroy(cb);
	callback = NULL;
	if (animate) {
		draw();
	}
}

static const struct wl_callback_listener frame_listener = { .done = frame_done };

static void draw(void) {
	size_t size = (size_t)width * height * 4;
	int fd = memfd_create("window", MFD_CLOEXEC);
	uint32_t *pixels = fd >= 0 && ftruncate(fd, size) == 0 ? mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) : MAP_FAILED;
	if (pixels == MAP_FAILED) {
		exit(1);
	}
	for (size_t i = 0; i < size / 4; i++) {
		pixels[i] = color;
	}
	munmap(pixels, size);
	struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
	struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width, height, width * 4, WL_SHM_FORMAT_XRGB8888);
	wl_shm_pool_destroy(pool);
	close(fd);
	wl_surface_attach(surface, buffer, 0, 0);
	wl_surface_damage_buffer(surface, 0, 0, width, height);
	callback = wl_surface_frame(surface);
	wl_callback_add_listener(callback, &frame_listener, NULL);
	wl_surface_commit(surface);
	wl_buffer_destroy(buffer);
}

static void configure(void *data, struct xdg_surface *xdg, uint32_t serial) {
	xdg_surface_ack_configure(xdg, serial);
	configured = true;
	if (!callback) {
		draw();
	}
}

static const struct xdg_surface_listener surface_listener = { .configure = configure };

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t w, int32_t h, struct wl_array *states) {
	if (w > 0 && h > 0 && (w != width || h != height)) {
		width = w;
		height = h;
		if (callback) {
			wl_callback_destroy(callback);
			callback = NULL;
		}
	}
}

static void toplevel_close(void *data, struct xdg_toplevel *toplevel) {
	closed = 1;
}

static const struct xdg_toplevel_listener toplevel_listener = {
	.configure = toplevel_configure,
	.close = toplevel_close,
};

static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
	xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = { .ping = ping };

static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version) {
	if (!strcmp(interface, wl_compositor_interface.name)) {
		compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
	} else if (!strcmp(interface, wl_shm_interface.name)) {
		shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
	} else if (!strcmp(interface, wl_seat_interface.name) && !seat) {
		seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
	} else if (!strcmp(interface, xdg_wm_base_interface.name)) {
		wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
		xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
	} else if (!strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name)) {
		pointers = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface, 1);
	}
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {}

static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = global_remove };

int main(int argc, char **argv) {
	if (argc < 3) {
		fprintf(stderr, "usage: %s APP_ID COLOR [pointer]\n", argv[0]);
		return 2;
	}
	color = strtoul(argv[2], NULL, 16);
	signal(SIGUSR1, toggle);
	struct wl_display *display = wl_display_connect(NULL);
	if (!display) {
		return 1;
	}
	struct wl_registry *registry = wl_display_get_registry(display);
	wl_registry_add_listener(registry, &registry_listener, NULL);
	wl_display_roundtrip(display);
	if (!compositor || !shm || !wm_base) {
		return 1;
	}
	struct zwlr_virtual_pointer_v1 *pointer = argc > 3 && pointers ? zwlr_virtual_pointer_manager_v1_create_virtual_pointer(pointers, seat) : NULL;
	surface = wl_compositor_create_surface(compositor);
	struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(wm_base, surface);
	xdg_surface_add_listener(xdg, &surface_listener, NULL);
	struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg);
	xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
	xdg_toplevel_set_app_id(toplevel, argv[1]);
	xdg_toplevel_set_title(toplevel, argv[1]);
	wl_surface_commit(surface);
	struct pollfd fd = { wl_display_get_fd(display), POLLIN, 0 };
	for (uint32_t step = 0; !closed; step++) {
		if (configured && animate && !callback) {
			draw();
		}
		if (pointer) {
			zwlr_virtual_pointer_v1_motion(pointer, step * 16, wl_fixed_from_int(step % 2 ? 3 : -3), 0);
			zwlr_virtual_pointer_v1_frame(pointer);
		}
		wl_display_flush(display);
		if (poll(&fd, 1, 16) > 0 && wl_display_dispatch(display) < 0) {
			return 1;
		}
		wl_display_dispatch_pending(display);
	}
	return 0;
}
