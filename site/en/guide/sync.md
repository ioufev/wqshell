# Sync connections

> **Before syncing favorites** · Update every device to WqShell 0.1.4 or later. Older versions cannot read snapshots containing favorite commands. If a device cannot read the file, update it and retry without deleting the remote file. Manual sync includes favorite commands only. Ordinary command history stays local. Review commands for sensitive values before saving them.

In Settings, create sync on the first computer. Save the sync password and choose [GitHub Gist](./gist.md), [Google Drive](./drive.md), [WebDAV](./webdav.md) or [S3](./s3.md).

On the next device, join the same source with the original password. Preview the merge, resolve conflicts and bind local credentials.

Click the cloud button and Sync now after editing. Each source stores the latest encrypted snapshot in `wqshell-sync.json`. Each device keeps a local merge baseline.

[Resolve sync issues](./sync-errors.md)
