# shared by all hosts
{ lib, modulesPath, ... }:
{
  imports = [
    (modulesPath + "/installer/scan/not-detected.nix")
    ./btrfs.nix
  ];

  boot = {
    initrd.availableKernelModules = [
      "nvme"
      "xhci_pci"
      "ahci"
    ];
    loader = {
      systemd-boot.enable = true;
      efi.canTouchEfiVariables = true;
    };
    kernelModules = [ "kvm-amd" ];
    kernelParams = [
      "amd_pstate=active"
      "amd_prefcore=enable"
    ];

    plymouth.enable = true;
  };

  networking.useDHCP = lib.mkDefault true;

  nixpkgs.hostPlatform = lib.mkDefault "x86_64-linux";

  hardware = {
    amdgpu.initrd.enable = true;
    bluetooth.enable = true;
    cpu.amd.updateMicrocode = lib.mkDefault true;
    enableRedistributableFirmware = lib.mkDefault true;
  };

  programs = {
    # applications
    piper.enable = true;
    via.enable = true;
  };

  services = {
    # wayland session
    pipewire.enable = true;

    logind.settings.Login.HandlePowerKeyLongPress = "poweroff";
  };

  systemd.sleep.settings.Sleep = {
    AllowHibernation = "yes";
    AllowHybridSleep = "yes";
    AllowSuspend = "yes";
    AllowSuspendThenHibernate = "yes";
    HibernateDelaySec = "30m";
    HibernateMode = "platform shutdown";
  };
}
