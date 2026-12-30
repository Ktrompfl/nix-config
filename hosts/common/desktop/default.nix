# shared by the desktop hosts
{ pkgs, ... }:
{
  imports = [
    ../.
    ./disks.nix
    ./network.nix
    ./wireguard.nix
  ];

  boot = {
    initrd.availableKernelModules = [
      "usb_storage"
      "usbhid"
      "sd_mod"
    ];
    kernelPackages = pkgs.linuxPackages_latest;
    kernelModules = [
      "amdgpu"
      "ntsync"
    ];
  };

  console.keyMap = "us";

  programs = {
    # applications
    corectrl.enable = true;
    gpu-screen-recorder.enable = true;
    steam.enable = true;
  };

  services.logind.settings.Login = {
    HandlePowerKey = "hibernate";
    SleepOperation = "suspend-then-hibernate";
  };

  systemd.sleep.settings.Sleep = {
    HibernateOnACPower = "yes";
    MemorySleepMode = "deep";
  };
}
