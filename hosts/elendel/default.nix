# fresh install, with the installer booted from usb:
#   - the luks passphrase in /tmp/secret.key must not have a trailing newline
#   - /tmp/elendel holds persist/sops/age/keys.txt, without it no password can be decrypted
# nix run github:nix-community/nixos-anywhere -- --disk-encryption-keys /tmp/secret.key /tmp/secret.key --extra-files /tmp/elendel --flake /persist/nixos#elendel --target-host nixos@<ip>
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

  # Only used to partition the disk, mounts go by partition label. Set this to
  # the real id before a fresh install; until then disko fails instead of
  # wiping the wrong disk.
  disko.devices.disk.disk0.device = "/dev/disk/by-id/FIXME";

  # any physical ethernet port, virtual interfaces have a kind
  systemd.network.networks."10-wired".matchConfig = {
    Type = "ether";
    Kind = "!*";
  };
}
