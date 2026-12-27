# Monitoring and container issues

Check the active host and login account. On Linux, compare the results of `ps`, `ss -ltnp` and `docker info` with the affected tool.

Missing socket owners may require elevated access. Check rootless Docker under the owning account before switching privileges.

If a command times out, check the server load and whether shell startup waits for input. Retry a single panel.

[Engine access](./docker-access.md)
