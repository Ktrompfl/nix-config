{ config, lib, ... }:
let
  cfg = config.services.openssh;
in
{
  # Post-quantum only: hybrid ML-KEM (or NTRU Prime) key exchange and hybrid
  # ML-DSA host and user keys. sshd takes the first value of each keyword, and
  # these settings come before the ones nix-mineral's ssh hardening puts in
  # extraConfig.
  services.openssh = {
    enable = lib.mkDefault true;
    hostKeys = [
      {
        type = "mldsa44-ed25519";
        path = "/etc/ssh/ssh_host_mldsa44_ed25519_key";
      }
    ];
    openFirewall = true;
    settings = {
      # securing the ssh server
      AllowUsers = [ "jacobsen" ];
      KbdInteractiveAuthentication = false;
      PasswordAuthentication = false;
      PermitRootLogin = "no";
      TCPKeepAlive = false;
      PermitEmptyPasswords = false;
      PermitTunnel = false;
      # UseDns = false;
      MaxAuthTries = 3;
      MaxSessions = 2;
      ClientAliveInterval = 300;
      ClientAliveCountMax = 0;
      AllowTcpForwarding = false;
      AllowAgentForwarding = false;
      X11Forwarding = false;
      LogLevel = "VERBOSE";
      # post-quantum
      KexAlgorithms = lib.mkForce [
        "mlkem768x25519-sha256"
        "sntrup761x25519-sha512"
        "sntrup761x25519-sha512@openssh.com"
      ];
      HostKeyAlgorithms = "ssh-mldsa44-ed25519";
      PubkeyAcceptedAlgorithms = "ssh-mldsa44-ed25519";
    };
  };

  # Where home/common/programs/ssh.nix keeps the user's own keys, on top of
  # the default below the home directory, which is temporary.
  services.openssh.authorizedKeysFiles = [
    "${config.preservation.preserveAt.data-dir.persistentStoragePath}%h/.local/share/ssh/authorized_keys"
  ];

  # preserve host keys
  preservation.preserveAt.data-dir.files = lib.optionals cfg.enable (
    lib.concatMap (key: [
      {
        file = key.path;
        how = "symlink";
        configureParent = true;
      }
      {
        file = "${key.path}.pub";
        how = "symlink";
        configureParent = true;
      }
    ]) cfg.hostKeys
  );
}
