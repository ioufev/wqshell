# Privacy

This notice covers WqShell 0.1.0 for desktop and its website.

SSH connections do not require a WqShell account. Hosts and connection settings are stored locally. WqShell sends an encrypted connection snapshot to a storage provider only when you configure and run cloud sync.

## Data on this computer

- **Hosts and sessions.** Hostnames, addresses, usernames, groups, forwarding rules, recent connections and command history can identify internal systems. Protect the operating system account that holds these records.
- **Credentials.** Saved passwords go into a local encrypted vault. Private keys remain at the paths you choose. SSH host keys use `~/.ssh/known_hosts`, which other SSH clients may share.
- **Files and logs.** Downloads, editor backups and logs may contain sensitive data. Review command arguments, addresses, paths and tokens before sharing screenshots, logs or configuration files.

## Network requests

| Action | Destination and data |
| --- | --- |
| Server access | Your configured hosts, jump hosts or proxies. SSH sessions carry authentication exchanges and commands. Monitoring, file and Docker tools query the server as needed. |
| Updates | At startup, the desktop app checks for stable updates if at least 24 hours have passed since the last check. It retrieves release information and signed manifests and caches update notices locally. The default sources are GitHub and CNB. Choose a single source using **Download channel** in **Settings → About**. Versions supporting withdrawal notices also request signed release status from the website (GitHub Pages) when checking and before downloads. Checks do not send your host list, SSH passwords or private keys. Package downloads require confirmation. |
| Website and downloads | GitHub Pages serves this site. The download page uses a local index and queries GitHub Releases. Download links lead to CNB and GitHub. Providers can see network metadata such as your IP address and request time. |

## Cloud sync

[Manual sync](./sync.md) encrypts connection settings, including hosts and groups, locally before writing to GitHub Gist, Google Drive, WebDAV or S3. The file `wqshell-sync.json` contains encrypted content, format information and encryption parameters. Providers may also see file size, modification time and account information.

SSH passwords, private key files and local authentication bindings stay on the original device. Keep the sync password separately. Joining on another computer requires that password and access to the same storage location.

## Disconnecting and removing data

1. Disconnect this device in **Settings → Sync**. Forget the saved configuration if you no longer need it on this computer.
2. Delete the remote snapshot or revoke access at the provider after checking that other devices no longer need it. The provider may retain previous versions under its own policies.
3. Clearing recent connections only clears the recent list. Before handing over a computer, review saved hosts, keys, downloads, logs and backups. Avoid clearing the SSH directory shared by other clients.

Read the [security reporting instructions](https://github.com/ioufev/wqshell/blob/main/SECURITY.md) before reporting an issue. Keep passwords, keys, authorization codes and unredacted logs out of public reports.

## Favorite commands

Ordinary command history stays out of cloud sync. Favorite names, command text, scope and order are stored as plaintext in local SQLite and encrypted for manual sync. Review commands before saving them. Warnings cannot detect every password or token. Upgrade other devices to a version supporting favorites before syncing them.
