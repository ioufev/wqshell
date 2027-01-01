# WqShell 正式版发布清单

每次发布复制一份到本地发布记录。只勾选已验证的项目，未测项写明原因。命令从项目根目录执行。详细参数见[发布与撤回](releasing.md)和[构建与升级演练](../BUILDING.md)。

| 记录项 | 本次填写 |
|---|---|
| 上一稳定版 → 目标版本 | v___ → v___ |
| 已测开发版、正式构建提交 | |
| macOS arm64 / Intel、Windows x64 实测结果 | |
| 双渠道 Release 链接、官网部署提交 | |
| 未验证项、已知问题、发布结论 | |

## P0 · 确认范围
- [ ] 核对 `git status -sb`、`git describe --tags --long` 和上版以来的提交。区分已测开发版与之后的新改动。
- [ ] 确认 GitHub、CNB 最新版和官网稳定版一致。目标版本通常递增第三位，未被使用或撤回。若已有草稿，先核实归属。
- [ ] 检查更新签名密钥、Git 推送权限、GitHub Release 授权和 CNB 个人令牌。只记录检查结果。

## P1 · 用户可见改动
- [ ] 更新根 Cargo.toml 与 Cargo.lock。核对应用、更新器及内嵌版本，开发包不改名冒充正式包。
- [ ] 新增 changelog/X.Y.Z/zh-CN.md 和 en.md，分别引用到 site/changelog.md、site/en/changelog.md。写清入口、使用条件、兼容性和已知限制。
- [ ] 按需同步中英文使用文档、截图、README、隐私说明、开源许可证。此时保留官网旧下载索引。

## P2 · 代码和安全检查
- [ ] 逐条执行以下检查，复核警告、忽略项和依赖风险。秘密扫描只保存脱敏结论。

~~~sh
cargo fmt --all -- --check
git diff --check
cargo test --locked --workspace --no-fail-fast
cargo clippy --locked --workspace --all-targets
python3 -m unittest discover -s scripts -p '*_test.py'
(cd site && npm run check)
cargo audit
gitleaks git . --log-opts=HEAD --redact
~~~

- [ ] 若锁文件审计报告漏洞，按下列目标检查实际构建依赖，逐项记录依赖链、影响范围和修复决定。目标依赖树中未出现的条目仍保留跟踪。

~~~sh
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc
do
  cargo tree --locked --workspace --target "$target" -e normal,build
done
~~~

## P3 · 升级与关键流程
- [ ] 使用隔离配置测试首次启动和上版升级。检查主机、凭据引用、设置、同步基线和历史记录。验证旧数据可读，不以真实云端资料做破坏性测试。
- [ ] 验证 SSH 指纹、连接和重连、终端输入、文件上传下载与恢复、容器、同步冲突。对本版重点功能补专项测试。
- [ ] 按构建指南模拟升级、错误签名、下载中断、启动失败回滚。分别记录模拟测试和各平台实机结果。

## P4 · 本地正式包
- [ ] 提交版本与日志，确认工作区干净，记录 `git rev-parse HEAD`。以下命令仅处理本地文件。

~~~sh
bash scripts/package-all.sh --release
python3 scripts/publish.py
(cd dist && shasum -a 256 -c SHA256SUMS)
~~~

- [ ] 核对三个 ZIP 的架构、版本和启动情况。Windows 仅含 wqshell.exe。验证 macOS 签名，明确是否公证。核对 RELEASE_NOTES.md 与双语日志。
- [ ] 归档三个 ZIP、SHA256SUMS、latest.json、latest.json.sig、双语正文和提交号。两站复用同一批六个附件。修改源码或附件后重新构建和验证。

## P5 · 推送和草稿（对外操作）
- [ ] 确认发布授权与目标仓库。核对远端 main 可快进，将已验证的提交推送到 GitHub main。核对远端提交与本地一致。
- [ ] 执行 `python3 scripts/publish.py stage`。保留 dist 下两份发布 ID，检查草稿、目标标签、正文、六个附件和摘要。GitHub 指向正式构建提交，CNB 使用独立仓库 main。

## P6 · 公开与切换官网
- [ ] 执行 `python3 scripts/publish.py publish`，确认两站均为最新正式版。若仅一站成功，保留 ID，在原提交修复并续跑，暂停切换官网。
- [ ] 执行 `python3 scripts/publish.py verify`，匿名回下载两个渠道的附件并检查 latest。核实自动生成的 site/public/downloads.json。
- [ ] 运行 `(cd site && npm run check)`，单独提交并推送下载索引，等待 GitHub Pages 部署成功。

## P7 · 线上验收与归档
- [ ] 检查官网中英文下载页、日志和隐私链接。核对两渠道 × 三架构下载目标与本地 SHA-256。
- [ ] 用上一正式版验证自动选择、GitHub 和 CNB 检查更新、签名验证、下载和安装重启。新版本不重复提示，撤回版本不出现。
- [ ] 记录链接、构建提交、官网提交、摘要、验证结果与遗留风险。异常时按[撤回预案](releasing.md#版本撤回)先预演，撤回需单独授权，不复用版本号。
