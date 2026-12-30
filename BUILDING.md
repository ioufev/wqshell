# 编译、打包与平台支持

## 平台状态

| 平台 | Rust 目标 | 当前验证范围 | 发布产物 |
| --- | --- | --- | --- |
| macOS Apple Silicon | `aarch64-apple-darwin` | 发布构建、打包和签名已验证 | `dist/dev/wqshell-macos-arm64.zip` |
| macOS Intel | `x86_64-apple-darwin` | 已验证交叉构建、打包和临时签名，Intel 实机待验证 | `dist/dev/wqshell-macos-x86_64.zip` |
| Windows x64 | `x86_64-pc-windows-msvc` | 已验证交叉编译及 ZIP 完整性，Windows 实机升级待验证 | `wqshell.exe`，可制成 ZIP |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | 引入同步依赖前在 Debian 13 ARM64 容器中通过 `cargo check`，当前版本和桌面运行待验证 | ELF 可执行文件，可制成 `.tar.gz` |
| Linux x64 | `x86_64-unknown-linux-gnu` | 依赖解析通过，原生编译和运行待验证 | ELF 可执行文件，可制成 `.tar.gz` |

示例以仓库根目录为起点，保留 `Cargo.lock`，使用 `--locked` 构建。macOS 构建机可通过显式选择目标生成两种架构的应用包。Windows 和 Linux 以下演示原生构建。可用 `rustc -Vv` 检查当前工具链。

wqshell 当前自带 macOS 应用包脚本。Windows 和 Linux 的步骤生成便携压缩包。Linux ARM64 验证命令为 `cargo check --locked --bin wqshell`，使用 Debian 13 ARM64 和 Rust 1.99.1。

## macOS

在 macOS 15 或更新版本的构建机上准备 Xcode Command Line Tools 和 Rust。以同一台 Mac 构建 Apple Silicon 和 Intel 包时，安装这两个 Rust 目标即可分别执行脚本。构建机要求见上游安装指南。 [GPUI Kit 1.0.0 安装指南](https://gpui-kit.com/versions/v1.0.0/docs/installation/)

```sh
xcode-select --install
xcode-select -p
rustup target add aarch64-apple-darwin x86_64-apple-darwin
./scripts/package-macos.sh arm64
./scripts/package-macos.sh x86_64
```

省略参数时，脚本使用 `uname -m` 返回的架构。原始可执行文件在 `target/<Rust 目标>/release/wqshell`，应用包和 ZIP 按架构分别保存。

| 架构 | 应用包 | ZIP |
| --- | --- | --- |
| Apple Silicon | `dist/dev/wqshell-macos-arm64/wqshell.app` | `dist/dev/wqshell-macos-arm64.zip` |
| Intel | `dist/dev/wqshell-macos-x86_64/wqshell.app` | `dist/dev/wqshell-macos-x86_64.zip` |

脚本根据 `Info.plist` 声明设定构建的最低 macOS 版本（当前为 11.0），核对二进制架构和最低系统版本，并做临时签名和签名检查。声明版本上的实际运行仍需验证。在对应机器上打开应用前，可执行以下检查（将 `arm64` 换成相应架构）。

```sh
codesign --verify --deep --strict dist/dev/wqshell-macos-arm64/wqshell.app
unzip -t dist/dev/wqshell-macos-arm64.zip
open dist/dev/wqshell-macos-arm64/wqshell.app
```

可用 `WQSHELL_BUNDLE_ID=com.example.wqshell ./scripts/package-macos.sh arm64` 指定 Bundle ID。

公开分发需另行完成 Developer ID 签名与 Apple 公证。

## Windows x64

使用 Windows 10 或更新版本。安装 Visual Studio 2022 Build Tools，选择「使用 C++ 的桌面开发」工作负载，包含 MSVC 和 Windows SDK。安装 CMake 并将其加入 `PATH`。在 Visual Studio Developer PowerShell 中确认 `where.exe link` 和 `cmake --version` 可用。 [GPUI Kit 1.0.0 Windows 工具链脚本](https://github.com/longbridge/gpui-kit/blob/v1.0.0/script/install-window.ps1)

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc build --release --locked --bin wqshell
.\target\release\wqshell.exe
```

启动检查完成并关闭程序后，生成 ZIP：

```powershell
New-Item -ItemType Directory -Force dist/dev | Out-Null
Compress-Archive -Path .\target\release\wqshell.exe -DestinationPath .\dist\dev\wqshell-windows-x64.zip -Force
```

在 macOS 上已配置 `cargo-xwin` 时，可运行 `bash scripts/package-windows.sh` 交叉构建同名 ZIP。

分发前在干净 Windows 环境中解压并启动，检查 VC++ 运行库等系统依赖。使用 SSH Agent 时需要运行 Windows OpenSSH Authentication Agent 服务。打包上传和打包下载需要 `Get-Command tar.exe` 能找到本机的 `tar.exe`。

## Linux

以下依赖列表面向 Ubuntu 24.04，并参考锁定版本的上游构建脚本。其他发行版请安装对应开发包。运行 GUI 需要 Wayland 或 X11 桌面会话及可用的 Vulkan 驱动。 [GPUI Kit 1.0.0 Linux 依赖脚本](https://github.com/longbridge/gpui-kit/blob/v1.0.0/script/install-linux.sh)

```sh
sudo apt update
sudo apt install build-essential clang pkg-config libfontconfig-dev libwayland-dev \
  libwebkit2gtk-4.1-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libssl-dev libzstd-dev vulkan-validationlayers libvulkan1 tar
cargo build --release --locked --bin wqshell
./target/release/wqshell
```

启动检查完成并关闭程序后，按当前架构生成便携包：

```sh
arch=$(uname -m)
package="wqshell-linux-${arch}"
stage=$(mktemp -d)
install -Dm755 target/release/wqshell "${stage}/wqshell"
mkdir -p dist
tar -C "$stage" -czf "dist/${package}.tar.gz" wqshell
ldd "${stage}/wqshell"
rm "${stage}/wqshell"
rmdir "$stage"
```

请在计划支持的发行版上检查动态库和 GUI。Linux 包仍依赖目标系统的 glibc、桌面库及 GPU 驱动，选择构建系统时应考虑目标发行版的库版本。

## 验证清单

- 在各目标系统运行 `cargo test --workspace --locked`，记录跳过的用例。
- 从最终产物启动并检查窗口、字体、键盘快捷键、剪贴板和文件选择器。
- 使用测试服务器验证 SSH 登录、SFTP 上传下载、端口转发及打包上传下载。系统监控还取决于远端操作系统和可用命令。
- 按目标系统和架构分别保存产物。主机数据和本地凭据由 wqshell 在用户数据目录管理。


## 内置许可证与致谢

Windows ZIP 解压后只有 `wqshell.exe`，macOS ZIP 解压后只有 `wqshell.app`。
「设置 → 关于 → 开源许可证」可以离线查看并复制项目、字体和图标的相关声明。
发布版的 Rust 依赖声明根据 `Cargo.lock` 生成并内置。更新依赖后运行
`python3 scripts/update-dependency-notices.py` 刷新清单，核对脚本报告的缺项和上游补充声明。

在下载页同时提供该版本的对应源码（含依赖所需的源码和修改）与构建脚本，
并遵守所用许可证关于二进制分发的其他条款。

## CLI 与 MCP

桌面和命令行共用一个可执行文件。直接启动 `wqshell` 打开桌面，带参数执行时进入命令行。macOS 应用包内的路径为 `wqshell.app/Contents/MacOS/wqshell`，Windows 使用 `wqshell.exe`。

```sh
wqshell --help
wqshell inspect "测试机" uptime
wqshell inspect "测试机" logs nginx.service
```

`inspect` 按已保存的主机名称精确匹配。遇到同名请先在桌面版中区分。诊断支持 `disk`、`memory`、`uptime`、`service` 和 `logs`。后两项需指定 systemd 单元。命令使用当前系统用户保存的连接配置、凭据和主机指纹记录。首次遇到未知指纹时，请用桌面版核对。

将支持本地 stdio MCP 的客户端配置为启动同一个可执行文件。示例中的路径需替换为实际绝对路径。已配置客户端可按名称读取该系统用户保存的主机的诊断数据。

```json
{
  "mcpServers": {
    "wqshell": {
      "command": "/Applications/wqshell.app/Contents/MacOS/wqshell",
      "args": ["mcp", "stdio"]
    }
  }
}
```

MCP 工具 `inspect_host` 与 CLI 共用诊断实现，接收 `host`、`operation` 以及查询服务或日志时的 `unit`，返回标准输出、标准错误、退出码及截断标记。MCP 通过标准输入输出通信，支持 2025-11-25 及兼容的旧版握手。

## 连接同步

在「设置 → 同步」先设置一次同步密码，再选择同步位置。切换存储渠道时沿用已保存的同步密码。先在一台电脑同步，再在其他电脑填写相同的位置和同步密码。同步覆盖主机、分组、远程目录书签和端口转发规则。SSH 认证绑定和转发启用状态由每台设备管理。新同步来的连接，以及远端修改了连接参数的连接，需要在本机重新选择登录方式。同步密码至少 12 个字符，和后端访问凭据一起保存在本机加密密码库。

成功同步后，存储地址、账号和最近同步时间保存在本机的 `sync/profiles.sqlite3`，各来源在本地 SQLite 中保存独立的加密合并基线。点击「已保存的存储位置」中的「使用」只切换来源，从右上角云图标点击「立即同步」才会同步当前主机和分组。「断开此设备」保留配置和授权。「忘记配置」移除该来源的本机配置及凭据，保留云端数据和共用的同步密码。旧版的 `location.json` 会在首次读取时迁移到 SQLite。

本地反复打包时，可在项目根目录的 `.cargo/config.toml` 中持久设置公开的客户端 ID。该文件已由 Git 忽略。不要在这里填写令牌或客户端密钥。

```toml
[env]
WQSHELL_GITHUB_CLIENT_ID = "你的 GitHub OAuth Client ID"
WQSHELL_GOOGLE_CLIENT_ID = "你的 Google Desktop OAuth Client ID"
```

- **GitHub Gist**：点击「使用 GitHub 授权」，将显示的验证码输入 GitHub。创建同步会自动创建 Secret Gist，加入同步时会查找该账号下唯一匹配的私有 wqshell Gist。已有连接继续使用保存的 Gist。发行构建需配置自己注册的 GitHub OAuth App，开启 Device Flow，并在构建前设置公开的客户端 ID（`WQSHELL_GITHUB_CLIENT_ID`）。开发版也可在启动程序前设置同名环境变量。无需把客户端密钥放进应用。
  如果 Gist 拉取需要本地 HTTP 代理，可在 PowerShell 中先设置 `$env:HTTPS_PROXY = "http://127.0.0.1:7890"`，再从同一窗口启动 `.\wqshell.exe`。端口以代理工具的 HTTP 或混合端口为准。Gist 的 Git 拉取和推送也读取 Git 的 `http.proxy`。
- **Google Drive**：通过浏览器授权，使用 `drive.appdata` 范围。发行构建配置 `WQSHELL_GOOGLE_CLIENT_ID`，使用启用了 Drive API 的 Google Desktop OAuth 客户端。如果该客户端要求交换参数，再配置 `WQSHELL_GOOGLE_DESKTOP_CLIENT_SECRET`。仅使用桌面客户端的此参数。
- **WebDAV**：新配置默认推荐坚果云，预填服务器地址，使用账号邮箱和第三方应用密码。其他 WebDAV 服务可填写已存在的 HTTPS 文件夹和对应凭据。 [生成坚果云应用密码](https://help.jianguoyun.com/?p=2064)
- **S3**：输入路径式 HTTPS 地址，例如 `https://s3.example.com/my-bucket/wqshell/`，然后填写区域和密钥。同步凭据需要该前缀的列出、获取和写入权限。

GitHub Gist、WebDAV（含坚果云）、S3 和 Google Drive 统一使用 `wqshell-sync.json`。版本号、更新时间和加密参数可见，`payload` 为经过 Base64 编码的密文。请先升级所有设备。首次成功同步会将旧版单文件中的 Git 历史转换为版本 2 的最新快照。旧客户端无法读取新版文件。无共同基线时会合并两端记录，无法自动判断缺失项是否曾被删除。

wqshell 使用 Argon2id 派生密钥并用 AES-256-GCM 加密快照。每个来源的最新同步基线与本地配置在同一 SQLite 事务中更新。合并结果与远端快照一致时无需上传。旧版本地 Git 仓库和云服务自身的文件版本不会被清除。首次引入同步后，Windows 原生编译还需要 Perl 和 NASM，以便构建静态链接的 OpenSSL。

## 官网与使用文档

网站使用独立的 Node.js 工具链（建议 Node 22.18 以上），不参与 Rust 客户端打包。在仓库根目录运行以下命令。

```sh
cd site
npm ci
npm run dev
```

打开 [本地预览](http://127.0.0.1:5173/wqshell/)。开发服务器仅为下载页提供仓库根目录 `dist/` 下约定的三种 ZIP，需要提前打包。执行 `npm run build` 生成 `site/.vitepress/dist/`，正式站只链接 GitHub Releases。

### GitHub Pages 自动部署

站点按项目路径 [ioufev.github.io/wqshell/](https://ioufev.github.io/wqshell/) 构建。部署前在仓库 Settings → Pages → Build and deployment → Source 选择 **GitHub Actions**，并确认仓库允许运行 Actions。若配置了 github-pages 环境审批，发布时还需在 Actions 中批准。

在 `site/` 下使用 Node.js 22 运行 `npm ci` 和 `npm run check`。检查会重新构建站点，核对首页、下载页、文档入口、404 页面、站内链接及静态资源路径，并确认下载页指向 GitHub Releases。

| 触发方式 | WqShell website 工作流行为 |
| --- | --- |
| 向 main 提交拉取请求，涉及 site/ 或工作流自身 | 仅构建和检查 |
| 推送到 main，涉及上述路径 | 检查通过后发布 |
| 在 Actions → WqShell website → Run workflow 选择 main | 手动重新构建并发布 |
| 手动选择其他分支 | 仅构建和检查 |

发布任务只上传 `site/.vitepress/dist/`。首次部署后，从 Actions 的 deployment 链接打开站点，检查文档页刷新、搜索和下载入口。若发布失败，先查看 build 或 deploy 的日志。回退网站时可在 main 上还原相关改动，再由工作流重新构建。

### 文档语言

简体中文是根语言。中文导航和侧栏维护在 `site/.vitepress/locales/zh-CN.ts`。英文内容就绪时，添加 `site/en/` 及 `en.ts`，在 `config.mts` 的 locales 中注册 en，导航和侧栏链接使用 /en/ 前缀。其他语言沿用相同约定。桌面端翻译单独维护在 `locales/app.yml`，文档中的按钮名称应与对应语言的客户端一致。

## 本地打包与校验

在已配置两个 macOS 编译目标和 cargo-xwin 的 Mac 上，从仓库根目录运行：

```sh
bash scripts/package-all.sh
```

本地默认构建 Git 开发版，三个 ZIP、VERSION 和 SHA256SUMS 位于 `dist/dev/`。开发包不会改写正式更新清单。正式打包使用 `bash scripts/package-all.sh --release`，详见[发布规则](docs/releasing.md)。

macOS 包使用临时签名，未公证。Windows 当前提供未签名的便携程序。打包不会上传文件或创建 Release。官网下载页从 GitHub Releases 读取已公开的正式版和预览版，按固定的 ZIP 文件名匹配安装包。

## 可选的手动云端打包

在 Actions → WqShell packages → Run workflow 选择分支后手动启动。普通推送和版本标签均不会触发应用打包。该工作流只有仓库读取权限，不创建或发布 Release。官网 Pages 使用独立的工作流。

macOS 在 Intel 构建机上分别编译 arm64 和 x86_64，Windows 在 windows-2022 上运行 PowerShell 7 脚本 `scripts/package-windows.ps1`。从运行页面的 Artifacts 下载 verified-packages，保留 7 天。分发前请另行确认 tests 任务通过。

若手动构建需要云同步授权，在 Settings → Secrets and variables → Actions → Variables 中配置 `WQSHELL_GITHUB_CLIENT_ID` 和 `WQSHELL_GOOGLE_CLIENT_ID`。仓库不包含本机 .cargo/config.toml。若 Google 桌面 OAuth 客户端需要额外参数，可使用 Actions Secret `WQSHELL_GOOGLE_DESKTOP_CLIENT_SECRET`。编译进客户端的值可被提取，请勿使用服务端密钥。

### 本地更新包与双语日志

以根目录 `Cargo.toml` 的包版本为准。在 `changelog/<版本>/` 下维护 `zh-CN.md` 和 `en.md`，两份都需要。应用构建时按版本倒序内置日志。发布前将两份 Markdown 分别引入 `site/changelog.md` 和 `site/en/changelog.md`，在 site 目录运行 `npm run check`。

维护者在 macOS 上执行 `bash scripts/package-all.sh --release`。脚本使用本机的 `~/.wqshell-signing/update.key` 或环境变量 `WQSHELL_UPDATE_KEY` 指定的文件。密钥为 32 字节 Ed25519 私钥，权限设为 600。请加密离线备份。仓库中仅保存 `assets/update.pub`。更换公钥前必须规划旧客户端的信任迁移。普通开发者可直接运行默认打包脚本，无需私钥。

打包脚本只写入本地。每次改变任一 ZIP 后，需要保证三包来自同一版本，再运行 `python3 scripts/release.py sign`。正式发布时，按以下约定手工准备 GitHub Release。

- 标签为 `v<版本>`，正文来自 `dist/RELEASE_NOTES.md`。预发布版使用相应的 SemVer 后缀并标记为预发布。
- 附件包括三个原名 ZIP、`SHA256SUMS`、`latest.json` 和原始 64 字节签名 `latest.json.sig`。不要手工改写清单或重新压缩。如果尚未备齐文件，保持草稿。
- 官网和客户端检查最近 100 条发布记录，跳过草稿和附件不全的版本，按语义版本号选择最高版本。正式版使用 vX.Y.Z，预发布版仅支持 -alpha.N、-beta.N、-rc.N，且 GitHub 的预发布标记必须匹配。官网分别展示两个通道，客户端开启预发布后同时考虑两个通道，只提示比已安装版本新的版本。检查签名后按当前架构下载对应 ZIP。签名只适用于应用更新流程，macOS 公证与 Windows 代码签名需另行办理。

Windows 打包脚本先构建独立更新程序，再将其嵌入主程序。ZIP 只分发 `wqshell.exe`。请将它解压到可写目录并保留文件名。选择立即重启时，更新程序等待旧进程退出，替换后等待新窗口确认启动，启动失败则尝试恢复原文件。选择退出时安装后，最小化到托盘不会触发安装。正常退出时只替换，下次成功启动后清理备份。

本地跨版本演练使用独立目录和临时签名密钥，保持正式版公钥不变。当前版放在 `dist/`，下一版目录包含独立的 `assets/update.pub` 和 `dist/`。设置 `WQSHELL_RELEASE=1`、`WQSHELL_TEST_BUILD`（下一版目录），在 Windows 另指定 `WQSHELL_UPDATER_EXE`（打包时嵌入的辅助程序），运行 `cargo test --locked -p wqshell --lib packaged_exit_upgrade -- --ignored --nocapture`。

在 macOS 和 Windows x64 分别执行 `cargo test --locked --lib update::`。Windows 测试需要可用的 rustc 和 MSVC 链接器。两端测试使用临时密钥、回环 HTTP 服务和独立测试程序（macOS 临时签名），覆盖校验、应用替换、启动确认与回滚，不读写已安装的 WqShell。更新失败时可在安装目录下的 `.wqshell-update-*/error.log` 查看安装错误。若自动恢复失败，请退出程序并检查该目录中的 `previous` 备份。macOS 在同一文件系统原子交换应用包，Windows 在保留旧程序副本后替换目标。若安装中断，成功启动新版本后会核对签名和版本，再清理相应的临时目录。

### 0.1.0 发布前复查

在 macOS 安装 Xcode 命令行工具、Perl、Make 和 Rust 工具链。两个 Mac 目标均使用 Cargo.lock 中的 openssl-src 源码，在 target 下按架构构建静态库，使用固定安装前缀。脚本不会把库安装到系统目录。首次执行需要较长时间。Windows 交叉编译沿用 cargo-xwin。

1. 执行 `cargo test --locked --workspace --no-fail-fast`、`cargo clippy --locked --workspace --all-targets` 和 `python3 scripts/release_test.py`，检查 SSH 私钥、Gist 代理、更新回滚和混装拒绝测试。
2. 使用 `cargo audit` 检查依赖，使用 `gitleaks git . --log-opts=HEAD --redact` 扫描当前分支历史。先核对未维护依赖及其来源，再决定是否替换。不要将包含匹配原文的报告提交到仓库。
3. 在 site 目录运行 `npm run check`。仓库根目录执行 `bash scripts/package-all.sh --release`。打包检查会拒绝版本、公钥、架构不一致的程序，检查本机路径和额外文件，并在签名前重新解压验证两个 macOS 应用。
4. 实机检查 Windows 文件占用、取消下载和重启回滚，检查 Intel Mac 启动与 SSH 登录。若任何步骤失败，先停止分发，修正后重新打包并核对签名。
