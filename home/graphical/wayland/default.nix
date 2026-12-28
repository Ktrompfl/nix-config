{ pkgs, ... }:
{
  imports = [
    ./notifications

    ./clipboard.nix
    ./getaway.nix
    ./idle.nix
    ./jay.nix
    ./launcher.nix
    ./outputs.nix
    ./portal.nix
    ./power.nix
    ./service.nix
    ./status.nix
    ./terminal.nix
    ./wallpaper.nix
    ./xwayland.nix
  ];

  environment.sessionVariables = {
    NIXOS_OZONE_WL = "1";
    # TODO: check what these are still required for
    # CLUTTER_BACKEND = "wayland";
    # SDL_VIDEODRIVER = "wayland";
  };

  packages = with pkgs; [
    wev # prints the wayland events a surface receives
    runapp
    playerctl
    kbvm
  ];
}
