# Engine access

Run `docker info` as the SSH login user. Compare the context and endpoint with the engine details in WqShell.

For rootless Docker, select the owning user’s engine. A root session may see a different daemon and an entirely different container list.

For a system engine, only use sudo if authorized. Check the selected context again before changing a container.

[Monitoring and container issues](./monitor-errors.md)
