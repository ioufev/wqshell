<div align="center">

<img src="site/public/icon.png" width="76" alt="">

# WqShell

**English** · [简体中文](docs/readme/README.zh-CN.md)

**SSH, remote files and Docker in one window for macOS and Windows.**

[Download](https://ioufev.github.io/wqshell/en/download.html) · [Website](https://ioufev.github.io/wqshell/en/) · [Guides](https://ioufev.github.io/wqshell/en/guide/) · [Release notes](https://ioufev.github.io/wqshell/en/changelog.html) · [Privacy](site/en/guide/privacy.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/public/screenshots/en-dark.png">
  <img src="site/public/screenshots/en-light.png" width="100%" alt="SSH terminal with system metrics and processes">
</picture>

<sub>Captured on macOS with sample hosts, terminal output and metrics.</sub>

</div>

## What you can do

- **Organize hosts.** Group servers, reuse SSH keys and import connections from FinalShell, Xshell or OpenSSH.
- **Work side by side.** Deploy in one terminal and follow logs in another.
- **Manage files.** Drag folders over SFTP, edit remote files and open the current directory in a shell.
- **Investigate services.** Inspect processes and ports, read Docker logs and follow mounts to files.
- **Reach private services.** Forward a database port or open a remote web app through a local hostname.
- **Sync connections.** Manually sync encrypted settings via GitHub Gist, Google Drive, WebDAV or S3.

## Screenshots

| SFTP | Split terminals |
| --- | --- |
| [![SFTP](site/public/screenshots/en-files.png)](site/public/screenshots/en-files.png) | [![Split terminals](site/public/screenshots/en-split.png)](site/public/screenshots/en-split.png) |

| Network ports | Docker |
| --- | --- |
| [![Network ports](site/public/screenshots/en-network.png)](site/public/screenshots/en-network.png) | [![Docker](site/public/screenshots/en-docker.png)](site/public/screenshots/en-docker.png) |

Built with Rust and GPUI for Apple Silicon, Intel Macs and Windows x64.

---

[Build](BUILDING.md) · [Security](SECURITY.md) · [GPL-3.0-only](LICENSE) · [Credits and third-party licenses](ACKNOWLEDGMENTS.md)
