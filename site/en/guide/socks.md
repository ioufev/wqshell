# Dynamic SOCKS forwarding

Create a dynamic rule on the desired SSH host. Pick an unused loopback port such as 1080.

Start it and configure the client to use SOCKS5 at `127.0.0.1:1080`. Check the client’s DNS options if remote names fail.

Remove the client proxy setting before stopping the rule. Other applications keep their own network settings.

[Application and terminal proxies](./proxy.md)
