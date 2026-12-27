# Local and cloud data

Saved hosts live in a local SQLite database. Protect the account and the device that hold the database and credential vault.

## Network access

Opening a connection contacts the configured host and any jump host. Monitoring and Docker tools run commands on that server. The desktop app checks GitHub for releases daily by default. You can turn this off in **Settings → About**. Update checks do not send your host list, passwords or private keys.

GitHub Pages serves the website. The download page checks GitHub for releases. These services can see request times and IP addresses.

## Sync and credentials

Manual sync encrypts the configuration on this device. A provider can still see file metadata. Keep your sync password somewhere safe.

SSH passwords, private key files and local authentication bindings stay on the device. Review command output, addresses and paths before sharing screenshots or logs.

[Sync connections](./sync.md)
