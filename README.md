# rssh

**原生 SSH 客户端 / Native SSH Client**

rssh 是一个使用 Rust、GPUI 和 gpui-kit 构建的桌面 SSH 客户端。当前版本已实现主机管理、终端、SFTP、端口转发、跳板机、共享凭据和 OpenSSH 配置导入，可作为日常自用版本运行。

## 功能 / Features

- 主机与分组管理，支持新建、编辑、删除、折叠和搜索
- 浏览器式多 Shell 标签，顶部切换会话，底部工具标签按主机同步刷新
- 远程文件管理，支持目录树、文件列表、上传、下载、新建目录和删除
- 本地 `-L` 与远程 `-R` 端口转发
- 单跳板机链连接，并在连接前检测循环引用
- 密码、私钥文件、SSH agent 和共享凭据
- 从 `~/.ssh/config` 导入主机，支持 `HostName`、`User`、`Port`、`IdentityFile`、`ProxyJump` 和 `Include`
- macOS `.app` 打包与应用图标
- 简体中文与英文界面，支持跟随系统、应用内即时切换和持久化选择
- 跟随系统、浅色和深色外观，默认终端始终使用深色背景以保持清晰对比
- FinallyShell 风格双栏设置、220 套内置终端配色、本机 Ghostty 主题加载、搜索、实时预览与一键恢复默认
- 分层侧栏、工具栏与文件列表，强化面板边界和监控信息卡片
- 系统资源监控、系统信息预览与可排序进程表

## 环境要求 / Requirements

- macOS 11.0 或更高版本
- 当前稳定版 Rust，验证环境为 Rust 1.99.1
- macOS 构建工具链（Xcode Command Line Tools）

当前已在 Apple Silicon macOS 上验证。Windows 和 Linux 尚未验证。

## 构建与运行 / Build & Run

在仓库根目录执行：

```bash
cargo run --locked
```

发布构建：

```bash
cargo build --release --locked --bin rssh
```

可执行文件位于 `target/release/rssh`。

## 界面语言 / Language

应用启动时默认跟随系统语言：简体中文系统显示中文，英文系统显示英文；无法识别的系统语言默认使用简体中文。也可以在 **Settings → General → Interface language** 中选择 **Follow system**、**English** 或 **简体中文**，界面会立即切换并自动保存，重启后继续生效。

`RSSH_LANGUAGE` 环境变量优先于已保存的语言选择，仅用于强制指定本次启动的界面语言：

```bash
RSSH_LANGUAGE=zh-CN cargo run --locked
RSSH_LANGUAGE=en cargo run --locked
```

## 外观与终端配色 / Appearance & Terminal Colors

点击主机面板右上角的齿轮按钮打开 **Settings**。左侧 **General** 可设置界面语言，并选择 **Follow system**、**Light** 或 **Dark** 外观；跟随系统模式会随桌面外观变化。默认 `FinalShell` 终端配色使用深蓝渐变背景和 Tomorrow Night 基础色，并在浅色界面中保持命令区清晰独立。左侧 **Terminal → Color scheme** 提供 220 套内置配色，包含 Ghostty 目录中允许随 GPL-3.0 应用分发的主题，支持搜索、ANSI 实时预览、恢复默认，并立即应用到所有已打开的终端及之后的新连接。

应用还会自动读取本机 Ghostty 主题目录（`~/.config/ghostty/themes`、macOS 的 `~/Library/Application Support/com.mitchellh.ghostty/themes`，以及 Windows 的 `%LOCALAPPDATA%/ghostty/themes`）。把标准 Ghostty 主题文件放入这些目录后，重新打开设置即可在配色列表中搜索并使用；无法确认再分发许可的主题不会内置，但可由用户自行安装。

主机区标题栏只保留 **Settings** 和 **New host** 两个图标。右键“主机”标题，可继续使用新建主机、新建分组、导入 `~/.ssh/config`、共享凭据和设置入口。

外观与配色保存在应用数据目录的 `settings.toml`，例如：

```toml
language = "zh-CN"
appearance = "dark"
terminal_scheme = "finallyshell"
```

该文件只保存非敏感界面设置，不保存密码、私钥口令或凭据内容。

## 打包 macOS 应用 / Package for macOS

```bash
./scripts/package-macos.sh
open dist/rssh.app
```

脚本会：

1. 使用 `--release --locked` 构建；
2. 组装 `Contents/MacOS`、`Contents/Resources` 和 `Info.plist`；
3. 从 `assets/icon.icns` 安装应用图标；
4. 从根 `Cargo.toml` 读取版本号；
5. 进行本地 ad-hoc 签名并验证 bundle。

默认 Bundle ID 为 `local.rssh.desktop`，可通过环境变量覆盖：

```bash
RSSH_BUNDLE_ID=com.example.rssh ./scripts/package-macos.sh
```

`dist/` 已加入 `.gitignore`，不会提交生成的应用程序。

> 脚本只做 ad-hoc 签名，不包含 Apple Developer ID 签名或公证。若要公开分发，需要配置自己的开发者证书、entitlements 和 notarization 流程。

## 使用说明 / Usage

### 主机

点击 **新建主机（New host）** 创建主机。名称和地址必填，端口范围为 1–65535。

登录方式支持：

- **Password**：密码加密保存到应用自己的密码库
- **No password (agent / default keys)**：先尝试 SSH agent，再尝试 `~/.ssh` 下的默认私钥
- **Private key file**：使用指定私钥，可选 passphrase
- **Shared credential**：引用凭据管理中的共享凭据

双击主机打开终端，连接成功后会自动打开远程文件面板。顶部标签栏只显示 Shell；切换 Shell 时，右下方的 Files 等工具标签会切换到该主机；关闭 Shell 会同时关闭其工具标签。右键菜单可连接、浏览文件、编辑或删除。

### 分组与搜索

- **New group** 创建顶层分组
- 分组右键菜单可创建子分组、重命名或删除
- 搜索框按名称、地址或用户名过滤，忽略大小写
- 清空搜索后恢复分组树

### 共享凭据

点击主机面板中的凭据按钮打开 **Shared credentials**。支持密码、私钥文件和 SSH agent 三种类型。

- 编辑时密钥留空表示保留原值
- 切换凭据类型会清理另一种类型的加密密码库条目
- 删除前会列出引用该凭据的主机；删除后主机引用保留，需重新分配登录方式

### 导入 SSH 配置

点击主机面板中的导入按钮，从 `~/.ssh/config` 生成可勾选的预览列表。

- 默认选中可导入项
- 按 `address + port + username` 去重，重复项不可勾选
- `IdentityFile` 映射为私钥登录，并展开 `~`
- `ProxyJump` 映射到名称或地址匹配的已保存主机
- 自引用和循环跳板关系会被跳过

当前解析器是可导入子集：跳过通配符和 `Match` 块，不应用全局默认值；多个 `IdentityFile` 只取第一个，多跳 `ProxyJump` 只映射第一跳，不支持 `%d`、`%h`、`%r` 等 token。

### SFTP

右键主机并选择 **Browse files** 打开 SFTP 标签页，或在终端连接成功后自动打开。文件区域采用 FinallyShell 风格的远程目录树与文件列表，不再显示本地目录；上传通过系统文件选择器选择本地文件，下载通过系统保存对话框选择目标位置。文件与空白区域均提供右键菜单，可新建文件夹、上传、刷新、重命名、下载和删除；重命名与删除确认使用弹窗。

右侧下方固定显示 **文件、传输、隧道、进程、网络、命令** 六个标签，每台主机记住上次选择的标签。传输页显示实时进度与最近 50 条历史；隧道页管理端口转发规则；进程与网络页通过 SSH 执行远程查询；命令页可在独立通道运行命令而不干扰当前终端。

### 系统监控与进程

左侧上方展示远程主机 IP、CPU、内存、磁盘、网络速率和内存占用最高的进程。IP 旁可一键复制；点击 **System information** 会先弹窗展示主机名、IP、操作系统、硬件型号、CPU、内存、架构、运行时间和负载，确认内容后再点击复制图标，点击 Done 关闭。左侧监控与主机列表之间可拖动调整高度；监控内容较多时可滚动查看。

右下角 **进程** 页以表格展示 PID、用户、内存、CPU 和命令，点击列头可按该列排序，再次点击切换升序/降序，默认按内存从高到低排列。文件工具栏使用图标按钮，悬停可查看上传、下载、新建文件夹、重命名和删除提示。

### 端口转发与跳板机

在主机详情页点击 **Port forwarding** 添加规则：

- **Local (-L)**：本机监听并转发到服务器可访问的目标
- **Remote (-R)**：服务器监听并转发回本机可访问的目标

规则在终端下一次连接时生效。跳板机在主机编辑对话框的 **Jump host** 中选择；直接连接使用默认项。

## 数据与安全 / Data & Security

macOS 数据目录：

```text
~/Library/Application Support/rssh/hosts.db
~/Library/Application Support/rssh/secrets.vault
~/Library/Application Support/rssh/vault.key
~/Library/Application Support/rssh/settings.toml
```

其他平台使用 `dirs::data_dir()` 对应的 `rssh` 目录。

- 主机、分组、凭据和转发规则保存在 SQLite
- 密码与私钥 passphrase 使用 AES-256-GCM 加密后保存到独立的 `secrets.vault`
- `vault.key` 保存随机生成的 256 位密钥，通过 Argon2id 派生实际加密密钥；Unix 下文件权限为 `0600`
- 不读取 macOS 钥匙串、Windows 凭据管理器或 Linux Secret Service，也不会请求系统授权
- 备份时必须同时保留 `secrets.vault` 和 `vault.key`，并将两者分开存放；密钥丢失后密码无法恢复
- 旧版本已保存在系统钥匙串中的密码不会自动导入，也不会被删除；切换后需重新保存一次
- 独立密钥文件方案不能防御已经控制当前用户账户的恶意软件；这类程序可以读取密钥文件
- 数据库不保存密码或 passphrase
- SSH 主机密钥使用 TOFU：首次连接自动记录到 `~/.ssh/known_hosts`
- 已信任主机的密钥发生变化时始终拒绝连接
- `~/.ssh/config` 不包含密码，导入后仍需配置共享凭据或主机密码

## 项目结构 / Project Layout

```text
src/
  workspace.rs          连接编排、标签页与主机详情
  host_panel.rs         主机树、分组与搜索
  host_dialog.rs        主机新建/编辑
  credential_dialog.rs  共享凭据管理
  import_dialog.rs      SSH 配置导入
  forward_dialog.rs     端口转发规则
  sftp.rs               SFTP 双栏界面
  terminal/             终端仿真、绘制与输入

crates/
  rssh-hosts/           模型、SQLite、独立加密密码库、SSH 配置解析
  rssh-ssh/             russh 连接、认证、PTY、跳板与转发
  rssh-sftp/            russh-sftp 会话与文件操作

assets/                 应用图标源文件与 icon.icns
packaging/macos/         Info.plist
scripts/                 macOS 打包脚本
tests/                  GPUI 与纯逻辑集成测试
```

## 测试 / Tests

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

自动测试覆盖加密存储、密文篡改检测、密钥文件丢失、SSH 配置解析、跳板循环、转发规则、终端逻辑和主要 GPUI 交互。可单独运行密码库测试：

```bash
cargo test -p rssh-hosts secrets::tests
```

`crates/rssh-ssh/examples/` 和 `crates/rssh-sftp/examples/` 包含需要本地测试 SSH 服务器的手工冒烟用例，不会由 `cargo test` 自动执行。

## 当前状态 / Status

阶段 1–6 的功能、阶段 7 的简体中文支持、应用内中英文切换、外观设置和终端配色方案已完成。当前适合自用和继续迭代；自动重连、known_hosts 管理界面与正式公证分发尚未实现。

## 许可 / License

- 根应用 `rssh`：GPL-3.0-only
- `rssh-hosts`、`rssh-ssh`、`rssh-sftp`：MIT
- 内置 Ghostty 配色数据：各主题保留原始许可与来源，完整清单见 `src/terminal/ghostty_themes.rs`

依赖项遵循各自许可证。
