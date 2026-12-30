# system disk of the desktop hosts, which set disko.devices.disk.disk0.device
# and disko.devices.lvm_vg.vg0.lvs.swap.size: enough for hibernation, so at
# least the ram that is in use
{ inputs, ... }:
let
  boot-size = "1G";
in
{
  imports = [ inputs.disko.nixosModules.disko ];

  disko.devices = {
    disk = {
      disk0 = {
        type = "disk";
        content = {
          type = "gpt";
          partitions = {
            ESP = {
              size = boot-size;
              type = "EF00";
              content = {
                type = "filesystem";
                format = "vfat";
                mountpoint = "/boot";
                mountOptions = [
                  "nofail"
                  "umask=0077"
                ];
              };
            };

            crypt0 = {
              size = "100%";
              content = {
                type = "luks";
                name = "crypt0";
                # only read when formatting, nixos-anywhere --disk-encryption-keys puts it there
                passwordFile = "/tmp/secret.key";
                settings.allowDiscards = true;
                content = {
                  type = "lvm_pv";
                  vg = "vg0";
                };
              };
            };
          };
        };
      };
    };

    lvm_vg = {
      vg0 = {
        type = "lvm_vg";
        lvs = {
          swap = {
            content = {
              type = "swap";
              resumeDevice = true;
              discardPolicy = "both";
            };
          };
          root = {
            size = "100%";
            content = {
              type = "btrfs";
              extraArgs = [ "-f" ];
              subvolumes =
                let
                  commonOptions = [
                    "compress=zstd"
                    "noatime"
                  ];
                in
                {
                  "/nix" = {
                    mountpoint = "/nix";
                    mountOptions = commonOptions;
                  };
                  "/cache" = {
                    mountpoint = "/cache";
                    mountOptions = commonOptions;
                  };
                  "/persist" = {
                    mountpoint = "/persist";
                    mountOptions = commonOptions;
                  };
                  "/log" = {
                    mountpoint = "/var/log";
                    mountOptions = commonOptions;
                  };
                };
            };
          };
        };
      };
    };
  };
}
