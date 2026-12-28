{ lib, pkgs, ... }:
{
  # systemd owns the X11 sockets; the first X11 program starts the service
  systemd.sockets.xwayland-satellite = {
    description = "X11 sockets";
    partOf = [ "graphical-session.target" ];
    wantedBy = [ "graphical-session.target" ];
    # jay runs its own Xwayland
    unitConfig.ConditionEnvironment = "XDG_CURRENT_DESKTOP=getaway";
    listenStreams = [
      "/tmp/.X11-unix/X0"
      "@/tmp/.X11-unix/X0"
    ];
    socketConfig.RemoveOnStop = true;
  };

  systemd.services.xwayland-satellite = {
    description = "X11 programs on Wayland";
    partOf = [ "graphical-session.target" ];
    after = [ "graphical-session.target" ];
    serviceConfig = {
      ExecStart = "${lib.getExe pkgs.xwayland-satellite} :0 -listenfd 3 -listenfd 4";
      UnsetEnvironment = "DISPLAY";
      Restart = "on-failure";
    };
  };
}
