project('xdg-desktop-portal-blit', 'c', version: '0.1.0', license: 'MIT', meson_version: '>=1.1', default_options: ['c_std=gnu17', 'warning_level=2'])

add_project_arguments('-D_GNU_SOURCE', '-Wno-unused-parameter', language: 'c')

scanner = find_program(dependency('wayland-scanner', native: true).get_variable('wayland_scanner'), native: true)
headers = generator(scanner, output: '@BASENAME@-client-protocol.h', arguments: ['client-header', '@INPUT@', '@OUTPUT@'])
code = generator(scanner, output: '@BASENAME@-protocol.c', arguments: ['private-code', '@INPUT@', '@OUTPUT@'])
wp = dependency('wayland-protocols', version: '>=1.40').get_variable('pkgdatadir')
protocols = [
	wp / 'stable/linux-dmabuf/linux-dmabuf-v1.xml',
	wp / 'staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml',
	wp / 'staging/ext-image-capture-source/ext-image-capture-source-v1.xml',
	wp / 'staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml',
	wp / 'staging/ext-workspace/ext-workspace-v1.xml',
	wp / 'unstable/xdg-output/xdg-output-unstable-v1.xml',
	'protocol/blit-workspace-capture-v1.xml',
]

wayland = dependency('wayland-client')
pipewire = dependency('libpipewire-0.3', version: '>=1.2')
systemd = dependency('libsystemd', version: '>=256')

portal = executable(
	'xdg-desktop-portal-blit',
	'src/buffer.c', 'src/capture.c', 'src/chooser.c', 'src/config.c', 'src/cursor.c', 'src/main.c',
	'src/screencast.c', 'src/screenshot.c', 'src/stream.c', 'src/wayland.c',
	headers.process(protocols), code.process(protocols),
	dependencies: [wayland, pipewire, systemd, dependency('gbm'), dependency('libdrm'), dependency('zlib'), meson.get_compiler('c').find_library('m')],
	install: true,
	install_dir: get_option('libexecdir'),
)

paths = {'libexecdir': get_option('prefix') / get_option('libexecdir')}
configure_file(input: 'data/org.freedesktop.impl.portal.desktop.blit.service.in', output: '@BASENAME@', configuration: paths, install_dir: get_option('datadir') / 'dbus-1/services')
configure_file(input: 'data/xdg-desktop-portal-blit.service.in', output: '@BASENAME@', configuration: paths, install_dir: get_option('prefix') / 'lib/systemd/user')
install_data('data/blit.portal', install_dir: get_option('datadir') / 'xdg-desktop-portal/portals')

scdoc = find_program('scdoc', native: true, required: false)
if scdoc.found()
	custom_target(input: 'xdg-desktop-portal-blit.5.scd', output: '@BASENAME@', feed: true, capture: true, command: scdoc, install: true, install_dir: get_option('mandir') / 'man5')
endif

wlr = dependency('wlr-protocols', required: false)
if wlr.found()
	test_protocols = [wp / 'stable/xdg-shell/xdg-shell.xml', wlr.get_variable('pkgdatadir') / 'unstable/wlr-virtual-pointer-unstable-v1.xml']
	window = executable('window', 'tests/window.c', headers.process(test_protocols), code.process(test_protocols), dependencies: wayland, build_by_default: false)
	client = executable('client', 'tests/client.c', dependencies: [pipewire, systemd], build_by_default: false)
	test('portal', find_program('tests/run.sh'), args: [portal, client, window], depends: [client, window], timeout: 300)
endif
