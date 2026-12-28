{
  config,
  lib,
  pkgs,
  ...
}:
let
  screenshot =
    source: ''exec area=$(getaway focused ${source}) && grim -t ppm -g "$area" - | satty --filename -'';

  capsEscape = [ "caps:escape" ];

  settings = {
    keymap = {
      layout = "us";
      variant = "altgr-intl";
      options = capsEscape;
    };

    theme = with config.theme.colors.withHashtag; {
      background = base00;
      border-focused = base0D;
      selection = base0A;
    };

    # mode, position, scale, transform and mirroring are left to shikane (outputs.nix)
    outputs = {
      eDP-1.workspaces = lib.range 1 5;
      "VG270U P" = {
        workspaces = [
          1
          3
          5
          7
          9
        ];
        vrr = true;
      };
      "BenQ GL2480".workspaces = [
        2
        4
        6
        8
        0
      ];
    };

    inputs = {
      pointer.accel-profile = "flat";
      touchpad = {
        accel-profile = "flat";
        tap = true;
        natural-scroll = false;
      };
      "AT Translated Set 2 keyboard".keymap = {
        layout = "de";
        variant = "qwerty";
        options = capsEscape;
      };
    };

    environment = {
      DISPLAY = ":0"; # served by xwayland.nix
      _JAVA_AWT_WM_NONREPARENTING = "1"; # Java windows stay blank without it
    };

    permissions.ninjabrain-box = [
      "layer-shell"
      "data-control"
      "foreign-toplevel"
    ];

    binds = {
      "Mod+Return" = "exec runapp --scope -- footclient";
      "Mod+Shift+Return" = "exec runapp --scope -- foot";
      "Mod+d" = "exec fuzzel --launch-prefix='runapp --scope --'";
      "Mod+p" = "exec power-menu";
      "Mod+a" = "exec swaync-client -t";
      "Mod+Shift+v" = "exec cliphist list | fuzzel --dmenu --with-nth 2 | cliphist decode | wl-copy";
      "Mod+Shift+m" =
        "exec systemctl --user is-active -q mic-monitor && systemctl --user stop mic-monitor || systemctl --user start mic-monitor";
      "Delete" = "exec vesktop --run-shortcut toggleMute";

      "Mod+s" = screenshot "output";
      "Mod+Shift+s" = screenshot "window";
      "Mod+Ctrl+s" = screenshot "workspace";

      "XF86AudioRaiseVolume" =
        "--locked --repeat exec wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+ --limit 1.5";
      "XF86AudioLowerVolume" =
        "--locked --repeat exec wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%- --limit 0.0";
      "XF86AudioMute" = "--locked exec wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle";
      "XF86AudioMicMute" = "--locked exec wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle";
      "XF86AudioPlay" = "--locked exec playerctl play-pause";
      "XF86AudioPause" = "--locked exec playerctl play-pause";
      "XF86AudioNext" = "--locked exec playerctl next";
      "XF86AudioPrev" = "--locked exec playerctl previous";
      "XF86AudioStop" = "--locked exec playerctl stop";
    };
  };

  unchecked = (pkgs.formats.toml { }).generate "getaway-unchecked.toml" settings;

  # a mistake fails the system build instead of the next session
  configFile = pkgs.runCommand "getaway.toml" { nativeBuildInputs = [ pkgs.getaway ]; } ''
    getaway check ${unchecked}
    cp ${unchecked} $out
  '';
in
{
  xdg.config.files."getaway/config.toml".source = configFile;

  wayland.services.getaway-config = {
    description = "Reload getaway when its configuration changes";
    unitConfig.ConditionEnvironment = "XDG_CURRENT_DESKTOP=getaway";
    # the path changes with the configuration, which restarts the service after
    # the file is linked
    environment.GETAWAY_CONFIG_FILE = "${configFile}";
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      Restart = "no";
      ExecStart = "${lib.getExe pkgs.getaway} reload";
    };
  };
}
