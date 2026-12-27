<div align="center">

<img src="../../site/public/icon.png" width="76" alt="">

# WqShell

[English](../../README.md) · **简体中文**

**在一个窗口里连接服务器、管理文件、查看 Docker 容器。**

[下载](https://ioufev.github.io/wqshell/download.html) · [官网](https://ioufev.github.io/wqshell/) · [使用指南](https://ioufev.github.io/wqshell/guide/) · [更新日志](https://ioufev.github.io/wqshell/changelog.html) · [隐私说明](../../site/guide/privacy.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../site/public/screenshots/zh-dark.png">
  <img src="../../site/public/screenshots/zh-light.png" width="100%" alt="SSH 终端、系统监控和进程列表">
</picture>

<sub>macOS 实机截图，主机、命令输出与监控数据为演示内容。</sub>

</div>

## 日常使用

- **连接服务器**　分组管理主机，复用 SSH 密钥，从 FinalShell、Xshell 或 OpenSSH 导入连接。
- **并排操作**　左右分屏，一边部署，一边看日志。
- **管理文件**　用 SFTP 拖放文件夹，编辑远程配置，直接在终端打开当前目录。
- **排查服务**　查看进程和监听端口，检查容器日志，沿挂载路径打开文件。
- **访问内网**　通过 SSH 转发数据库端口，用本地域名打开远端 Web 服务。
- **同步连接**　通过 GitHub Gist、Google Drive、WebDAV 或 S3 手动同步加密配置。

## 界面预览

| 远程文件 | 终端分屏 |
| --- | --- |
| [![远程文件](../../site/public/screenshots/zh-files.png)](../../site/public/screenshots/zh-files.png) | [![终端分屏](../../site/public/screenshots/zh-split.png)](../../site/public/screenshots/zh-split.png) |

| 网络端口 | 容器 |
| --- | --- |
| [![网络端口](../../site/public/screenshots/zh-network.png)](../../site/public/screenshots/zh-network.png) | [![容器](../../site/public/screenshots/zh-docker.png)](../../site/public/screenshots/zh-docker.png) |

使用 Rust 和 GPUI 开发，支持 Apple Silicon、Intel Mac 和 Windows x64。

---

[构建](../../BUILDING.md) · [安全](../../SECURITY.md) · [GPL-3.0-only](../../LICENSE) · [致谢与第三方许可](../../ACKNOWLEDGMENTS.md)
