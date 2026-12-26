{ config, pkgs, ... }: {
  packages = [
    pkgs.vesktop
    pkgs.discord
  ];

  preservation.preserveAt.state-dir.directories = [ ".config/vesktop" ];

  xdg.config.files = {
    "vesktop/themes/tinted.theme.css".source = pkgs.tinted-discord.themeFor config.theme.colors;

    # vesktop settings
    "vesktop/settings.json" = {
      type = "copy";
      permissions = "0644";
      generator = (pkgs.formats.json { }).generate "vesktop-settings.json";
      value = {
        hardwareAcceleration = true;
        hardwareVideoAcceleration = true;
        hardwareVideoEncoding = true;
        nativeTitleBar = true;
        staticTitle = true;
        enableSplashScreen = false;
        disableMinSize = true;
        tray = false;
        minimizeToTray = false;
      };
    };

    # vencord settings
    "vesktop/settings/settings.json" = {
      type = "copy";
      permissions = "0644";
      generator = (pkgs.formats.json { }).generate "vencord-settings.json";
      value = {
        autoUpdate = false;
        autoUpdateNotification = false;
        enableReactDevtools = false;
        notifyAboutUpdates = false;
        useQuickCSS = false;

        enabledThemes = [ "tinted.theme.css" ];

        plugins =
          builtins.listToAttrs (
            map
              (name: {
                inherit name;
                value.enabled = true;
              })
              [
                "BetterGifAltText"
                "BiggerStreamPreview"
                "CallTimer"
                "ClearURLs"
                "CrashHandler"
                "DisableDeepLinks"
                "FixSpotifyEmbeds"
                "FixYoutubeEmbeds"
                "ForceOwnerCrown"
                "GameActivityToggle"
                "MemberCount"
                "NoDevtoolsWarning"
                "OpenInApp"
                "SpotifyShareCommands"
                "StartupTimings"
                "TypingIndicator"
                "UserVoiceShow"
                "WebContextMenus"
                "WebKeybinds"
                "WebScreenShareFixes"
                "YoutubeAdblock"
              ]
          )
          // {
            PinDMs = {
              enabled = true;
              userBasedCategoryList = {
                "139000476673769472" = [
                  {
                    channels = [
                      "336562224753672196"
                      "337256757954871311"
                      "339840044585975808"
                      "339703654107840512"
                      "337278751715098627"
                    ];
                    collapsed = false;
                    color = 2123412;
                    id = "phxnppovokp";
                    name = "C:";
                  }
                ];
              };
            };
          };
      };
    };
  };
}
