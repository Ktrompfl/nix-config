{
  lib,
  stdenv,
  meson,
  ninja,
  pkg-config,
  wayland-scanner,
  wayland,
  wayland-protocols,
  pipewire,
  systemdLibs,
  libgbm,
  libdrm,
  zlib,
}:
stdenv.mkDerivation {
  pname = "xdg-desktop-portal-blit";
  version = "0.1.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./meson.build
      ./data
      ./protocol
      ./src
    ];
  };
  strictDeps = true;
  depsBuildBuild = [ pkg-config ];
  nativeBuildInputs = [
    meson
    ninja
    pkg-config
    wayland-scanner
  ];
  buildInputs = [
    wayland
    wayland-protocols
    pipewire
    systemdLibs
    libgbm
    libdrm
    zlib
  ];
  meta = {
    description = "An xdg-desktop-portal backend for screen sharing and screenshots on ext-image-copy-capture";
    platforms = lib.platforms.linux;
  };
}
