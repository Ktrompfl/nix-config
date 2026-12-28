{
  lib,
  pkgs,
  inputs,
}:
let
  craneLib = inputs.crane.mkLib pkgs;

  libraries = with pkgs; [
    libdrm
    libgbm
    libinput
    seatd
    udev
    vulkan-loader
  ];

  # the protocol XML the wire crate generates its bindings from
  protocols = pkgs.symlinkJoin {
    name = "getaway-protocols";
    paths = with pkgs; [
      "${wayland-scanner}/share"
      "${wayland-protocols}/share"
      "${wlr-protocols}/share"
      "${kdePackages.plasma-wayland-protocols}/share"
      (runCommand "wlroots-protocols" { } ''
        mkdir -p $out/wlroots
        cp ${wlroots.src}/protocol/virtual-keyboard-unstable-v1.xml $out/wlroots/
      '')
      (runCommand "blit-protocols" { } ''
        mkdir -p $out/blit
        cp ${../xdg-desktop-portal-blit/protocol}/*.xml $out/blit/
      '')
    ];
  };

  desktop = pkgs.writeText "getaway.desktop" ''
    [Desktop Entry]
    Name=getaway
    Comment=A wayland compositor
    Exec=systemd-cat --identifier=getaway getaway
    TryExec=getaway
    Type=Application
    DesktopNames=getaway
  '';

  # getaway's session upholds the socket; the first X11 client starts the service
  xwaylandSocket = pkgs.writeText "getaway-xwayland.socket" ''
    [Unit]
    Description=X11 sockets for getaway
    PartOf=graphical-session.target

    [Socket]
    ListenStream=/tmp/.X11-unix/X0
    ListenStream=@/tmp/.X11-unix/X0
    RemoveOnStop=yes
  '';

  xwaylandService = pkgs.writeText "getaway-xwayland.service" ''
    [Unit]
    Description=X11 programs in getaway
    PartOf=graphical-session.target
    After=graphical-session.target

    [Service]
    ExecStart=${lib.getExe pkgs.xwayland-satellite} :0 -listenfd 3 -listenfd 4
    UnsetEnvironment=DISPLAY
    Restart=always
  '';

  # only what cargo builds: anything else here (nix files, notes, untracked files)
  # neither breaks nor rebuilds the package
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./getaway
      ./gfx
      ./kms
      ./tests
      ./wire
      ./wm
    ];
  };

  # dependencies build once into their own derivation; workspace changes reuse it
  common = {
    pname = "getaway";
    version = "0.1.0";
    inherit src;
    strictDeps = true;
    cargoExtraArgs = "--locked --package getaway";
    nativeBuildInputs = with pkgs; [
      installShellFiles
      pkg-config
      shaderc
    ];
    buildInputs = libraries;
    PROTOCOL_DIR = protocols;
    GETAWAY_XKB_ROOT = "${pkgs.xkeyboard-config}/share/X11/xkb";
    doCheck = false;
  };
in
craneLib.buildPackage (
  common
  // {
    cargoArtifacts = craneLib.buildDepsOnly common;
    # where build.rs writes the man pages and completions
    preBuild = "export GETAWAY_SHARE=$PWD/share";
    postInstall = ''
      install -Dm644 ${desktop} $out/share/wayland-sessions/getaway.desktop
      install -Dm644 ${xwaylandSocket} $out/lib/systemd/user/getaway-xwayland.socket
      install -Dm644 ${xwaylandService} $out/lib/systemd/user/getaway-xwayland.service
      installManPage "$GETAWAY_SHARE"/*.1
      installShellCompletion "$GETAWAY_SHARE"/{getaway.bash,getaway.fish,_getaway}
    '';
    postFixup = "patchelf --add-rpath ${pkgs.vulkan-loader}/lib $out/bin/getaway";
    passthru = {
      providedSessions = [ "getaway" ];
      inherit libraries protocols;
    };
    meta = {
      description = "A wayland compositor";
      mainProgram = "getaway";
      platforms = lib.platforms.linux;
    };
  }
)
