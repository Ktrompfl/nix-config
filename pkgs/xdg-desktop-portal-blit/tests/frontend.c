#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <systemd/sd-bus.h>

static const char destination[] = "org.freedesktop.impl.portal.desktop.blit";
static const char object[] = "/org/freedesktop/portal/desktop";
static const char screencast[] = "org.freedesktop.impl.portal.ScreenCast";

static sd_bus *bus;
static unsigned requests;

static int message(sd_bus_message **m, const char *method, const char *session) {
	char handle[32], path[32];
	snprintf(handle, sizeof(handle), "/r/%u", ++requests);
	snprintf(path, sizeof(path), "/s/%s", session);
	int r = sd_bus_message_new_method_call(bus, m, destination, object, screencast, method);
	return r < 0 ? r : sd_bus_message_append(*m, "oo", handle, path);
}

static int call(sd_bus_message *m, sd_bus_message **reply, uint32_t *response) {
	sd_bus_error error = SD_BUS_ERROR_NULL;
	int r = sd_bus_call(bus, m, 60 * 1000000, &error, reply);
	sd_bus_error_free(&error);
	return r < 0 ? r : sd_bus_message_read(*reply, "u", response);
}

static int create(const char *session) {
	sd_bus_message *m = NULL, *reply = NULL;
	uint32_t response;
	int r = message(&m, "CreateSession", session);
	if (r >= 0) {
		r = sd_bus_message_append(m, "sa{sv}", "app", 0);
	}
	if (r >= 0) {
		r = call(m, &reply, &response);
	}
	if (r >= 0) {
		printf("created %u\n", response);
	}
	sd_bus_message_unref(m);
	sd_bus_message_unref(reply);
	return r;
}

static int restore(sd_bus_message *m, char **args) {
	const char *vendor = args[0], *target = args[2], *app_id = args[3];
	uint32_t version = strtoul(args[1], NULL, 10);
	int r = sd_bus_message_open_container(m, 'e', "sv");
	if (r >= 0) {
		r = sd_bus_message_append(m, "s", "restore_data");
	}
	if (r >= 0) {
		r = sd_bus_message_open_container(m, 'v', "(suv)");
	}
	if (r >= 0) {
		r = sd_bus_message_open_container(m, 'r', "suv");
	}
	if (r >= 0) {
		r = sd_bus_message_append(m, "su", vendor, version);
	}
	if (r >= 0 && version == 1) {
		r = sd_bus_message_append(m, "v", "s", target);
	} else if (r >= 0) {
		r = app_id ? sd_bus_message_append(m, "v", "a{sv}", 2, "target", "s", target, "app_id", "s", app_id)
			: sd_bus_message_append(m, "v", "a{sv}", 1, "target", "s", target);
	}
	for (int i = 0; r >= 0 && i < 3; i++) {
		r = sd_bus_message_close_container(m);
	}
	return r;
}

static int select_sources(char **args) {
	sd_bus_message *m = NULL, *reply = NULL;
	uint32_t response;
	int r = message(&m, "SelectSources", args[0]);
	if (r >= 0) {
		r = sd_bus_message_append(m, "s", "app");
	}
	if (r >= 0) {
		r = sd_bus_message_open_container(m, 'a', "{sv}");
	}
	if (r >= 0) {
		r = sd_bus_message_append(m, "{sv}{sv}{sv}", "types", "u", (uint32_t)strtoul(args[1], NULL, 10),
			"cursor_mode", "u", (uint32_t)strtoul(args[2], NULL, 10), "persist_mode", "u", 2);
	}
	if (r >= 0 && args[3]) {
		r = restore(m, args + 3);
	}
	if (r >= 0) {
		r = sd_bus_message_close_container(m);
	}
	if (r >= 0) {
		r = call(m, &reply, &response);
	}
	if (r >= 0) {
		printf("selected %u\n", response);
	}
	sd_bus_message_unref(m);
	sd_bus_message_unref(reply);
	return r;
}

static int read_string(sd_bus_message *reply, const char **value) {
	return sd_bus_message_read(reply, "v", "s", value);
}

static int read_restore(sd_bus_message *reply, const char **target, const char **app_id) {
	const char *vendor, *key;
	uint32_t version;
	int r = sd_bus_message_enter_container(reply, 'v', "(suv)");
	if (r >= 0) {
		r = sd_bus_message_enter_container(reply, 'r', "suv");
	}
	if (r >= 0) {
		r = sd_bus_message_read(reply, "su", &vendor, &version);
	}
	if (r >= 0) {
		r = sd_bus_message_enter_container(reply, 'v', "a{sv}");
	}
	if (r >= 0) {
		r = sd_bus_message_enter_container(reply, 'a', "{sv}");
	}
	while (r >= 0 && (r = sd_bus_message_enter_container(reply, 'e', "sv")) > 0) {
		r = sd_bus_message_read(reply, "s", &key);
		if (r >= 0) {
			r = !strcmp(key, "target") ? read_string(reply, target)
				: !strcmp(key, "app_id") ? read_string(reply, app_id)
				: sd_bus_message_skip(reply, "v");
		}
		if (r >= 0) {
			r = sd_bus_message_exit_container(reply);
		}
	}
	for (int i = 0; r >= 0 && i < 4; i++) {
		r = sd_bus_message_exit_container(reply);
	}
	return r;
}

static int start(const char *session) {
	sd_bus_message *m = NULL, *reply = NULL;
	uint32_t response, node = 0;
	const char *key, *target = "", *app_id = "";
	int r = message(&m, "Start", session);
	if (r >= 0) {
		r = sd_bus_message_append(m, "ssa{sv}", "app", "", 0);
	}
	if (r >= 0) {
		r = call(m, &reply, &response);
	}
	if (r >= 0) {
		r = sd_bus_message_enter_container(reply, 'a', "{sv}");
	}
	while (r >= 0 && (r = sd_bus_message_enter_container(reply, 'e', "sv")) > 0) {
		r = sd_bus_message_read(reply, "s", &key);
		if (r >= 0 && !strcmp(key, "streams")) {
			r = sd_bus_message_enter_container(reply, 'v', "a(ua{sv})");
			if (r >= 0) {
				r = sd_bus_message_enter_container(reply, 'a', "(ua{sv})");
			}
			if (r >= 0) {
				r = sd_bus_message_enter_container(reply, 'r', "ua{sv}");
			}
			if (r >= 0) {
				r = sd_bus_message_read(reply, "u", &node);
			}
			if (r >= 0) {
				r = sd_bus_message_skip(reply, "a{sv}");
			}
			for (int i = 0; r >= 0 && i < 3; i++) {
				r = sd_bus_message_exit_container(reply);
			}
		} else if (r >= 0 && !strcmp(key, "restore_data")) {
			r = read_restore(reply, &target, &app_id);
		} else if (r >= 0) {
			r = sd_bus_message_skip(reply, "v");
		}
		if (r >= 0) {
			r = sd_bus_message_exit_container(reply);
		}
	}
	if (r >= 0) {
		printf("started %u %u target=%s app_id=%s\n", response, node, target, app_id);
	}
	sd_bus_message_unref(m);
	sd_bus_message_unref(reply);
	return r;
}

int main(void) {
	if (sd_bus_open_user(&bus) < 0) {
		fprintf(stderr, "cannot connect to the session bus\n");
		return 1;
	}
	char *line = NULL;
	size_t size = 0;
	while (getline(&line, &size, stdin) > 0) {
		char *args[12] = { 0 }, *rest;
		int n = 0;
		for (char *word = strtok_r(line, " \n", &rest); word && n < 11; word = strtok_r(NULL, " \n", &rest)) {
			args[n++] = word;
		}
		int r = n < 2 ? -EINVAL
			: !strcmp(args[0], "create") ? create(args[1])
			: !strcmp(args[0], "select") && n >= 4 ? select_sources(args + 1)
			: !strcmp(args[0], "start") ? start(args[1])
			: -EINVAL;
		if (r < 0) {
			printf("error %s\n", strerror(-r));
		}
		fflush(stdout);
	}
	free(line);
	sd_bus_flush_close_unref(bus);
	return 0;
}
