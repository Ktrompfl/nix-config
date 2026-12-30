# hosts set which interfaces 10-wired matches
{
  networking.useNetworkd = true;

  systemd.network = {
    enable = true;

    networks."10-wired" = {
      linkConfig.RequiredForOnline = "routable";
      networkConfig = {
        DHCP = true;
        IPv6AcceptRA = true;
      };
    };
  };
}
