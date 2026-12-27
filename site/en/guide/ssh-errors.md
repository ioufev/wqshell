# SSH and reconnection

Check the hostname, port, VPN and jump host. A successful ping alone does not confirm SSH is listening.

For authentication errors, verify username, key binding and passphrase. If a fingerprint changes, stop and verify the new fingerprint independently.

After reconnecting, check for running jobs before repeating a command. A new shell may start in a different directory.

[Your first SSH connection](./connect.md)
