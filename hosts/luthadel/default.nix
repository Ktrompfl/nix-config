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
      "rtc_cmos.use_acpi_alarm=1"
      "zswap.enabled=1"
      "zswap.compressor=zstd"
      "zswap.max_pool_percent=20"
      "zswap.shrinker_enabled=1"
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
  };

  services = {
    # keep firmware up to date
    fwupd.enable = true;

    # power saving
    tlp = {
      enable = true;
      settings = {
        START_CHARGE_THRESH_BAT0 = 0;
        STOP_CHARGE_THRESH_BAT0 = 1;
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
  };

  services.logind.settings.Login = {
    # TODO: lid switch and SleepOperation back to suspend-then-hibernate once the RTC alarm wakes the system
    # from s2idle. Until then the alarm expires unseen and systemd only notices on the next wake, so opening the
    # lid hibernates the system (or suspends it again on AC). Try a BIOS update (G5CN20WW v1.08 as of 2026-12)
    # and debug with `rtcwake -m freeze -s 90`, /sys/power/pm_debug_messages and amd_pmc's debugfs (needs
    # debugfs=on).
    HandleLidSwitch = "suspend";
    HandleLidSwitchDocked = "lock";
    HandleLidSwitchExternalPower = "suspend";
    HandlePowerKey = "ignore";
    HandlePowerKeyLongPress = "poweroff";
    SleepOperation = "suspend";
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
