{
  disko.devices = {
    disk = {
      disk0.device = "/dev/disk/by-id/nvme-Samsung_SSD_980_1TB_S649NU0W832448H";
      disk1 = {
        type = "disk";
        device = "/dev/disk/by-id/nvme-Samsung_SSD_970_EVO_Plus_1TB_S4EWNF0N505840E";
        content = {
          type = "gpt";
          partitions = {
            crypt1 = {
              size = "100%";
              content = {
                type = "luks";
                name = "crypt1";
                # only read when formatting, nixos-anywhere --disk-encryption-keys puts it there
                passwordFile = "/tmp/secret.key";
                settings.allowDiscards = true;
                content = {
                  type = "lvm_pv";
                  vg = "vg1";
                };
              };
            };
          };
        };
      };
    };

    lvm_vg = {
      vg0.lvs.swap.size = "72G";
      vg1 = {
        type = "lvm_vg";
        lvs = {
          extra = {
            size = "100%";
            content = {
              type = "btrfs";
              extraArgs = [ "-f" ];
              subvolumes = {
                "/extra" = {
                  mountpoint = "/extra";
                  mountOptions = [
                    "compress=zstd"
                    "noatime"
                  ];
                };
              };
            };
          };
        };
      };
    };
  };
}
