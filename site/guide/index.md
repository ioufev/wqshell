# 认识 WqShell

WqShell 是 macOS 和 Windows 上的 SSH 客户端。连接 Linux 服务器后，可以一边在终端运行命令，一边浏览远程目录、查看进程或检查 Docker 容器。

## 第一次使用

1. [选择安装包](./install.md)，启动 WqShell。
2. [新建主机](./connect.md)，或[导入其他客户端的连接](./import.md)。
3. 在终端运行 `pwd`，再从下方[文件面板切换工作目录](./files.md)。

## 快速查找

[快捷键速查](./shortcuts.md) · [常见问题](./faq.md) · [按报错排查](./troubleshooting.md)

- [跟踪终端目录与命令状态](./shell.md)
- [让远端命令临时使用本机代理](./proxy.md)

## 窗口怎么用

| 区域 | 常做的操作 |
| --- | --- |
| 左上方监控 | 查看系统版本、负载、内存、磁盘和延迟，点击进程查看详情 |
| 左下方主机与密钥 | 搜索主机、整理分组、管理共享凭据 |
| 右上方终端 | 打开会话，切换标签或左右分屏 |
| 右下方工具 | 浏览文件、管理传输、查看进程和网络连接 |
| 右上角云图标 | 手动同步连接，处理失败或冲突 |

切换终端标签时，下方工具会跟随当前会话。两台服务器目录相似时，操作前先核对激活标签和主机地址。

## 常用操作

- [将打开的终端定位到主机列表](./hosts.md#定位当前连接)
- [对照两台服务器的日志](./terminal.md)
- [上传整个文件夹](./transfer.md)
- [找回编辑前的配置](./edit.md)

## 运维与同步

### 系统监控

- [系统信息与资源监控](./monitor.md)
- [进程管理](./processes.md)
- [网络连接与端口详情](./network.md)
- [路由追踪](./trace.md)

### Docker

- [容器与镜像](./docker.md)
- [查看日志与进入容器](./docker-logs.md)
- [容器文件](./docker-files.md)
- [Compose 项目](./compose.md)
- [Docker 上下文、Rootless 与 sudo](./docker-access.md)

### 端口转发

- [端口转发管理](./forwarding.md)
- [本地与远程 TCP 转发](./tcp.md)
- [HTTP 映射](./http.md)
- [动态转发与 SOCKS5](./socks.md)

### 云同步

- [云同步](./sync.md)
- [GitHub Gist 同步](./gist.md)
- [坚果云与 WebDAV 同步](./webdav.md)
- [Google Drive 同步](./drive.md)
- [S3 兼容存储同步](./s3.md)
- [同步冲突与失败处理](./sync-errors.md)
