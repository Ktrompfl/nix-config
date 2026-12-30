{ config, ... }:
{
  sops.secrets."system/password".neededForUsers = true;

  users = {
    # don't allow mutation outside of this config, in particular the password is fixed to the initial password
    mutableUsers = false;

    users = {
      jacobsen = {
        isNormalUser = true;
        description = "Nicolaus Jacobsen";
        uid = 1000;
        extraGroups = [
          "input"
          "wheel"
        ];
        # to generate a hashed password run: nix-shell --run 'mkpasswd -m SHA-512 -s' -p mkpasswd
        hashedPasswordFile = config.sops.secrets."system/password".path;
        openssh.authorizedKeys.keys = [
          "ssh-mldsa44-ed25519 AAAAE3NzaC1tbGRzYTQ0LWVkMjU1MTkAAAVAsOIOOrLZOT2onuIawWZB3kn9H2OzPaNUZv0jW4K7i4WMKCw7RJRyOKef8+hlPuBFgcTciXms/co7NlHlL6NzeqhUYVv8UtvkT1Nqu++Wq73zM4dvvpFv0k1XwYK59lRLgdvChEY/PztgPWT5SdX7W1EkOd4zUQINIxsrA5cN5iI1OovNKtV3UY3RejFPJz5ojKUaOQOVwIJu5/+FNB/SbvpsmOZSo8ayM/5MrLMGLEcO/mQQAtHKHJQ8SrV/qo/O+p7M6Kv7QfOZZ5MyzPyoJxm5TG7bGn5uWvRJBNOuqDqYXZqH4R81VEnQAowsimkboqDEecf/+Knuv1iePHuFcAhA385gh/c95CUcU6hRjMt8sLgetpi1+OOM0ghTAf6l/0hj1AF3ENMkZVAuYKVdwJjiMlCejcQJR8PQfOc0aifUGPs8eaN9bFg//Wr32F/nRFsA1cLNaV85EsCEHDzFLHK2rJLlF2Or7cGlhJI/WcmAOMoJgqkUJWzxkZ7b9L/6PA5d2Yy2IXCnSD4uqmX5KKrcYwslnirPJpmH9RiUf1g/EaYw2VVBSRi4iU5M2neGPzLchYWMeX14aiC57/tWM4w6RaZSkSjnO+zGX88qeSP9aXhHdEhbNmJ+MnXZ6LAV/AgSxITOfLawvt7sqdZnp2+gtL4Lwtt8f/C8XcO1OtsX78sXwT6mJx4FVvmyieY6m1I6xxaEC61XDD8H9P0mYWdq8szIqYnqZoBfuwvfFYGlCTtPmA0nrBdCgjH23LS3gZTGg3GcB0qfx1N+A9JQ2pqOBB7b63SMd7rwXPJG5TGUlhtSmgkpyomcBkQ5xqRqqPmyJmp9mfHekoyEs8ElaZOYi+sSQYogjNl5Km/zIU3QQHHCXeECjDGZ9kikkifcG2y37v2PMsmn/83pttTuerCERHl7NAfUIRRGqRFTmVzJBXKwcnxWaHZ2lCaEGpZMP9ZZ3cWOfrHM0dDiwMIwayB3RIVqdl/nlc9cG7KNRAngBTDZPBdlKfNZl1Dm3WXZ7AgINBbLu/hOubVPC3by1TuV+uA/+LKdv1kVEMAP/B0scLLXp3ln/CMUP9LbaRNceVVEFlI97tNtkzTUUS3hm29LMUSCz7T/COzobMv0j4JCKFbd739ThxdQlYoQu02qKOXgsJD2lGT7WvEltz1oHzZGs9iFKQoZOPAM+m58nkJB5LPVvdYoChPzzdPFahIUNQQwNvumkVjoe0Dg3lBrr4idbNjlyeWmZZILMrIjJxFSbgwcO2NkaTPaFCffpkKZ6rJR1LuIQ3PoN0wzUO/GSbJzNygcNVgbGdZTPrlD1+6RLY5fDDaxk0R0gCjHTg5dZsIXHdi9JCiOrWdR5YHxLvqSqjG3TblGNZcJRlxPxt4NJb1ykWTUzh5W/w5sY20yE2gqWzeBLR0SEIx/84R6lI8WnMfXaAD4HAb1Pbxs2dr++TLqE85d/qoH6Lb4mx3jNYJHCHJQwyajw42zl1zlBVXiqj4zp3VWqr5JQ3F1jzatRynoMHIoukhDjiGJSu/woTxQMbMjzN2La5IATIt5ndyyJ+wTjO4wQGrrF+Yscw29nOubn/xIBTjR6cFW/m3YnF823Qaawr0AUpJCEOVZOD5SYGKExnPNu5OuXfGP9yz/QnIQ+p2Ke2kJFdK+zYCTCbxFCwZ/0ROxZTzWKzc9C9/S2TaGwJM3SOzVFEj7J2C+9n94LjIX6MsbSrq7KaQOZCWgZL5hmcqGEkGQ8iCY5WEPr/ar9W8EhyIuiifWylu1y4UZ25GbxzGljydilgOg jacobsen@hallandren"
          "ssh-mldsa44-ed25519 AAAAE3NzaC1tbGRzYTQ0LWVkMjU1MTkAAAVASikbiS7mwxHWvKAl8Rf2z842TxiGooVvAn4SGvnS4qBFlj3MRUqTjTVYM9VsG0Q6RVYQ4PsrG6oPOPr7WqTsiO2LA2zKGrfKt+r72pF+Q60iv1YMYY0TIfKnMhCmavTZBWH7PwU7kE+AcFvjlGkhFYUKoSAzbcme3Ymbhwk1p2LnO8cR49AOMa3REziL/IYB4ZVWxzDV3+qBIpxwKPCpQUxPqoEPX/NovKcvdLvzuxa6Hk765RDKPYc/w0SghWQJVai8tXF/CpJNWUb+ov7Q7y3lWo5ExM2MIFY2EQR4sjm0k3yX4iXYg0Yu6hryBBFoEq/1gdFLa2sE5lq8MFmPDrog0DYduRh3wfVzLJloD2QX4kmi6ax528ZdmPcoI0WMjxogubfWrKEhWYHImTzlgpAc37+hRKTKpyJdx30jdQsIS6dgIFo9irDp1Fcr/iLRoCuJ1P+IsyDTkv+ix/L5vqOFC6UnW43F9Frpb1F+YQjmSAOIQ8AXz4S02c1kUuwP1/ADnPid65kp1zFTNnG0Oocr+Agn3/Sx2BR9cjJasfDlElmOSSwRSFqHvrNMHakqmahhnfp1rTTbxhPeIogkniaKtaREyZg36KtjBCt2CuG7Fay3gAn450Zk4SM2sgnQpXhjzG7kNXfn9h9UA9JkxoxnP7zUCvxXnitfrEqL0yBgMOY2xP3NnHIUgV8SN0wrlrWFRL0VUiRW+rZxQ5bKjP0Wz3W/aI8CWSNN1wprX3YMkdAmQt7ZoLdDlkqeQ0DyfxhroEOR1fv+FOIrzdJbyS1V10Ojqm7xat7ZuuawvOAqCQoF2V0xV0QdDPcaIAar4xApt49OY5A5UuZ3uOgWvzCgjMvTi3yD6Xe8Ma7X13Ip7oXJ6X6IvHVsenD5od0JZRm4sV3kEFbdiybzY8Ok+aVSHh8M4uZ1vbSxeZ3N0pnGpWc/rg8sMZPDywepc/261ydO9cLxTb2ArMiTHmsLY4/FxfAIOUB/9G/HVFJ+qgzLVarLW06SHZvT3Pp3bfpOZlBcI7m4P4LfBmHml0Zxvli+1vfxy5G7zneAERVoY4qa3IENVI5Y6zymjCeo1up3t7EyKiCXAbOjfLfx7U/auC4crEPyAd/43Pc4dX8+rsQeGaMtQzyUjyKahKmz3hs1LmFBFS25qpxFZ/TYuXIlDCoiKjN5017urhvv0AKB456qdqb3YP18KYyHzli8v9CG1eLWoh+DjG0+CZgkqDoWuKlUWpd2grMAZVHdasvcMu+6A/nBoIE839WxHUQqunjKHzw6/6iRpXc02/O0HOP7n07cf/nyxNPPB1HxGUIqteV1lDNhU7VRWNEc0LjezhdVIJZjakzmhAIQ37Y7RNq738eLOuuNj7NTPHtgmRimvaUbQB/ZYtEQuF03pS1VMAUBAQXTbYG8m55Ye8Xl7z47sOypII2mMilDSuANZ7RDxIHEnLM9e2bYwQUqp/NU3J1KPjjbAtS20ASqBLb0L/LDX+lGfvSXWdzNb1wMHpB/Pptgc+ZUe0dFoI2lGgtXa0vQsDC4/tcKx+YG7yz9TkgMjZk67cruK7S2HmXDBUa620+0s0SAqEJL3pMTY1kOJG4I2RQk3PyI9ASNn/WoVvcV5L03D7xrE/WubnleBcNbX/E3+rzRKyu0ZsyoFEAGKrnSjDVbBjGB5SioYIS9tFr3jyAycqGfhyPNzj4w7L7cynhKyVpmQ+Z6fXyp0TC0TzIP2griwP0WatMbMLrCtUshcwKoqA1t9KzmbEc+tQ8Adi0u2VGpTg30upgux99zLBfH jacobsen@luthadel"
        ];
      };
      # disable root login
      root = {
        hashedPassword = "!";
        initialHashedPassword = "!";
      };
    };
  };

  # the user's programs for user units that set no PATH of their own
  systemd.user.settings.Manager.DefaultEnvironment =
    "PATH=/run/wrappers/bin:/etc/profiles/per-user/%u/bin:/nix/var/nix/profiles/default/bin:/run/current-system/sw/bin:$PATH";
}
