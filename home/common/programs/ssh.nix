{
  config,
  helpers,
  pkgs,
  ...
}:
let
  directory = "${config.storage.data}/.local/share/ssh";
  # ssh-keygen -t mldsa44-ed25519 -f <directory>/id_mldsa44_ed25519
  # id_ed25519 only for servers that do not take ml-dsa keys yet
  identities = [
    "id_mldsa44_ed25519"
    "id_ed25519"
  ]; # must exist

  hosts = {
    "*" = {
      ForwardAgent = false;
      AddKeysToAgent = "no";
      Compression = false;
      ServerAliveInterval = 15;
      ServerAliveCountMax = 3;
      HashKnownHosts = false;
      # the post-quantum host key first, where a server offers one; key
      # exchange already prefers ml-kem and warns without post-quantum
      HostKeyAlgorithms = "^ssh-mldsa44-ed25519-cert,ssh-mldsa44-ed25519";
      UserKnownHostsFile = "${directory}/known_hosts";
      ControlMaster = "auto";
      ControlPath = "\${XDG_RUNTIME_DIR}/ssh-%C";
      ControlPersist = "5m";
    };
    "* !github.com".IdentityFile = map (identity: "${directory}/${identity}") identities;
    "github.com" = {
      User = "git";
      IdentityFile = "${directory}/id_rsa_github";
      IdentitiesOnly = true;
    };
    fsmathe = {
      HostName = "fsmathe.mathematik.uni-kl.de";
      User = "jacobsen";
    };
    linda = {
      HostName = "linda.rhrk.uni-kl.de";
      User = "jacobsen";
    };
    lindb = {
      HostName = "lindb.rhrk.uni-kl.de";
      User = "jacobsen";
    };
    skylla = {
      HostName = "skylla.mathematik.uni-kl.de";
      User = "jacobsen";
    };
  }
  // builtins.listToAttrs (
    map
      (name: {
        inherit name;
        value = {
          User = "jacobsen";
          HostName = "${name}.math.rptu.de";
          ProxyJump = "skylla";
        };
      })
      [
        "cipserv01"
        "cipserv02"
        "cipserv03"
        "cipserv04"
        "cipserv05"
      ]
  );
in
{
  packages = [ pkgs.openssh ];

  files.".ssh/config" = {
    generator = helpers.generators.toSSHConfig;
    value = hosts;
  };
}
