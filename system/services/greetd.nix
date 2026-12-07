{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.greetd;
  sessions = "${config.services.displayManager.sessionData.desktops}/share/wayland-sessions";
in
{
  services.greetd = {
    enable = true;
    settings = {
      terminal.vt = 1;

      #       initial_session = {
      #         command = "/run/wrappers/bin/jay run";
      #         user = "jacobsen";
      #       };
      #
      #       default_session = {
      #         command = ''${pkgs.greetd}/bin/agreety --cmd "/run/wrappers/bin/jay run"'';
      #         user = "greeter";
      #       };

      default_session = {
        command = lib.concatStringsSep " " [
          (lib.getExe pkgs.tuigreet)
          "--sessions ${sessions}"
          "--remember"
          "--remember-session"
          "--time"
          "--asterisks"
        ];
        user = "greeter";
      };
    };
  };

  preservation.preserveAt.state-dir.directories = lib.optional cfg.enable {
    directory = "/var/cache/tuigreet";
    user = "greeter";
    group = "greeter";
  };
}
