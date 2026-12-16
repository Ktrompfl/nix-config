project(
	'xdg-desktop-portal-blit',
	'c',
	version: '0.1.0',
	license: 'MIT',
	meson_version: '>=1.1',
	default_options: ['c_std=gnu17', 'warning_level=2', 'werror=true'],
)

add_project_arguments(
	'-D_GNU_SOURCE',
	'-Wno-unused-parameter',
	'-Wno-missing-field-initializers',
	language: 'c',
)

fs = import('fs')
cc = meson.get_compiler('c')
scanner = find_program(dependency('wayland-scanner', native: true).get_variable('wayland_scanner'), native: true)
protocols = dependency('wayland-protocols', version: '>=1.40').get_variable('pkgdatadir')

sources = files(
	'src/capture.c',
	'src/chooser.c',
	'src/config.c',
	'src/cursor.c',
	'src/dbus.c',
	'src/main.c',
	'src/screencast.c',
	'src/screenshot.c',
	'src/stream.c',
	'src/wayland.c',
)

foreach xml : [
	protocols / 'stable/linux-dmabuf/linux-dmabuf-v1.xml',
	protocols / 'staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml',
	protocols / 'staging/ext-image-capture-source/ext-image-capture-source-v1.xml',
	protocols / 'staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml',
	protocols / 'staging/ext-workspace/ext-workspace-v1.xml',
	protocols / 'unstable/xdg-output/xdg-output-unstable-v1.xml',
	'protocol/blit-workspace-capture-v1.xml',
]
	name = fs.stem(xml)
	sources += custom_target(input: xml, output: name + '-client-protocol.h', command: [scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
	sources += custom_target(input: xml, output: name + '-protocol.c', command: [scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
endforeach

executable(
	'xdg-desktop-portal-blit',
	sources,
	dependencies: [
		cc.find_library('m'),
		dependency('gbm'),
		dependency('libdrm'),
		dependency('libpipewire-0.3', version: '>=1.2'),
		dependency('libsystemd', version: '>=256'),
		dependency('wayland-client'),
		dependency('zlib'),
	],
	install: true,
	install_dir: get_option('libexecdir'),
)

paths = configuration_data({'libexecdir': get_option('prefix') / get_option('libexecdir')})
configure_file(
	input: 'data/org.freedesktop.impl.portal.desktop.blit.service.in',
	output: 'org.freedesktop.impl.portal.desktop.blit.service',
	configuration: paths,
	install_dir: get_option('datadir') / 'dbus-1/services',
)
configure_file(
	input: 'data/xdg-desktop-portal-blit.service.in',
	output: 'xdg-desktop-portal-blit.service',
	configuration: paths,
	install_dir: get_option('prefix') / 'lib/systemd/user',
)
install_data('data/blit.portal', install_dir: get_option('datadir') / 'xdg-desktop-portal/portals')
