#include <errno.h>
#include <pipewire/pipewire.h>
#include <spa/utils/result.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/epoll.h>

#include "portal.h"

static sd_event_source *wayland;

static int quit(const char *reason) {
	say(LOG_ERROR, "%s, exiting", reason);
	return sd_event_exit(portal.event, EXIT_FAILURE);
}

static int wayland_flush(void) {
	if (wl_display_flush(portal.display) >= 0) {
		return sd_event_source_set_io_events(wayland, EPOLLIN);
	}
	return errno == EAGAIN ? sd_event_source_set_io_events(wayland, EPOLLIN | EPOLLOUT) : quit("cannot write to the wayland compositor");
}

static int wayland_event(sd_event_source *source, int fd, uint32_t events, void *data) {
	if (events & (EPOLLERR | EPOLLHUP)) {
		return quit("lost the connection to the wayland compositor");
	}
	if (events & EPOLLOUT) {
		wayland_flush();
	}
	if (events & EPOLLIN && wl_display_dispatch(portal.display) < 0) {
		return quit("lost the connection to the wayland compositor");
	}
	return 0;
}

static int wayland_prepare(sd_event_source *source, void *data) {
	if (wl_display_dispatch_pending(portal.display) < 0) {
		return quit("cannot handle wayland events");
	}
	wayland_flush();
	return 0;
}

static int pipewire_event(sd_event_source *source, int fd, uint32_t events, void *data) {
	return pw_loop_iterate(portal.loop, 0) < 0 ? quit("cannot handle pipewire events") : 0;
}

static void core_error(void *data, uint32_t id, int seq, int res, const char *message) {
	if (id == PW_ID_CORE) {
		char reason[512];
		snprintf(reason, sizeof(reason), "pipewire failed: %s (%s)", message ? message : "no message", spa_strerror(res));
		quit(reason);
	}
}

static const struct pw_core_events core_events = {
	PW_VERSION_CORE_EVENTS,
	.error = core_error,
};

static int pipewire_init(void) {
	static struct spa_hook listener;
	pw_init(NULL, NULL);
	struct pw_context *context = (portal.loop = pw_loop_new(NULL)) ? pw_context_new(portal.loop, NULL, 0) : NULL;
	if (!context || !(portal.core = pw_context_connect(context, NULL, 0))) {
		return -1;
	}
	pw_core_add_listener(portal.core, &listener, &core_events, NULL);
	pw_loop_enter(portal.loop);
	return sd_event_add_io(portal.event, NULL, pw_loop_get_fd(portal.loop), EPOLLIN, pipewire_event, NULL);
}

static int events_init(void) {
	int r = sd_event_add_io(portal.event, &wayland, wl_display_get_fd(portal.display), EPOLLIN, wayland_event, NULL);
	if (r >= 0) {
		r = sd_event_source_set_prepare(wayland, wayland_prepare);
	}
	if (r >= 0) {
		r = sd_event_add_signal(portal.event, NULL, SIGTERM | SD_EVENT_SIGNAL_PROCMASK, NULL, NULL);
	}
	if (r >= 0) {
		r = sd_event_add_signal(portal.event, NULL, SIGINT | SD_EVENT_SIGNAL_PROCMASK, NULL, NULL);
	}
	return r;
}

static int bus_init(void) {
	int r = sd_bus_open_user(&portal.bus);
	if (r >= 0) {
		r = sd_bus_attach_event(portal.bus, portal.event, SD_EVENT_PRIORITY_NORMAL);
	}
	if (r >= 0) {
		r = screencast_init();
	}
	if (r >= 0) {
		r = screenshot_init();
	}
	if (r >= 0) {
		r = sd_bus_request_name(portal.bus, "org.freedesktop.impl.portal.desktop.blit", 0);
	}
	return r;
}

static const char *yes(unsigned kinds, unsigned kind) {
	return kinds & kind ? "yes" : "no";
}

int main(void) {
	log_init();
	if (sd_event_default(&portal.event) < 0) {
		return EXIT_FAILURE;
	}
	if (wayland_init() < 0) {
		say(LOG_ERROR, "cannot use the wayland compositor");
		return EXIT_FAILURE;
	}
	unsigned kinds = kinds_available();
	say(LOG_INFO, "the compositor allows capturing outputs: %s, windows: %s, workspaces: %s, regions: %s, separate cursors: %s",
		yes(kinds, KIND_OUTPUT), yes(kinds, KIND_TOPLEVEL), yes(kinds, KIND_WORKSPACE), yes(kinds, KIND_REGION),
		portal.copy && portal.pointer ? "yes" : "no");
	if (pipewire_init() < 0) {
		say(LOG_ERROR, "cannot connect to pipewire");
		return EXIT_FAILURE;
	}
	if (events_init() < 0 || bus_init() < 0) {
		say(LOG_ERROR, "cannot set up the portal");
		return EXIT_FAILURE;
	}
	return sd_event_loop(portal.event);
}
