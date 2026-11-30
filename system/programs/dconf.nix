{ config, ... }:
{
  programs.dconf.profiles.user.databases = [
    {
      settings."org/gnome/desktop/interface" = {
        color-scheme = if config.theme.dark then "prefer-dark" else "prefer-light";
        gtk-theme = "adw-gtk3";
      };

      # the portal has no reason to report anything else
      locks = [ "/org/gnome/desktop/interface/color-scheme" ];
    }
  ];
}
