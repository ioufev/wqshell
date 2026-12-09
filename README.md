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

## 平台支持与构建 / Platform Support & Build

Apple Silicon macOS 已验证编译与打包，Linux ARM64 已通过编译检查。各平台的验证范围、依赖与产物步骤参见 [编译、打包与平台支持](BUILDING.md)。

安装目标平台的构建依赖后，在仓库根目录运行：

```sh
cargo run --locked --bin rssh
cargo build --release --locked --bin rssh
```

## 界面语言 / Language

应用启动时默认跟随系统语言：简体中文系统显示中文，英文系统显示英文；无法识别的系统语言默认使用简体中文。也可以在 **Settings → General → Interface language** 中选择 **Follow system**、**English** 或 **简体中文**，界面会立即切换并自动保存，重启后继续生效。

`RSSH_LANGUAGE` 环境变量优先于已保存的语言选择，仅用于强制指定本次启动的界面语言：

```bash
RSSH_LANGUAGE=zh-CN cargo run --locked
RSSH_LANGUAGE=en cargo run --locked
```

## 外观与终端配色 / Appearance & Terminal Colors

点击主机面板右上角的齿轮按钮打开 **Settings**。左侧 **General** 可设置界面语言，并选择 **Follow system**、**Light** 或 **Dark** 外观；跟随系统模式会随桌面外观变化。默认 `FinalShell` 终端配色使用深蓝渐变背景和 Tomorrow Night 基础色，并在浅色界面中保持命令区清晰独立。在 **设置 → 常规 → 强调色** 可选择蓝色或绿色，开关、复选框、焦点边框和选中项会一起更新。左侧 **Terminal → Color scheme** 提供 220 套内置配色，包含 Ghostty 目录中允许随 GPL-3.0 应用分发的主题，支持搜索、ANSI 实时预览、恢复默认，并立即应用到所有已打开的终端及之后的新连接。

应用还会自动读取本机 Ghostty 主题目录（`~/.config/ghostty/themes`、macOS 的 `~/Library/Application Support/com.mitchellh.ghostty/themes`，以及 Windows 的 `%LOCALAPPDATA%/ghostty/themes`）。把标准 Ghostty 主题文件放入这些目录后，重新打开设置即可在配色列表中搜索并使用；无法确认再分发许可的主题不会内置，但可由用户自行安装。

主机区标题栏只保留 **Settings** 和 **New host** 两个图标。右键“主机”标题，可继续使用新建主机、新建分组、导入 `~/.ssh/config`、共享凭据和设置入口。

外观与配色保存在应用数据目录的 `settings.toml`，例如：

```toml
language = "zh-CN"
appearance = "dark"
terminal_scheme = "finallyshell"
```

该文件只保存非敏感界面设置，不保存密码、私钥口令或凭据内容。

在 **设置 → 终端 → 字体** 可选择等宽主字体，并为汉字指定独立字体。默认使用自动字体回退。主字体决定终端网格，字号和行高由两种字体共用，中英混排可在设置页预览。

在 **设置 → 终端 → 背景图片** 可选择 PNG、JPEG 或 WebP。rssh 将图片副本保存在应用数据目录，并支持填满、完整显示、平铺以及独立的图片不透明度与文字亮度调节。设置页的预览和已打开的终端会即时更新。

## 使用说明 / Usage

### 主机

点击 **新建主机（New host）** 创建主机。名称和地址必填，端口范围为 1–65535。

登录方式支持：

- **Password**：密码加密保存到应用自己的密码库
- **No password (agent / default keys)**：先尝试 SSH agent，再尝试 `~/.ssh` 下的默认私钥
- **Private key file**：使用指定私钥，可选 passphrase
- **已保存的密钥：名称**：直接使用凭据管理中已保存的私钥及其口令
- **Shared credential**：引用凭据管理中的共享凭据

双击主机打开终端，连接成功后会自动打开远程文件面板。顶部标签栏只显示 Shell；切换 Shell 时，右下方会恢复该会话的工具标签、远程目录和滚动位置；关闭 Shell 会同时关闭该会话的文件面板。右键菜单可连接、浏览文件、编辑或删除。

右键主机可复制连接。右键「主机」标题可导出或导入 rssh 的 TOML 连接备份，备份包含主机、分组、跳板关联和转发规则。导入创建新记录。复制和备份均排除密码、私钥路径、口令与共享凭据引用，使用这些认证方式的主机需要重新配置登录。

在终端拖选文字后，浮动工具栏可复制到系统剪贴板，或粘贴到当前终端的 Shell 光标处。多行选区的换行会转成空格，按回车后才提交当前命令。

### 分组与搜索

- 主机列表右上角的「＋」和列表空白处的右键菜单都可新建主机或顶层分组
- 分组右键菜单可在该组内新建主机或子分组，也可重命名或删除分组
- 主机右键的「移动到分组」可选择目标分组或顶层，分组为可选项
- 搜索框按名称、地址或用户名过滤，忽略大小写
- 清空搜索后恢复分组树

### 分组批量操作

在主机列表右键单击分组，选择 **批量执行** 或 **批量上传文件**。默认选中分组和子分组的全部主机，可以全选、清空选择或逐台取消勾选。任务使用后台 SSH 连接和 SFTP，不打开终端标签。遇到新主机指纹时，先从普通连接核对并接受指纹。

批量上传支持文件和文件夹，可选创建远端目录或覆盖同名普通文件。批量执行可直接粘贴命令，例如 `df -h`。编辑框支持多行输入和展开查看。默认在各主机的 SSH 工作目录通过 `sh` 执行。需要运行已上传的脚本时，可以在执行选项里指定绝对路径，再输入 `sh ./deploy.sh`。

执行后逐台显示结果。可选的成功标志必须在标准输出中单独占一行，同时要求退出码为 0。断线或超时导致无法取得结果时会标为结果未知。输出详情分别显示标准输出和标准错误的前 64 KiB。

### 共享凭据

点击主机面板中的凭据按钮打开 **Shared credentials**。支持密码、私钥文件和 SSH agent 三种类型。

- 新建凭据并选择 **私钥文件** 后，可以打开独立的 SSH 密钥工具。密钥列表空白处的右键菜单也可打开它。
- 工具支持生成 Ed25519 或 RSA、载入已有私钥、复制公钥和查看 SHA-256 指纹。导出私钥时由用户指定保存位置，填写并确认口令时会加密保存。要用于连接，在凭据表单中选择该私钥文件。
- 编辑时密钥留空表示保留原值
- 切换凭据类型会清理另一种类型的加密密码库条目
- 仍有主机引用的凭据不能删除。界面会列出相关主机，需先更换这些主机的登录方式或凭据

### 导入 SSH 配置

点击主机面板中的导入按钮，从 `~/.ssh/config` 生成可勾选的预览列表。

- 默认选中可导入项
- 按 `address + port + username` 去重，重复项不可勾选
- `IdentityFile` 映射为私钥登录，并展开 `~`
- `ProxyJump` 映射到名称或地址匹配的已保存主机
- 自引用和循环跳板关系会被跳过

当前解析器是可导入子集：全局选项和带通配符、排除项的 `Host` 段按文件顺序生效，只为明确列出的主机别名生成导入项。`Match` 块会跳过。多个 `IdentityFile` 只取第一个，多跳 `ProxyJump` 只映射第一跳，不支持 `%d`、`%h`、`%r` 等 token。

### SFTP

在主机详情选择 **Browse files** 打开文件面板，终端连接成功后也会自动打开。文件区域包含远程目录树和文件列表。上传通过系统文件选择器进行，可在 **设置 → 传输** 中选择默认下载目录，或设置为每次询问保存位置。文件行右键可下载、编辑、复制文件路径、重命名和删除。目录行右键可打开、复制文件夹路径、重命名和删除。在列表空白处右键可在当前目录新建、上传和刷新，也可复制当前文件夹路径。

双击远程文本文件，或在右键菜单选择 **编辑**，可打开内置编辑器。编辑器支持最大 5 MiB 的 UTF-8 文本，保留原文件的 UTF-8 BOM 和统一的 CRLF 换行。保存前会比较远程文件的大小和修改时间，检测到变化时提示重新加载。

文件夹右键的 **打包下载** 将远程文件夹保存为本地 `.tar.gz`，并遵循下载目录设置。在列表空白处选择 **打包上传** 可将本地文件夹压缩成 `.tar.gz`，上传到当前远程目录。压缩在本机完成，打包下载需要本地临时空间；遇到远程符号链接或特殊文件会停止并提示。

右侧下方固定显示 **文件、传输、端口转发、进程、网络、命令** 六个标签，每个终端会话独立记住选中的工具标签。传输页显示实时进度与最近 50 条历史；端口转发页管理转发规则；进程与网络页通过 SSH 执行远程查询；命令页可在独立通道运行命令而不干扰当前终端。

命令页支持查看命令历史和管理快捷命令。点击已保存的快捷命令会立即在当前连接执行，并在命令页显示输出。终端光标、关键字高亮和键盘快捷键可在设置中调整。

文件工具栏的 **sudo** 可以把当前文件标签切换到远端 `root` 身份。它使用现有 SSH 登录连接单独开启 SFTP 通道，需要远端安装 OpenSSH 的 `sftp-server`，且登录用户拥有对应的 sudo 权限。需要密码时会单独提示，切换后点 **root** 可返回登录用户。此状态随会话结束而清除，终端和其他标签的身份各自独立。root 模式下的批量或目录上传通过 SFTP 逐项上传。

### 系统监控与进程

左侧上方展示远程主机 IP、CPU、内存、磁盘、网络速率和内存占用最高的进程。IP 旁可一键复制；点击 **System information** 会先弹窗展示主机名、IP、操作系统、硬件型号、CPU、内存、架构、运行时间和负载，确认内容后再点击复制图标，点击右上角的 × 关闭。左侧监控与主机列表之间可拖动调整高度；监控内容较多时可滚动查看。

右下角 **进程** 页以表格展示 PID、用户、内存、CPU 和命令，点击列头可按该列排序，再次点击切换升序/降序，默认按内存从高到低排列。文件工具栏使用图标按钮，悬停可查看上传、下载、新建文件夹、重命名和删除提示。

新建或编辑主机时，可在地址和端口下方使用 **Ping** 和 **测试 TCP 端口**，直接检测当前填写的地址和端口，无需保存。连接失败时可点击 **诊断连接**，查看地址解析、TCP 建连结果和上次 SSH 错误。通过跳板机连接时，本机探测针对第一跳。

### 端口转发与跳板机

在主机详情页点击 **Port forwarding** 添加规则：

- **Local (-L)**：本机监听并转发到服务器可访问的目标
- **Remote (-R)**：服务器监听并转发回本机可访问的目标
- **Dynamic (-D)**：在本机回环地址启动 SOCKS5 代理，通过 SSH 服务器访问应用指定的 TCP 目标。

规则在终端下一次连接时生效。跳板机在主机编辑对话框的 **Jump host** 中选择；直接连接使用默认项。

### 容器文件 / Container Files

SSH 会话右下方的「容器文件」用于查看运行中 Docker 容器的目录、只读预览 UTF-8 文本和下载单个文件（最大 1 MiB）。连接使用 SSH 登录用户当前的 Docker 上下文，并尝试发现该用户的标准 rootless Docker socket。两个实例均可访问且不同时，可在标签中选择实例。

将本地文件或文件夹拖到容器文件表格中，即可上传到路径栏显示的目录。同名普通文件确认后可替换，同名文件夹、符号链接和特殊文件会阻止上传。上传使用 SSH 登录用户当前可访问的 Docker 实例，需要容器内有 `sh`，本机有 `tar`。文件先在 SSH 宿主机临时存放，完整接收后由 Docker 写入容器。

当前目录浏览需要容器内有支持 `-printf` 的 `find`，文件读取需要支持 `-c` 的 `head`。宿主机需要 `docker`、`bash`、`head` 和 `base64`。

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
- SSH 主机密钥使用 `~/.ssh/known_hosts`。首次连接需核对 SHA-256 指纹并确认后才记录，已知密钥变化时阻止连接。命令行冒烟示例需预先信任测试主机。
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

阶段 1–6 的功能、阶段 7 的简体中文支持、应用内中英文切换、外观设置和终端配色方案已完成。当前适合自用和继续迭代；意外断线后自动尝试重连，仍可按 Enter 手动重连。known_hosts 管理界面与正式公证分发尚未实现。

### UDP 会话漫游 / UDP Session Roaming

暂缓接入 [tssh / tsshd](https://github.com/trzsz/tsshd)。现阶段优先完善普通 SSH 的断线提示和重连。AI 诊断使用短连接，当前需求可以通过普通 SSH 满足。

如果用户经常在休眠唤醒或切换网络后需要接回原来的交互式终端，再评估按主机启用的 UDP 模式。届时需验证远端可运行 `tsshd`、网络允许相应 UDP 端口，以及普通 SSH 重连和 SFTP 等既有功能的兼容性。

## 许可 / License

- 根应用 `rssh`：[GPL-3.0-only](LICENSE)
- `rssh-hosts`、`rssh-ssh`、`rssh-sftp`：MIT
- 内置 Ghostty 配色数据：各主题保留原始许可与来源，完整清单见 `src/terminal/ghostty_themes.rs`

依赖项遵循各自许可证。参考项目、内置字体及字形的来源见[致谢与来源 / Acknowledgments](ACKNOWLEDGMENTS.md)。
