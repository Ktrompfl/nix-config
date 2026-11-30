{ lib, pkgs, ... }:
{
  imports = [
    ./hardware-configuration.nix
    ./filesystem
    ./network
  ];

  host = {
    network.hostname = "luthadel";
  };

  theme.scheme = "${pkgs.base16-schemes}/share/themes/rose-pine-dawn.yaml";

  # This value determines the NixOS release from which the default
  # settings for stateful data, like file locations and database versions
  # on your system were taken. It‘s perfectly fine and recommended to leave
  # this value at the release version of the first install of this system.
  # Before changing this value read the documentation for this option
  # (e.g. man configuration.nix or on https://nixos.org/nixos/options.html).
  system.stateVersion = "24.05";

  boot = {
    loader = {
      systemd-boot.enable = true;
      efi.canTouchEfiVariables = true;
    };
    kernelPackages = pkgs.linuxPackages;
    kernelParams = [
      "amd_pstate=active"
      "amd_prefcore=enable"
      # scan out from vram only: scanout buffers in system memory (scatter/gather display) garble the internal and external outputs once vram fills up
      "amdgpu.sg_display=0"
    ];

    # sends SIGRTMIN+4 (poweroff) to pid 1 on the firmware's power button
    # notify when waking from s2idle, see NixOS/nixpkgs#577729
    blacklistedKernelModules = [ "tiny_power_button" ];

    plymouth.enable = true;
  };

  # amdgpu hard-froze with garbled output right after the kernel logged "Using 44-bit DMA addresses": once the
  # 32-bit IOVA space ran out, it was handed IOVAs near 2^44 and faulted on them truncated to 40 bits
  # (IO_PAGE_FAULT at 0xffffc17000 instead of 0xfffffc17000). passthrough (iommu=pt) skips translation, so
  # devices see physical addresses instead; set via nix-mineral, whose iommu.passthrough=0 would otherwise
  # compete with iommu=pt by command line order. untrusted (external thunderbolt/usb4) devices stay translated.
  nix-mineral.settings.kernel.iommu-passthrough = true;

  console.keyMap = "de";

  hardware = {
    amdgpu.initrd.enable = true;
    bluetooth.enable = true;
  };

  programs = {
    # applications
    piper.enable = true;
    via.enable = true;

    # wayland session
    jay = {
      enable = true;
      extraPackages = [ ];
    };
  };

  services = {
    # keep firmware up to date
    fwupd.enable = true;

    # power saving
    tlp = {
      enable = true;
      settings = {
        USB_AUTOSUSPEND = 1;
        USB_DENYLIST = lib.concatStringsSep " " [
          "046d:c539" # Logitech, Inc. Lightspeed Receiver
          "4d4b:304e" # SmartCloud AL68 Keyboard
          "056d:c077" # EIZO Corp. YUNZII AL68 2.4G
          "0b95:1790" # ASIX AX88179A USB-Ethernet adapter
        ];
      };
    };
    upower.enable = true;

    # brightness controls
    actkbd = {
      enable = true;
      bindings = [
        {
          keys = [ 224 ];
          events = [ "key" ];
          command = "${lib.getExe pkgs.brightnessctl} set 4%-";
        }
        {
          keys = [ 225 ];
          events = [ "key" ];
          command = "${lib.getExe pkgs.brightnessctl} set 4%+";
        }
      ];
    };

    # wayland session
    pipewire.enable = true;

    # greeter
    greetd =
      let
        session = "/run/wrappers/bin/jay run";
      in
      {
        enable = true;
        settings = {
          terminal.vt = 1;

          # auto-login into session without requiring a password on initial boot (disk decryption prompts for a password anyways)
          initial_session = {
            command = session;
            user = "jacobsen";
          };

          # require username and password on subsequent logins
          default_session = {
            command = ''${pkgs.greetd}/bin/agreety --cmd "${session}"'';
            user = "greeter";
          };
        };
      };
  };

  services.logind.settings.Login = {
    HandleLidSwitch = "suspend-then-hibernate";
    HandleLidSwitchDocked = "lock";
    HandleLidSwitchExternalPower = "suspend-then-hibernate";
    HandlePowerKey = "ignore";
    HandlePowerKeyLongPress = "poweroff";
  };

  systemd.sleep.settings.Sleep = {
    AllowHibernation = "yes";
    AllowHybridSleep = "yes";
    AllowSuspend = "yes";
    AllowSuspendThenHibernate = "yes";
    HibernateDelaySec = "30m";
    HibernateMode = "platform shutdown";
    HibernateOnACPower = "no";
    MemorySleepMode = "s2idle"; # no firmware support for s3 sleep :/
  };
}
