# 致谢 / Acknowledgments

wqshell 的 SSH、终端与 SFTP 工作流在设计过程中参考了以下项目。交互参考在这里致谢，随程序分发的第三方内容仍按各自的来源和许可证标注。

wqshell drew on the following projects when designing its SSH, terminal, and SFTP workflows. Bundled third-party material retains its own attribution and license.

| 项目 / Project | 参考内容 / Design references |
| --- | --- |
| [ShellRS](https://github.com/since2006/shell-rs) | SSH 工作区、端口转发、历史命令、目录标签和 SFTP 路径栏 / SSH workspace, port forwarding, command history, directory bookmarks, and the SFTP path bar |
| [Netcatty](https://github.com/binaricat/Netcatty) | 同步渠道和 Gist 配置交互参考 / Sync providers and Gist setup workflow |
| [FinalShell](https://www.hostbuf.com/) | 终端外观、连接分组和系统监控 / Terminal appearance, connection groups, and system monitoring |
| [PuTTYgen](https://www.chiark.greenend.org.uk/~sgtatham/putty/) | SSH 密钥工具界面布局 / SSH key tool layout |
| [Finallyshell](https://github.com/TooonyChen/finallyshell) | 传输列表和设置交互 / Transfer list and settings interactions |
| [Tabby](https://github.com/Eugeny/tabby) | 文件上传流程调研 / Research on file upload workflows |
| [IntelliJ IDEA](https://github.com/JetBrains/intellij-community) | 应用图标的拼接构图参考 / App icon composition reference |

## 内置第三方内容 / Bundled third-party material

- **终端配色 / Terminal color schemes** — 内置配色表从 [Ghostty](https://github.com/ghostty-org/ghostty) 的主题集合选取。每套主题的原始来源及许可证见 [配色清单](src/terminal/ghostty_themes.rs)。 / The bundled collection draws from Ghostty's theme catalog. The linked catalog records each theme's original source and license.
- **字体与字形 / Fonts and glyphs** — DejaVu Sans Mono、DejaVuSansM Nerd Font Mono、Cascadia Mono、IBM Plex Mono、JetBrains Mono NL 的上游版本、版权和许可文件见 [字体许可目录](assets/fonts/licenses/README.md)。 / The font notices record upstream versions, copyrights, and licenses.
- **GPUI** — wqshell includes a patched [gpui-pre 0.3.6](https://crates.io/crates/gpui-pre/0.3.6) under Apache-2.0. The [local patch notes](vendor/gpui-pre/WQSHELL-PATCH.md) describe the glyph outline changes.
- **russh-sftp** — wqshell includes a patched [russh-sftp 3.0.1](https://github.com/AspectUnk/russh-sftp) under Apache-2.0 to preserve ownership names from directory listings. The license is in [vendor/russh-sftp/LICENSE](vendor/russh-sftp/LICENSE).
- **Tree-sitter Nginx** — [Nginx configuration grammar](https://github.com/opa-oz/tree-sitter-nginx), licensed under [MIT](assets/licenses/tree-sitter-nginx-MIT.txt).

- **libgit2** — [GPL-2.0 with linking exception](assets/licenses/libgit2-GPL2-linking-exception.txt). Upstream source: [libgit2](https://github.com/libgit2/libgit2).
- **OpenSSL** — [Apache-2.0](assets/licenses/openssl-Apache-2.0.txt). Upstream source: [OpenSSL](https://github.com/openssl/openssl).


## Host operating system icons

The icons identify detected remote operating systems. Their respective owners retain their trademarks.

- **Ubuntu Circle of Friends** — © Canonical Ltd. GPL-3.0-or-later. Ubuntu is a registered trademark of Canonical Ltd. The host list and system overview use the original SVG from [Canonical artwork](https://assets.ubuntu.com/v1/ce518a18-CoF-2022_solid+O.svg). [Artwork licensing and provenance](https://commons.wikimedia.org/wiki/File:Ubuntu-logo-no-wordmark-solid-o-2022.svg) · [Canonical trademark policy](https://canonical.com/legal/intellectual-property-policy).
- **Debian Open Use Logo** — © 1999 Software in the Public Interest, Inc. Used under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). The SVG whitespace was normalized and the PNG was rasterized and scaled from the [official label-free logo](https://www.debian.org/logos/).
- **Tux** — Artwork by Larry Ewing (lewing@isc.tamu.edu) and The GIMP. [Original artwork](https://commons.wikimedia.org/wiki/File:Tux.png) · [Linux kernel FAQ and usage terms](https://kernel.org/faq.html#can-i-use-the-word-linux-or-the-tux-logo).

- **Additional system marks** — The bundled distribution and platform SVGs are from [Simple Icons](https://simpleicons.org/) (CC0-1.0), as collected by [ShellRS](https://github.com/since2006/shell-rs). The four-pane Windows symbol is from ShellRS under GPL-3.0. The marks identify remote systems.
