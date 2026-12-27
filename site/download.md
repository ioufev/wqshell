---
title: 下载
---
<script setup>
import {withBase} from 'vitepress'
const local=import.meta.env.DEV
const builds=[['macOS · Apple Silicon','macos-arm64'],['macOS · Intel','macos-x86_64'],['Windows · x64','windows-x64']]
</script>

# 下载 WqShell

在 Mac 的苹果菜单中选择「关于本机」。芯片名称以 Apple M 开头就选 Apple Silicon，处理器显示 Intel 则选 Intel 版。

<div v-if="local">
<p>本地预览 · 以下文件来自本机打包目录。</p>
<ul><li v-for="[label,id] in builds" :key="id"><a :href="withBase('/local/wqshell-'+id+'.zip')" download>{{label}} · 下载 ZIP</a></li></ul>
</div>
<div v-else>
<p>在 GitHub Releases 的 Assets 中按平台选择压缩包。若暂无发行版，请等待正式发布。</p>
<ul><li v-for="[label,id] in builds" :key="id">{{label}} · <code>wqshell-{{id}}.zip</code></li></ul>
<a href="https://github.com/ioufev/wqshell/releases">查看 GitHub Releases →</a>
</div>

## 下载之后

[查看安装步骤](./guide/install.md) · [连接第一台服务器](./guide/connect.md)
