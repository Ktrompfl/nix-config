{ lib, pkgs, ... }:
{
  environment.systemPackages = with pkgs; [
    getaway
  ];

  security = {
    polkit.enable = true;
    pam.services.swaylock = { };
    wrappers.getaway = {
      owner = "root";
      group = "root";
      permissions = "a+rx";
      source = lib.getExe pkgs.getaway;
      capabilities = "cap_sys_nice+p";
    };
  };

  systemd.packages = [ pkgs.getaway ];

  programs.dconf.enable = true;

  services.displayManager.sessionPackages = [ pkgs.getaway ];
}
