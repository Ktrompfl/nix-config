#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/pidfd.h>
#include <sys/wait.h>
#include <unistd.h>

#include "portal.h"

extern char **environ;

static const char types_variable[] = "BLIT_TYPES=";

static const char *const kinds[] = {
	[OUTPUT] = "output",
	[TOPLEVEL] = "toplevel",
	[WORKSPACE] = "workspace",
	[REGION] = "region",
	[POINT] = "point",
};

static const struct {
	const char *prefix;
	enum kind kind;
} aliases[] = {
	{ "Monitor: ", OUTPUT },
	{ "Window: ", TOPLEVEL },
};

struct pick {
	int output;
	sd_event_source *source;
	void (*done)(void *data, struct target *picked);
	void *data;
};

static bool parse_region(const char *text, struct rect *rect) {
	int end = 0;
	if (sscanf(text, "%d,%d,%d,%d%n", &rect->x, &rect->y, &rect->w, &rect->h, &end) != 4 || text[end]) {
		end = 0;
		if (sscanf(text, "%d,%d %dx%d%n", &rect->x, &rect->y, &rect->w, &rect->h, &end) != 4 || text[end]) {
			return false;
		}
	}
	return rect->w > 0 && rect->h > 0;
}

static bool parse_point(const char *text, struct rect *rect) {
	int end = 0;
	*rect = (struct rect){ .w = 1, .h = 1 };
	return sscanf(text, "%d,%d%n", &rect->x, &rect->y, &end) == 2 && !text[end];
}

static const char *payload(const char *text, enum kind *kind) {
	for (enum kind k = OUTPUT; k <= POINT; k++) {
		size_t length = strlen(kinds[k]);
		if (!strncmp(text, kinds[k], length) && text[length] == ':') {
			*kind = k;
			return text + length + 1;
		}
	}
	for (size_t i = 0; i < sizeof(aliases) / sizeof(aliases[0]); i++) {
		size_t length = strlen(aliases[i].prefix);
		if (!strncmp(text, aliases[i].prefix, length)) {
			*kind = aliases[i].kind;
			return text + length;
		}
	}
	*kind = REGION;
	return text;
}

bool target_parse(const char *text, struct target *target) {
	struct target parsed = { 0 };
	const char *rest = payload(text, &parsed.kind);
	if (!*rest || (parsed.kind == REGION && !parse_region(rest, &parsed.region))
			|| (parsed.kind == POINT && !parse_point(rest, &parsed.region)) || !(parsed.id = strdup(rest))) {
		return false;
	}
	target_move(target, &parsed);
	return true;
}

char *target_string(const struct target *target) {
	const struct rect *r = &target->region;
	char *text;
	int length = target->kind == REGION
		? asprintf(&text, "region:%d,%d,%d,%d", r->x, r->y, r->w, r->h)
		: target->kind == POINT ? asprintf(&text, "point:%d,%d", r->x, r->y)
		: asprintf(&text, "%s:%s", kinds[target->kind], target->id);
	return length < 0 ? NULL : text;
}

void target_move(struct target *to, struct target *from) {
	target_clear(to);
	*to = *from;
	from->id = NULL;
}

void target_clear(struct target *target) {
	free(target->id);
	target->id = NULL;
}

static FILE *candidates(unsigned kinds, bool hidden) {
	int fd = memfd_create("blit-candidates", MFD_CLOEXEC);
	FILE *file = fd >= 0 ? fdopen(fd, "w+") : NULL;
	if (!file) {
		if (fd >= 0) {
			close(fd);
		}
		return NULL;
	}
	candidates_write(file, kinds, hidden);
	if (fflush(file) != 0) {
		fclose(file);
		return NULL;
	}
	rewind(file);
	return file;
}

static char *types(unsigned kinds) {
	char *text;
	kinds &= kinds_available();
	return asprintf(&text, "%s%s%s%s%s%s", types_variable,
		kinds & KIND_OUTPUT ? "output " : "",
		kinds & KIND_TOPLEVEL ? "toplevel " : "",
		kinds & KIND_WORKSPACE ? "workspace " : "",
		kinds & KIND_REGION ? "region " : "",
		kinds & KIND_POINT ? "point " : "") < 0 ? NULL : text;
}

static char **environment(char *extra) {
	size_t count = 0, n = 0;
	while (environ[count]) {
		count++;
	}
	char **env = calloc(count + 2, sizeof(*env));
	for (size_t i = 0; env && i < count; i++) {
		if (strncmp(environ[i], types_variable, sizeof(types_variable) - 1)) {
			env[n++] = environ[i];
		}
	}
	if (env) {
		env[n] = extra;
	}
	return env;
}

static pid_t spawn(char *command, int input, int output, unsigned kinds) {
	char *extra = types(kinds), **env = extra ? environment(extra) : NULL;
	posix_spawn_file_actions_t actions;
	posix_spawnattr_t attributes;
	sigset_t none;
	sigemptyset(&none);
	posix_spawn_file_actions_init(&actions);
	posix_spawn_file_actions_adddup2(&actions, input, STDIN_FILENO);
	posix_spawn_file_actions_adddup2(&actions, output, STDOUT_FILENO);
	posix_spawnattr_init(&attributes);
	posix_spawnattr_setsigmask(&attributes, &none);
	posix_spawnattr_setflags(&attributes, POSIX_SPAWN_SETSIGMASK);
	char *argv[] = { "sh", "-c", command, NULL };
	pid_t pid;
	int r = env ? posix_spawn(&pid, "/bin/sh", &actions, &attributes, argv, env) : -1;
	posix_spawnattr_destroy(&attributes);
	posix_spawn_file_actions_destroy(&actions);
	free(env);
	free(extra);
	return r == 0 ? pid : -1;
}

static bool read_choice(int fd, char *line, size_t size) {
	size_t length = 0;
	ssize_t n;
	while (length + 1 < size && (n = read(fd, line + length, size - 1 - length)) > 0) {
		length += n;
	}
	line[length] = '\0';
	length = strcspn(line, "\t\n");
	while (length > 0 && (line[length - 1] == ' ' || line[length - 1] == '\r')) {
		length--;
	}
	line[length] = '\0';
	return length > 0;
}

static void pick_free(struct pick *pick) {
	sd_event_source_unref(pick->source);
	close(pick->output);
	free(pick);
}

static int exited(sd_event_source *source, int pidfd, uint32_t events, void *data) {
	struct pick *pick = data;
	siginfo_t info = { 0 };
	int waited = waitid(P_PIDFD, pidfd, &info, WEXITED | WNOHANG);
	if (waited == 0 && info.si_pid == 0) {
		return 0;
	}
	struct target target = { 0 };
	char line[4096];
	bool finished = waited == 0 && info.si_code == CLD_EXITED && info.si_status == 0;
	bool answered = finished && read_choice(pick->output, line, sizeof(line));
	bool success = answered && target_parse(line, &target);
	if (!finished) {
		say(LOG_INFO, "the chooser was cancelled or failed");
	} else if (!success) {
		say(LOG_WARNING, "the chooser answered %s%s%s, which is not a target", answered ? "\"" : "nothing", answered ? line : "", answered ? "\"" : "");
	} else {
		say(LOG_DEBUG, "the chooser picked %s", line);
	}
	if (pick->done) {
		pick->done(pick->data, success ? &target : NULL);
	}
	target_clear(&target);
	pick_free(pick);
	return 0;
}

struct pick *pick_start(unsigned kinds, bool hidden, void (*done)(void *data, struct target *picked), void *data) {
	char *command = config_value("chooser");
	FILE *input = command ? candidates(kinds, hidden) : NULL;
	int fds[2] = { -1, -1 };
	if (!input || pipe2(fds, O_CLOEXEC) < 0) {
		say(LOG_ERROR, "%s", command ? "cannot run the chooser" : "no chooser is configured for this desktop");
		free(command);
		if (input) {
			fclose(input);
		}
		return NULL;
	}
	pid_t pid = spawn(command, fileno(input), fds[1], kinds);
	say(LOG_DEBUG, "running the chooser %s", command);
	free(command);
	fclose(input);
	close(fds[1]);
	fcntl(fds[0], F_SETFL, O_NONBLOCK);
	int pidfd = pid > 0 ? pidfd_open(pid, 0) : -1;
	struct pick *pick = pidfd >= 0 ? calloc(1, sizeof(*pick)) : NULL;
	if (!pick || sd_event_add_io(portal.event, &pick->source, pidfd, EPOLLIN, exited, pick) < 0) {
		if (pid > 0) {
			kill(pid, SIGKILL);
			waitpid(pid, NULL, 0);
		}
		if (pidfd >= 0) {
			close(pidfd);
		}
		close(fds[0]);
		free(pick);
		return NULL;
	}
	sd_event_source_set_io_fd_own(pick->source, true);
	pick->output = fds[0];
	pick->done = done;
	pick->data = data;
	return pick;
}

void pick_cancel(struct pick *pick) {
	pidfd_send_signal(sd_event_source_get_io_fd(pick->source), SIGTERM, NULL, 0);
	pick->done = NULL;
}
