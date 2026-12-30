{
  config,
  helpers,
  inputs,
  lib,
  utils,
  ...
}:
let
  inherit (lib)
    attrValues
    concatMap
    concatMapStrings
    escapeShellArg
    filterAttrs
    mapAttrs'
    nameValuePair
    foldl'
    mapAttrs
    mapAttrsToList
    recursiveUpdate
    ;

  # symlink instead of bindmount by default; create directory targets
  preservationDefaults = {
    directories = {
      how = "symlink";
      createLinkTarget = true;
    };
    files.how = "symlink";
  };

  withDefaults = mapAttrs (kind: map (entry: preservationDefaults.${kind} // entry));

  # a user's `preserveAt.<location>` belongs under the `users.<name>` key that
  # the preservation module expects per-user state beneath.
  preservationOf =
    user: userConfig:
    mapAttrs (_: locations: { users.${user} = withDefaults locations; }) (
      userConfig.preservation.preserveAt or { }
    );
  mountsOf = userConfig: userConfig.systemd.mounts or [ ];
  mountUnit = mount: "${utils.escapeSystemdPath mount.where}.mount";

  # systemd creates the missing parents of a mount point as root, which leaves
  # the user unable to write next to it. Creating them as the user first avoids
  # that. The mounts are local file systems and so come before
  # local-fs.target, hence no default dependencies.
  mountParentsOf =
    user: userConfig:
    let
      owner = config.users.users.${user};
      parents = map (mount: dirOf mount.where) (mountsOf userConfig);
    in
    {
      description = "Parents of ${user}'s mount points, created as ${user}";
      unitConfig = {
        DefaultDependencies = false;
        # quoted, since a path may contain spaces
        RequiresMountsFor = map (dir: ''"${dir}"'') parents;
      };
      before = map mountUnit (mountsOf userConfig);
      wantedBy = map mountUnit (mountsOf userConfig);
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = owner.name;
        Group = owner.group;
      };
      script = concatMapStrings (dir: ''
        mkdir -p ${escapeShellArg dir}
      '') parents;
    };
in
{
  imports = [ inputs.hjem.nixosModules.default ];

  hjem = {
    clobberByDefault = true;

    specialArgs = { inherit helpers inputs; };

    extraModules = [ inputs.self.hjemModules.default ];

    users.jacobsen = {
      enable = true;
      user = "jacobsen";
      directory = "/home/jacobsen";

      imports = [ ./common ];
    };
  };

  # `systemd --user` has no mount units, so every user's own `systemd.mounts` is
  # folded into the system manager's.
  systemd.mounts = concatMap mountsOf (attrValues config.hjem.users);

  systemd.services = mapAttrs' (
    user: userConfig: nameValuePair "hjem-mount-parents-${user}" (mountParentsOf user userConfig)
  ) (filterAttrs (_: userConfig: mountsOf userConfig != [ ]) config.hjem.users);

  # tmpfiles rules, unlike mounts, do exist in the user manager, so each user's
  # rules stay scoped to their own session.
  systemd.user.tmpfiles.users = mapAttrs (_: userConfig: {
    rules = userConfig.systemd.tmpfiles.rules or [ ];
  }) config.hjem.users;

  # every user's own `preservation.preserveAt` is folded into the system-wide one.
  preservation.preserveAt = foldl' recursiveUpdate { } (
    mapAttrsToList preservationOf config.hjem.users
  );
}
