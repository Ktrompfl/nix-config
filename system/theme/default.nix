{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.theme;
  mkScheme = import ./palette.nix { inherit lib; };
  dark = cfg.colors.meta.variant or "dark" != "light";
in
{
  options.theme = {
    scheme = lib.mkOption {
      type = lib.types.path;
      default = "${pkgs.base16-schemes}/share/themes/rose-pine.yaml";
      description = ''
        A tinted-theming scheme file. Browse the gallery at
        <https://tinted-theming.github.io/tinted-gallery/>; every scheme in
        `pkgs.base16-schemes` is a valid value.
      '';
    };

    colors = lib.mkOption {
      type = lib.types.attrs;
      readOnly = true;
      description = ''
        The parsed palette, as returned by ./palette.nix. Every accessor takes
        either a base16 slot (`base0D`) or one of the aliases the file defines
        (`accent`, `error`, ...).

        Attribute sets, for `with` blocks: `withHashtag` (`"#191724"`) and
        `withoutHashtag` (`"191724"`).

        Functions, for the formats that want something else: `hex`
        (`"#191724"`), `opaque` (`"191724ff"`), `rgbaHex` (name and an alpha
        in 0..1), `rgb` (`"rgb(25, 23, 36)"`), `rgba` (name and an alpha), and
        `channels` (`{ r = 25; g = 23; b = 36; }`).

        The scheme itself: `slots`, the raw sixteen without the aliases, for
        templates that iterate them, and `meta` (system, name, author, slug,
        variant).
      '';
    };

    dark = lib.mkOption {
      type = lib.types.bool;
      readOnly = true;
      description = "Whether the scheme is a dark one, from its `variant`.";
    };

    fonts = {
      serif = lib.mkOption {
        type = lib.types.attrs;
        default = {
          package = pkgs.dejavu_fonts;
          name = "DejaVu Serif";
        };
      };
      sansSerif = lib.mkOption {
        type = lib.types.attrs;
        default = {
          package = pkgs.inter;
          name = "Inter";
        };
      };
      monospace = lib.mkOption {
        type = lib.types.attrs;
        default = {
          package = pkgs.nerd-fonts.jetbrains-mono;
          name = "JetBrains Mono Nerd Font";
        };
      };
      emoji = lib.mkOption {
        type = lib.types.attrs;
        default = {
          package = pkgs.noto-fonts-color-emoji;
          name = "Noto Color Emoji";
        };
      };
      # nerd font icons sized for use next to proportional text
      symbols = lib.mkOption {
        type = lib.types.attrs;
        default = {
          package = pkgs.nerd-fonts.symbols-only;
          name = "Symbols Nerd Font";
        };
      };

      sizes = {
        applications = lib.mkOption {
          type = lib.types.int;
          default = 12;
        };
        desktop = lib.mkOption {
          type = lib.types.int;
          default = 10;
        };
        popups = lib.mkOption {
          type = lib.types.int;
          default = 10;
        };
        terminal = lib.mkOption {
          type = lib.types.int;
          default = 12;
        };
      };
    };

    cursor = {
      package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.rose-pine-cursor;
      };
      name = lib.mkOption {
        type = lib.types.str;
        default = if dark then "BreezeX-RosePine-Linux" else "BreezeX-RosePineDawn-Linux";
      };
      size = lib.mkOption {
        type = lib.types.int;
        default = 24;
      };
    };

    icons = {
      package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.papirus-icon-theme;
      };
      name = lib.mkOption {
        type = lib.types.str;
        default = if dark then "Papirus-Dark" else "Papirus-Light";
      };
    };
  };

  config = {
    theme.colors = mkScheme cfg.scheme;
    theme.dark = dark;

    fonts = {
      enableDefaultPackages = true;

      packages = [
        cfg.fonts.serif.package
        cfg.fonts.sansSerif.package
        cfg.fonts.monospace.package
        cfg.fonts.emoji.package
        cfg.fonts.symbols.package
      ];

      fontconfig.defaultFonts = {
        serif = [ cfg.fonts.serif.name ];
        sansSerif = [ cfg.fonts.sansSerif.name ];
        monospace = [ cfg.fonts.monospace.name ];
        emoji = [ cfg.fonts.emoji.name ];
      };
    };
  };
}
