#include <errno.h>
#include <stdlib.h>
#include <string.h>

#include "portal.h"

enum { MONITOR = 1, WINDOW = 2 };
enum { SUCCESS = 0, CANCELLED = 1, FAILED = 2 };
enum { RESTORE_VERSION = 2 };

struct session {
	struct wl_list link;
	char *path;
	sd_bus_slot *slot;
	sd_bus_track *frontend;
	uint32_t types, cursor_mode, persist_mode;
	struct target target, restore;
	char *restore_app_id;
	struct pick *pick;
	struct request request;
	sd_bus_message *call;
	struct stream *stream;
};

static struct wl_list sessions = { &sessions, &sessions };

static struct properties {
	uint32_t version;
} properties = { 4 };

static uint32_t types_of(unsigned kinds) {
	return (kinds & (KIND_OUTPUT | KIND_WORKSPACE) ? MONITOR : 0) | (kinds & KIND_TOPLEVEL ? WINDOW : 0);
}

static unsigned kinds_of(uint32_t types) {
	return (types & MONITOR ? KIND_OUTPUT | KIND_WORKSPACE : 0) | (types & WINDOW ? KIND_TOPLEVEL : 0);
}

static int available_types(sd_bus *bus, const char *path, const char *interface, const char *property,
		sd_bus_message *reply, void *data, sd_bus_error *error) {
	return sd_bus_message_append(reply, "u", types_of(kinds_available()));
}

static uint32_t cursor_modes(void) {
	return CURSOR_HIDDEN | CURSOR_EMBEDDED | (portal.pointer ? CURSOR_METADATA : 0);
}

static int available_cursor_modes(sd_bus *bus, const char *path, const char *interface, const char *property,
		sd_bus_message *reply, void *data, sd_bus_error *error) {
	return sd_bus_message_append(reply, "u", cursor_modes());
}

static struct session *session_find(const char *path) {
	struct session *session;
	wl_list_for_each(session, &sessions, link) {
		if (!strcmp(session->path, path)) {
			return session;
		}
	}
	return NULL;
}

static void answer(struct session *session, uint32_t response) {
	if (session->call) {
		sd_bus_reply_method_return(session->call, "ua{sv}", response, 0);
		session->call = sd_bus_message_unref(session->call);
	}
}

static void session_free(struct session *session) {
	if (session->pick) {
		pick_cancel(session->pick);
	}
	request_unexport(&session->request);
	answer(session, FAILED);
	if (session->stream) {
		stream_free(session->stream);
	}
	sd_bus_slot_unref(session->slot);
	sd_bus_track_unref(session->frontend);
	wl_list_remove(&session->link);
	target_clear(&session->target);
	target_clear(&session->restore);
	free(session->restore_app_id);
	free(session->path);
	free(session);
}

static int close_session(sd_bus_message *message, void *data, sd_bus_error *error) {
	session_free(data);
	return sd_bus_reply_method_return(message, NULL);
}

static const sd_bus_vtable session_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Close", "", "", close_session, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_VTABLE_END,
};

static int frontend_gone(sd_bus_track *track, void *data) {
	struct session *session = data;
	say(LOG_INFO, "the portal frontend disconnected, closing its session %s", session->path);
	session_free(session);
	return 0;
}

static int create_session(sd_bus_message *message, void *data, sd_bus_error *error) {
	const char *handle, *path;
	int r = sd_bus_message_read(message, "oo", &handle, &path);
	if (r < 0) {
		return r;
	}
	struct session *session = calloc(1, sizeof(*session));
	if (!session || !(session->path = strdup(path))) {
		free(session);
		return -ENOMEM;
	}
	wl_list_insert(&sessions, &session->link);
	r = sd_bus_add_object_vtable(portal.bus, &session->slot, path, "org.freedesktop.impl.portal.Session", session_vtable, session);
	if (r >= 0) {
		r = sd_bus_track_new(portal.bus, &session->frontend, frontend_gone, session);
	}
	if (r >= 0) {
		r = sd_bus_track_add_sender(session->frontend, message);
	}
	if (r < 0) {
		session_free(session);
		return r;
	}
	return sd_bus_reply_method_return(message, "ua{sv}", SUCCESS, 0);
}

static int read_restore_fields(sd_bus_message *message, uint32_t version, struct session *session) {
	const char *key, *value;
	if (version == 1) {
		int r = sd_bus_message_read(message, "v", "s", &value);
		if (r >= 0) {
			target_parse(value, &session->restore);
		}
		return r;
	}
	int r = sd_bus_message_enter_container(message, 'v', "a{sv}");
	if (r >= 0) {
		r = sd_bus_message_enter_container(message, 'a', "{sv}");
	}
	while (r >= 0 && (r = sd_bus_message_enter_container(message, 'e', "sv")) > 0) {
		r = sd_bus_message_read(message, "s", &key);
		bool known = r >= 0 && (!strcmp(key, "target") || !strcmp(key, "app_id"));
		if (r >= 0) {
			r = known ? sd_bus_message_read(message, "v", "s", &value) : sd_bus_message_skip(message, "v");
		}
		if (r >= 0 && known && !strcmp(key, "target")) {
			target_parse(value, &session->restore);
		} else if (r >= 0 && known) {
			free(session->restore_app_id);
			session->restore_app_id = strdup(value);
		}
		if (r >= 0) {
			r = sd_bus_message_exit_container(message);
		}
	}
	if (r >= 0) {
		r = sd_bus_message_exit_container(message);
	}
	if (r >= 0) {
		r = sd_bus_message_exit_container(message);
	}
	return r < 0 ? r : 1;
}

static int read_restore(sd_bus_message *message, struct session *session) {
	const char *vendor;
	uint32_t version;
	if (sd_bus_message_enter_container(message, 'v', "(suv)") <= 0) {
		return 0;
	}
	int r = sd_bus_message_enter_container(message, 'r', "suv");
	if (r >= 0) {
		r = sd_bus_message_read(message, "su", &vendor, &version);
	}
	bool ours = r >= 0 && !strcmp(vendor, "blit") && version >= 1 && version <= RESTORE_VERSION;
	if (r >= 0) {
		r = ours ? read_restore_fields(message, version, session) : sd_bus_message_skip(message, "v");
	}
	if (r >= 0) {
		r = sd_bus_message_exit_container(message);
	}
	if (r >= 0) {
		r = sd_bus_message_exit_container(message);
	}
	return r < 0 ? r : 1;
}

static bool restorable(struct session *session) {
	struct target *restore = &session->restore;
	if (restore->id && restore->kind == TOPLEVEL && !target_exists(restore) && session->restore_app_id) {
		const char *id = toplevel_with_app_id(session->restore_app_id);
		if (id) {
			say(LOG_INFO, "restoring the only window of %s instead of the closed one", session->restore_app_id);
			free(restore->id);
			restore->id = strdup(id);
		}
	}
	return target_exists(restore);
}

static bool usable(struct target *target) {
	if (target->kind == REGION && !region_to_output(target)) {
		say(LOG_WARNING, "screen casts cannot crop to a region, only share whole outputs");
		return false;
	}
	if (!target_exists(target)) {
		say(LOG_WARNING, "the picked source does not exist");
		return false;
	}
	return true;
}

static int select_option(sd_bus_message *message, const char *key, void *data) {
	struct session *session = data;
	if (!strcmp(key, "types")) {
		return sd_bus_message_read(message, "v", "u", &session->types);
	}
	if (!strcmp(key, "cursor_mode")) {
		return sd_bus_message_read(message, "v", "u", &session->cursor_mode);
	}
	if (!strcmp(key, "persist_mode")) {
		return sd_bus_message_read(message, "v", "u", &session->persist_mode);
	}
	if (!strcmp(key, "restore_data")) {
		return read_restore(message, session);
	}
	return 0;
}

static void picked(void *data, struct target *target) {
	struct session *session = data;
	session->pick = NULL;
	request_unexport(&session->request);
	if (!target) {
		answer(session, CANCELLED);
	} else if (usable(target)) {
		target_move(&session->target, target);
		answer(session, SUCCESS);
	} else {
		answer(session, FAILED);
	}
}

static void abandon(void *data) {
	struct session *session = data;
	pick_cancel(session->pick);
	picked(session, NULL);
}

static int select_sources(sd_bus_message *message, void *data, sd_bus_error *error) {
	const char *handle, *path, *app;
	int r = sd_bus_message_read(message, "oos", &handle, &path, &app);
	if (r < 0) {
		return r;
	}
	struct session *session = session_find(path);
	if (!session || session->call || session->stream) {
		return sd_bus_error_set(error, SD_BUS_ERROR_INVALID_ARGS, "the session cannot select sources");
	}
	session->types = MONITOR;
	session->cursor_mode = 0;
	session->persist_mode = 0;
	target_clear(&session->restore);
	free(session->restore_app_id);
	session->restore_app_id = NULL;
	if ((r = read_options(message, select_option, session)) < 0) {
		return r;
	}
	if (restorable(session)) {
		say(LOG_INFO, "restoring the previous choice for %s", app);
		target_move(&session->target, &session->restore);
		return sd_bus_reply_method_return(message, "ua{sv}", SUCCESS, 0);
	}
	if (!(session->pick = pick_start(kinds_of(session->types), true, picked, session))) {
		return sd_bus_reply_method_return(message, "ua{sv}", FAILED, 0);
	}
	session->call = sd_bus_message_ref(message);
	request_export(&session->request, handle, abandon, session);
	return 1;
}

static uint32_t source_type(const struct target *target) {
	return target->kind == TOPLEVEL ? WINDOW : MONITOR;
}

static void started(void *data, uint32_t node) {
	struct session *session = data;
	sd_bus_message *reply = NULL;
	char *token = target_string(&session->target);
	int r = token ? sd_bus_message_new_method_return(session->call, &reply) : -ENOMEM;
	if (r >= 0) {
		r = sd_bus_message_append(reply, "u", SUCCESS);
	}
	if (r >= 0) {
		r = sd_bus_message_open_container(reply, 'a', "{sv}");
	}
	if (r >= 0) {
		r = sd_bus_message_append(reply, "{sv}", "streams", "a(ua{sv})", 1, node, 1, "source_type", "u", source_type(&session->target));
	}
	if (r >= 0) {
		r = sd_bus_message_append(reply, "{sv}", "persist_mode", "u", session->persist_mode);
	}
	if (r >= 0 && session->persist_mode) {
		const char *app_id = session->target.kind == TOPLEVEL ? toplevel_app_id(session->target.id) : NULL;
		r = app_id
			? sd_bus_message_append(reply, "{sv}", "restore_data", "(suv)", "blit", RESTORE_VERSION,
				"a{sv}", 2, "target", "s", token, "app_id", "s", app_id)
			: sd_bus_message_append(reply, "{sv}", "restore_data", "(suv)", "blit", RESTORE_VERSION,
				"a{sv}", 1, "target", "s", token);
	}
	if (r >= 0) {
		r = sd_bus_message_close_container(reply);
	}
	if (r >= 0 && sd_bus_send(NULL, reply, NULL) >= 0) {
		say(LOG_INFO, "sharing %s as node %u", token, node);
		session->call = sd_bus_message_unref(session->call);
	}
	sd_bus_message_unref(reply);
	free(token);
	answer(session, FAILED);
}

static void ended(void *data) {
	struct session *session = data;
	sd_bus_emit_signal(portal.bus, session->path, "org.freedesktop.impl.portal.Session", "Closed", NULL);
	session_free(session);
}

static const struct stream_events stream_events = {
	.started = started,
	.ended = ended,
};

static int start(sd_bus_message *message, void *data, sd_bus_error *error) {
	const char *handle, *path;
	int r = sd_bus_message_read(message, "oo", &handle, &path);
	if (r < 0) {
		return r;
	}
	struct session *session = session_find(path);
	if (!session || session->call || session->stream || !session->target.id) {
		return sd_bus_reply_method_return(message, "ua{sv}", FAILED, 0);
	}
	enum cursor_mode mode = session->cursor_mode & cursor_modes() & (CURSOR_EMBEDDED | CURSOR_METADATA);
	mode = mode == CURSOR_EMBEDDED || mode == CURSOR_METADATA ? mode : CURSOR_HIDDEN;
	if (!(session->stream = stream_new(&session->target, mode, &stream_events, session))) {
		say(LOG_WARNING, "the compositor cannot capture the picked source");
		return sd_bus_reply_method_return(message, "ua{sv}", FAILED, 0);
	}
	session->call = sd_bus_message_ref(message);
	return 1;
}

static const sd_bus_vtable screencast_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("CreateSession", "oosa{sv}", "ua{sv}", create_session, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("SelectSources", "oosa{sv}", "ua{sv}", select_sources, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_METHOD("Start", "oossa{sv}", "ua{sv}", start, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_PROPERTY("AvailableSourceTypes", "u", available_types, 0, SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_PROPERTY("AvailableCursorModes", "u", available_cursor_modes, 0, SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_PROPERTY("version", "u", NULL, offsetof(struct properties, version), SD_BUS_VTABLE_PROPERTY_CONST),
	SD_BUS_VTABLE_END,
};

int screencast_init(void) {
	return sd_bus_add_object_vtable(portal.bus, NULL, "/org/freedesktop/portal/desktop",
		"org.freedesktop.impl.portal.ScreenCast", screencast_vtable, &properties);
}
