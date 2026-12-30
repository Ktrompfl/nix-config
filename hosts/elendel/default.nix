# fresh install, with the installer booted from usb:
#   - the luks passphrase in /tmp/secret.key must not have a trailing newline
#   - /tmp/elendel holds persist/sops/age/keys.txt, without it no password can be decrypted
# nix run github:nix-community/nixos-anywhere -- --disk-encryption-keys /tmp/secret.key /tmp/secret.key --extra-files /tmp/elendel --flake /persist/nixos#elendel --target-host nixos@192.168.178.106
{
  imports = [ ../common/desktop ];

  host = {
    network.hostname = "elendel";
  };

  # This value determines the NixOS release from which the default
  # settings for stateful data, like file locations and database versions
  # on your system were taken. It‘s perfectly fine and recommended to leave
  # this value at the release version of the first install of this system.
  # Before changing this value read the documentation for this option
  # (e.g. man configuration.nix or on https://nixos.org/nixos/options.html).
  system.stateVersion = "27.05";

  # only used to partition the disk, mounts go by partition label
  disko.devices = {
    disk.disk0.device = "/dev/disk/by-id/nvme-Samsung_SSD_990_PRO_1TB_S7HDNJ0Y339744D";
    # 32G of ram
    lvm_vg.vg0.lvs.swap.size = "40G";
  };

  # any physical ethernet port, virtual interfaces have a kind
  systemd.network.networks."10-wired".matchConfig = {
    Type = "ether";
    Kind = "!*";
  };
}
