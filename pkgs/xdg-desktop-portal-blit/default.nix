{
  lib,
  stdenv,
  meson,
  ninja,
  pkg-config,
  scdoc,
  wayland-scanner,
  wayland,
  wayland-protocols,
  wlr-protocols,
  pipewire,
  systemdLibs,
  libgbm,
  libdrm,
  zlib,
  sway-unwrapped,
  dbus,
  systemdMinimal,
}:
stdenv.mkDerivation {
  pname = "xdg-desktop-portal-blit";
  version = "0.1.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./meson.build
      ./xdg-desktop-portal-blit.5.scd
      ./data
      ./protocol
      ./src
      ./tests
    ];
  };
  strictDeps = true;
  depsBuildBuild = [ pkg-config ];
  nativeBuildInputs = [
    meson
    ninja
    pkg-config
    scdoc
    wayland-scanner
  ];
  buildInputs = [
    wayland
    wayland-protocols
    wlr-protocols
    pipewire
    systemdLibs
    libgbm
    libdrm
    zlib
  ];
  postPatch = "patchShebangs tests/run.sh";
  doCheck = true;
  nativeCheckInputs = [
    sway-unwrapped
    pipewire
    dbus
    systemdMinimal
  ];
  meta = {
    description = "xdg-desktop-portal backend for screen casts and screenshots on ext-image-copy-capture";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
  };
}
