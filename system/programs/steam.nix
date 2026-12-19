{ pkgs, ... }:
{
  programs.steam = {
    remotePlay.openFirewall = true; # open ports in the firewall for steam remote play
    dedicatedServer.openFirewall = true; # open ports in the firewall for source dedicated server
    extraCompatPackages = [ pkgs.proton-ge-bin ]; # add proton ge
    package = pkgs.steam.override {
      extraEnv = {
        DISABLE_VK_LAYER_VALVE_steam_overlay_1 = "1";
        MANGOHUD = "1";
        MESA_SHADER_CACHE_MAX_SIZE = "10G";
        PROTON_ENABLE_WAYLAND = "1";
        # PROTON_ENABLE_HDR = "1";
        PROTON_FSR4_RDNA3_UPGRADE = "1";
      };
    };
  };
}
