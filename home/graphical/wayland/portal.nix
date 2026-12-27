{ lib, pkgs, ... }:
let
  jayChooser = pkgs.writeShellApplication {
    name = "blit-jay-chooser";
    runtimeInputs = with pkgs; [
      jay
      jq
      fuzzel
      slurp
    ];
    text = ''
      offers() {
        case " ''${BLIT_TYPES:-} " in
          *" $1 "*) return 0 ;;
          *) return 1 ;;
        esac
      }

      window() {
        jay --json tree query select-window | jq -er 'select(.toplevel_id) | "toplevel:" + .toplevel_id'
      }

      screen() {
        jay --json tree query select-workspace | jq -er 'select(.output) | "output:" + .output'
      }

      if offers toplevel && offers output; then
        case "$(printf 'window\nscreen\n' | fuzzel --dmenu --prompt 'share ')" in
          window) window ;;
          screen) screen ;;
          *) exit 1 ;;
        esac
      elif offers toplevel; then
        window
      elif offers output; then
        screen
      elif offers point; then
        slurp -p
      else
        exit 1
      fi
    '';
  };

  getawayChooser = pkgs.writeShellApplication {
    name = "blit-getaway-chooser";
    runtimeInputs = [
      pkgs.getaway
      pkgs.slurp
    ];
    text = ''
      case " ''${BLIT_TYPES:-} " in
        *" point "*) slurp -p ;;
        *) getaway --pick ;;
      esac
    '';
  };
in
{
  # upstream's unit without Requisite=graphical-session.target: a portal still
  # running after the session ends would keep the target "needed", so it never
  # stopped and the next session's services were not started again
  xdg.config.files."systemd/user/xdg-desktop-portal.service".text = ''
    [Unit]
    Description=Portal service
    PartOf=graphical-session.target
    After=graphical-session.target

    [Service]
    Type=dbus
    BusName=org.freedesktop.portal.Desktop
    ExecStart=${pkgs.xdg-desktop-portal}/libexec/xdg-desktop-portal
    Slice=session.slice
  '';

  xdg.config.files."xdg-desktop-portal-blit/config".text = ''
    [getaway]
    chooser=${lib.getExe getawayChooser}

    [jay]
    chooser=${lib.getExe jayChooser}
  '';
}
