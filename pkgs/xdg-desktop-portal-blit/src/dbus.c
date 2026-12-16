#include "portal.h"

int read_options(sd_bus_message *message, int (*option)(sd_bus_message *message, const char *key, void *data), void *data) {
	int r = sd_bus_message_enter_container(message, 'a', "{sv}");
	while (r >= 0 && (r = sd_bus_message_enter_container(message, 'e', "sv")) > 0) {
		const char *key;
		if ((r = sd_bus_message_read(message, "s", &key)) < 0 || (r = option(message, key, data)) < 0) {
			return r;
		}
		if (r == 0 && (r = sd_bus_message_skip(message, "v")) < 0) {
			return r;
		}
		r = sd_bus_message_exit_container(message);
	}
	return r < 0 ? r : sd_bus_message_exit_container(message);
}

static int close_request(sd_bus_message *message, void *data, sd_bus_error *error) {
	struct request *request = data;
	int r = sd_bus_reply_method_return(message, NULL);
	request->close(request->data);
	return r;
}

static const sd_bus_vtable request_vtable[] = {
	SD_BUS_VTABLE_START(0),
	SD_BUS_METHOD("Close", "", "", close_request, SD_BUS_VTABLE_UNPRIVILEGED),
	SD_BUS_VTABLE_END,
};

int request_export(struct request *request, const char *path, void (*close)(void *data), void *data) {
	request->close = close;
	request->data = data;
	return sd_bus_add_object_vtable(portal.bus, &request->slot, path, "org.freedesktop.impl.portal.Request", request_vtable, request);
}

void request_unexport(struct request *request) {
	request->slot = sd_bus_slot_unref(request->slot);
}
