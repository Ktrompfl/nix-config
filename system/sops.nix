{ inputs, pkgs, ... }:
{
  imports = [ inputs.sops-nix.nixosModules.sops ];

  environment.systemPackages = with pkgs; [
    age
    sops
  ];

  # To add a new host create a private age key with `age-keygen -o /persist/sops/age/keys.txt`
  # and add the public key together with the host name in `.sops.nix`.
  # Finally, update the encrypted secrets secrets with `sops updatekeys secrets/default.yaml`.

  # To edit secrets run `sops secrets/default.yaml`
  environment.sessionVariables = {
    SOPS_AGE_KEY_FILE = "/persist/sops/age/keys.txt";
  };

  sops = {
    defaultSopsFile = ../secrets/default.yaml;
    age = {
      # the key file must be stored on a filesystem loaded early enough during boot, i.e. with
      # fileSystems."/persist".neededForBoot = true;
      keyFile = "/persist/sops/age/keys.txt";
      generateKey = true; # generate key if it does not exist
      # all hosts use the age key above; without this sops-nix also tries the
      # ssh host keys, which are not in place yet when secrets are set up
      sshKeyPaths = [ ];
    };
    gnupg.sshKeyPaths = [ ];
  };

  sops.secrets."api-keys/context7".owner = "jacobsen"; # read by the claude mcp wrapper
  # the agent ssh key and the host keys it trusts, bound into the claude jail
  sops.secrets."ssh/agent".owner = "jacobsen";
  sops.secrets."ssh/agent-known-hosts".owner = "jacobsen";
}
