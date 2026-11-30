{
  config,
  helpers,
  lib,
  pkgs,
  ...
}:
let
  inherit (config.theme) cursor icons;

  source = "${cursor.package}/share/icons/${cursor.name}";
  target = ".icons/${cursor.name}";

  tree = lib.importJSON (
    pkgs.runCommand "${cursor.name}-tree.json" { nativeBuildInputs = [ pkgs.jq ]; } ''
      cd ${source}
      find . -mindepth 1 \( -type f -o -type l \) -printf '%P\t%l\n' \
        | jq -R 'split("\t") | { path: .[0], link: .[1] }' | jq -s . > $out
    ''
  );

  entry =
    { path, link }:
    lib.nameValuePair "${target}/${path}" (
      if link == "" then
        {
          type = "copy";
          source = "${source}/${path}";
          permissions = "644";
        }
      else
        {
          type = "symlink";
          source = "${config.directory}/${target}/${dirOf path}/${link}";
        }
    );
in
{
  packages = [
    icons.package
    cursor.package
  ];

  # a real copy, not a link into the store: Steam's client container shares
  # the home directory but not /nix/store, /etc/profiles or /run/current-system
  files = lib.listToAttrs (map entry tree);

  xdg.data.files."icons/default/index.theme" = {
    generator = helpers.generators.toINI { };

    value."Icon Theme" = {
      Name = "Default";
      Comment = "Default Cursor Theme";
      Inherits = cursor.name;
    };
  };

  environment.sessionVariables = {
    XCURSOR_THEME = cursor.name;
    XCURSOR_SIZE = toString cursor.size;
  };
}
