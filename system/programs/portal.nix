{
  config,
  lib,
  pkgs,
  ...
}:
let
  preferred = {
    default = [ "gtk" ];
    "org.freedesktop.impl.portal.ScreenCast" = [ "blit" ];
    "org.freedesktop.impl.portal.Screenshot" = [ "blit" ];
  };
in
{
  xdg.portal = {
    enable = true;
    extraPortals = with pkgs; [
      xdg-desktop-portal-gtk
      xdg-desktop-portal-blit
    ];
    config = {
      common = preferred;
      jay = lib.mkIf config.programs.jay.enable (
        preferred
        // {
          "org.freedesktop.impl.portal.RemoteDesktop" = [ "jay" ];
          "org.freedesktop.impl.portal.Inhibit" = [ "none" ];
          "org.freedesktop.impl.portal.FileChooser" = [ "gtk4" ];
        }
      );
    };
  };
}
