#include <ctype.h>
#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "portal.h"

static enum level threshold = LOG_INFO;

static const char *const levels[] = {
	[LOG_ERROR] = "error",
	[LOG_WARNING] = "warning",
	[LOG_INFO] = "info",
	[LOG_DEBUG] = "debug",
};

static char *trim(char *text) {
	while (isspace((unsigned char)*text)) {
		text++;
	}
	char *end = text + strlen(text);
	while (end > text && isspace((unsigned char)end[-1])) {
		*--end = '\0';
	}
	return text;
}

static char *section_value(FILE *file, const char *section, const char *key) {
	char *line = NULL, *value = NULL;
	size_t size = 0, length = strlen(section);
	bool inside = false;
	rewind(file);
	while (!value && getline(&line, &size, file) >= 0) {
		char *text = trim(line), *equals = strchr(text, '=');
		if (*text == '[') {
			inside = !strncasecmp(text + 1, section, length) && text[length + 1] == ']';
		} else if (inside && *text != '#' && equals) {
			*equals = '\0';
			value = strcmp(trim(text), key) ? NULL : strdup(trim(equals + 1));
		}
	}
	free(line);
	return value;
}

static char *config_dirs(void) {
	const char *config = getenv("XDG_CONFIG_HOME"), *home = getenv("HOME"), *dirs = getenv("XDG_CONFIG_DIRS");
	dirs = dirs && *dirs ? dirs : "/etc/xdg";
	char *list;
	int r = config && *config ? asprintf(&list, "%s:%s", config, dirs) : asprintf(&list, "%s/.config:%s", home ? home : "", dirs);
	return r < 0 ? NULL : list;
}

static char *file_value(FILE *file, const char *key) {
	const char *current = getenv("XDG_CURRENT_DESKTOP");
	char *desktops, *value = NULL, *rest;
	if (asprintf(&desktops, "%s:default", current ? current : "") < 0) {
		return NULL;
	}
	for (char *desktop = strtok_r(desktops, ":", &rest); desktop && !value; desktop = strtok_r(NULL, ":", &rest)) {
		value = section_value(file, desktop, key);
	}
	free(desktops);
	return value;
}

char *config_value(const char *key) {
	char *dirs = config_dirs(), *value = NULL, *rest;
	for (char *dir = dirs ? strtok_r(dirs, ":", &rest) : NULL; dir && !value; dir = strtok_r(NULL, ":", &rest)) {
		char *path;
		if (asprintf(&path, "%s/xdg-desktop-portal-blit/config", dir) < 0) {
			continue;
		}
		FILE *file = fopen(path, "re");
		free(path);
		if (file) {
			value = file_value(file, key);
			fclose(file);
		}
	}
	free(dirs);
	return value;
}

long config_number(const char *key, long fallback, long min, long max) {
	char *text = config_value(key), *end;
	errno = 0;
	long value = text ? strtol(text, &end, 10) : fallback;
	if (text && (errno || end == text || *end || value < min || value > max)) {
		say(LOG_WARNING, "ignoring %s=%s, expected a number from %ld to %ld", key, text, min, max);
		value = fallback;
	}
	free(text);
	return value;
}

void log_init(void) {
	char *level = config_value("log");
	for (enum level l = LOG_ERROR; level && l <= LOG_DEBUG; l++) {
		threshold = strcasecmp(level, levels[l]) ? threshold : l;
	}
	free(level);
}

void say(enum level level, const char *format, ...) {
	if (level > threshold) {
		return;
	}
	va_list args;
	va_start(args, format);
	fprintf(stderr, "%s: ", levels[level]);
	vfprintf(stderr, format, args);
	fputc('\n', stderr);
	va_end(args);
}
