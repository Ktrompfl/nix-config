{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib)
    concatMap
    listToAttrs
    mapAttrs
    nameValuePair
    ;

  colors = config.theme.colors.withHashtag;
  font = "${config.theme.fonts.sansSerif.name} ${toString config.theme.fonts.sizes.desktop}";

  exec = command: {
    type = "exec";
    exec = command;
  };
  sh =
    command:
    exec [
      "sh"
      "-c"
      command
    ];
  multi = actions: {
    type = "multi";
    inherit actions;
  };
  repeat = action: {
    inherit action;
    repeat = true;
  };

  screenshot = pkgs.writeShellApplication {
    name = "jay-screenshot-area";
    runtimeInputs = with pkgs; [
      jay
      jq
      grim
      satty
    ];
    text = ''
      window=$(jay --json tree query match-windows -e 'focused = true' | jq -sc 'map(select(.position))[0].position // empty')
      [ -n "$window" ] || exit 1

      if [ "$1" = window ]; then
        area=$window
      else
        area=$(jay --json tree query -r root | jq -sc --arg type "$1" --argjson w "$window" '
          ($w.x1 + $w.width / 2) as $x | ($w.y1 + $w.height / 2) as $y
          | [.[] | .. | objects
             | select(.type == $type and .position != null and ($type == "output" or .visible == true))
             | .position
             | select(.x1 <= $x and $x < .x2 and .y1 <= $y and $y < .y2)][0] // empty')
        [ -n "$area" ] || exit 1
      fi

      jq -r '"\(.x1),\(.y1) \(.width)x\(.height)"' <<<"$area" | {
        read -r geometry
        grim -t ppm -g "$geometry" - | satty --filename -
      }
    '';
  };

  setMode =
    text:
    exec [
      "busctl"
      "--user"
      "call"
      "rs.i3status.bar"
      "/mode"
      "rs.i3status.custom"
      "SetText"
      "ss"
      text
      ""
    ];

  dirs = [
    {
      keys = [
        "h"
        "Left"
      ];
      dir = "left";
      grow.dx1 = -1;
    }
    {
      keys = [
        "j"
        "Down"
      ];
      dir = "down";
      grow.dy2 = 1;
    }
    {
      keys = [
        "k"
        "Up"
      ];
      dir = "up";
      grow.dy1 = -1;
    }
    {
      keys = [
        "l"
        "Right"
      ];
      dir = "right";
      grow.dx2 = 1;
    }
  ];

  resizeStep = 10;
  resize = step: grow: { type = "resize"; } // mapAttrs (_: d: d * step) grow;

  perKey =
    f:
    listToAttrs (
      concatMap (
        d: concatMap (key: map ({ name, value }: nameValuePair name value) (f d key)) d.keys
      ) dirs
    );

  digits = lib.genList toString 10;

  volumeUp = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+ --limit 1.5";
  volumeDown = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%- --limit 0.0";
  micMonitor = "systemctl --user is-active -q mic-monitor && systemctl --user stop mic-monitor || systemctl --user start mic-monitor";
  clipboardHistory = "cliphist list | fuzzel --dmenu --with-nth 2 | cliphist decode | wl-copy";

  shortcuts =
    listToAttrs (
      concatMap (n: [
        (nameValuePair "logo-${n}" {
          type = "show-workspace";
          name = n;
        })
        (nameValuePair "logo-shift-${n}" {
          type = "move-to-workspace";
          name = n;
        })
      ]) digits
    )
    // listToAttrs (
      lib.genList (
        i:
        nameValuePair "ctrl-alt-F${toString (i + 1)}" {
          type = "switch-to-vt";
          num = i + 1;
        }
      ) 12
    )
    // {
      logo-shift-e = "quit";
      logo-shift-r = "reload-config-toml";

      logo-q = "close";
      logo-shift-q = "kill-client";
      logo-f = "toggle-fullscreen";
      logo-space = "toggle-floating";
      logo-n = "toggle-mono";
      logo-v = "toggle-split";
      logo-b = "split-major";
      logo-shift-y = "split-major";
      logo-y = {
        type = "tile-major";
        target = "parent";
      };
      logo-Escape = "disable-pointer-constraint";
      logo-t = "show-titles";
      logo-shift-t = "hide-titles";
      logo-Delete = "focus-tiles";
      logo-c = "warp-mouse-to-focus";

      logo-r = multi [
        (setMode "RESIZE")
        {
          type = "push-mode";
          name = "resize";
        }
      ];

      logo-Return = exec [
        "runapp"
        "--scope"
        "--"
        "footclient"
      ];
      logo-shift-Return = exec [
        "runapp"
        "--scope"
        "--"
        "foot"
      ];
      logo-d = exec [
        "fuzzel"
        "--launch-prefix=runapp --scope --"
      ];
      logo-p = exec [ "power-menu" ];
      logo-a = exec [
        "swaync-client"
        "-t"
      ];
      logo-shift-v = sh clipboardHistory;
      logo-shift-m = sh micMonitor;

      logo-s = exec [
        (lib.getExe screenshot)
        "output"
      ];
      logo-shift-s = exec [
        (lib.getExe screenshot)
        "window"
      ];
      logo-ctrl-s = exec [
        (lib.getExe screenshot)
        "workspace"
      ];

      XF86AudioMute = sh "wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle";
      XF86AudioMicMute = sh "wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle";
      Delete = exec [
        "vesktop"
        "--run-shortcut"
        "toggleMute"
      ];
      XF86AudioPlay = exec [
        "playerctl"
        "play-pause"
      ];
      XF86AudioPause = exec [
        "playerctl"
        "play-pause"
      ];
      XF86AudioNext = exec [
        "playerctl"
        "next"
      ];
      XF86AudioPrev = exec [
        "playerctl"
        "previous"
      ];
      XF86AudioStop = exec [
        "playerctl"
        "stop"
      ];
    };

  complexShortcuts =
    perKey (
      { dir, ... }:
      key: [
        (nameValuePair "logo-${key}" (repeat "focus-${dir}"))
        (nameValuePair "logo-shift-${key}" (repeat "move-${dir}"))
        (nameValuePair "logo-shift-ctrl-${key}" (repeat {
          type = "move-to-output";
          direction = dir;
        }))
      ]
    )
    // {
      logo-Tab = repeat "focus-next";
      logo-shift-Tab = repeat "focus-prev";
      logo-Prior = repeat "focus-above";
      logo-Next = repeat "focus-below";
      logo-g = repeat "focus-parent";
      XF86AudioRaiseVolume = repeat (sh volumeUp);
      XF86AudioLowerVolume = repeat (sh volumeDown);
    };

  exitResize = multi [
    "pop-mode"
    (setMode "")
  ];

  capabilities = {
    "awww-daemon|fuzzel|swaync|wayland-pipewire-idle-inhibit" = "layer-shell";
    grim = [
      "screencopy"
      "foreign-toplevel-list"
    ];
    i3bar-wl = [
      "layer-shell"
      "workspace-manager"
    ];
    ninjabrain-box = [
      "data-control"
      "foreign-toplevel-manager"
      "layer-shell"
    ];
    shikane = "head-manager";
    slurp = "layer-shell";
    swayidle = "idle-notifier";
    swaylock = [
      "layer-shell"
      "session-lock"
    ];
    "wl-copy|wl-paste|wl-clip-persist" = "data-control";
    xdg-desktop-portal-blit = [
      "screencopy"
      "foreign-toplevel-list"
      "workspace-manager"
    ];
  };

  settings = {
    keymap.rmlvo = {
      layout = "us";
      variants = "altgr-intl";
      options = "caps:escape";
    };
    repeat-rate = {
      rate = 25;
      delay = 600;
    };

    auto-reload = true;
    window-management-key = "Super_L";
    focus-follows-mouse = true;
    unstable-mouse-follows-focus = true;
    fallback-output-mode = "focus";
    workspace-display-order = "sorted";
    middle-click-paste = false;
    show-titles = true;
    show-bar = false;
    split-reuses-container = true;

    # swayidle (idle.service) decides when; `jay idle set 1s` then acts at once
    idle = {
      minutes = 0;
      grace-period.seconds = 0;
    };

    on-graphics-initialized = exec [
      "systemctl"
      "--user"
      "start"
      "--no-block"
      "graphics-initialized.target"
    ];

    theme = {
      inherit font;
      title-font = font;
      border-width = 1;
      title-height = 18;
      container-borders = "full-smart";

      bg-color = colors.base00;
      border-color = colors.base03;
      attention-requested-bg-color = colors.base09;
      captured-focused-title-bg-color = colors.base08;
      captured-unfocused-title-bg-color = colors.base0A;
      focused-inactive-title-bg-color = colors.base03;
      focused-inactive-title-text-color = colors.base05;
      focused-title-bg-color = colors.base0D;
      focused-title-text-color = colors.base00;
      separator-color = colors.base03;
      unfocused-title-bg-color = colors.base01;
      unfocused-title-text-color = colors.base04;
      highlight-color = colors.base0B;
    };

    inputs = [
      {
        match.is-pointer = true;
        accel-profile = "Flat";
        accel-speed = 0.0;
        tap-enabled = true;
        natural-scrolling = false;
      }
      {
        match.name = "AT Translated Set 2 keyboard";
        keymap.rmlvo = {
          layout = "de";
          variants = "qwerty";
          options = "caps:escape";
        };
      }
      {
        match.name = "Lid Switch";
        on-lid-closed = {
          type = "configure-connector";
          connector = {
            match.name = "eDP-1";
            enabled = false;
          };
        };
        on-lid-opened = {
          type = "configure-connector";
          connector = {
            match.name = "eDP-1";
            enabled = true;
          };
        };
      }
    ];

    # mode, position, scale and transform are left to shikane (outputs.nix)
    outputs = [
      {
        match.model = "VG270U P";
        vrr.mode = "variant3";
        use-native-gamut = true;
        format = "xrgb2101010";
      }
    ];

    workspaces = listToAttrs (
      map (
        n:
        let
          i = lib.toInt n;
          desktop = if lib.mod i 2 == 1 then { model = "VG270U P"; } else { model = "BenQ GL2480"; };
        in
        nameValuePair n {
          initial-output = lib.optional (i >= 1 && i <= 5) { connector = "eDP-1"; } ++ [ desktop ];
        }
      ) digits
    );

    clients = lib.mapAttrsToList (name: caps: {
      # by basename, which survives rebuilds; nix wrappers exec `.<name>-wrapped`
      match.exe-regex = "/\\.?(${name})(-wrapped)?$";
      capabilities = caps;
    }) capabilities;

    windows = [
      {
        name = "tile workspace containers on their major axis";
        match = {
          types = "container";
          is-workspace-container = true;
          just-mapped = true;
        };
        action = {
          type = "tile-major";
          target = "self";
        };
      }
    ];

    inherit shortcuts;
    complex-shortcuts = complexShortcuts;

    modes.resize = {
      shortcuts = {
        logo-r = exitResize;
        Escape = exitResize;
      };
      complex-shortcuts = perKey (
        { grow, ... }:
        key: [
          (nameValuePair key (repeat (resize resizeStep grow)))
          (nameValuePair "shift-${key}" (repeat (resize (-resizeStep) grow)))
        ]
      );
    };
  };
in
{
  xdg.config.files."jay/config.toml".source =
    (pkgs.formats.toml { }).generate "jay-config.toml"
      settings;
}
