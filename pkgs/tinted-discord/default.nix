{
  lib,
  fetchFromGitHub,
  runCommand,
  writeText,
}:
let
  src = fetchFromGitHub {
    owner = "imbypass";
    repo = "base16-discord";
    rev = "32d2d60eb97f24af4b4ca5b778c9735c4a7c2c5d";
    hash = "sha256-a3oHDDSXzLnshyjdoSxavpQhCzIcdqjCoIZyvdefrCs=";
  };
in
{
  themeFor =
    palette:
    let
      slug = palette.meta.slug or "tinted";
      slots = lib.attrNames palette.withHashtag;
      overrides = writeText "discord-theme-${slug}-overrides.css" (
        builtins.replaceStrings (map (s: "@${s}@") slots) (map (s: palette.withHashtag.${s}) slots) (
          builtins.readFile ./overrides.css
        )
      );
    in
    runCommand "discord-theme-${slug}.css" { } ''
      cat ${src}/base16.css ${overrides} > $out
    '';
}
