---
title: 下载
---
<script setup>
import Downloads from './.vitepress/theme/Downloads.vue'
</script>

# 下载 WqShell

请选择运行 WqShell 的电脑对应的版本。Mac 用户可以在「关于本机」中查看芯片，Apple M 系列选择 Apple Silicon。

<Downloads />

## 下载之后

macOS 应用使用临时签名，尚未通过 Apple 公证。Windows 程序暂未签名。解压前可对照同一版本的 SHA256SUMS 核对压缩包。

在下载目录中打开终端，macOS 使用 `shasum -a 256 wqshell-macos-arm64.zip`（Intel 版请更换文件名），Windows PowerShell 使用 `Get-FileHash .\wqshell-windows-x64.zip -Algorithm SHA256`。

[更新日志](./changelog.md) · [查看安装步骤](./guide/install.md) · [连接第一台服务器](./guide/connect.md)
