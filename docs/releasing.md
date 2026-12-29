# 本地发布正式版

在 macOS 上使用本地签名密钥，保持 GitHub 与 CNB 的安装包、清单和签名逐字节相同。

## 版本号与发布时机

日常开发保留 Cargo 中的正式版本号。开发构建自动显示下一修订号、当前版本标签后的提交数和 Git 短提交号，例如 `0.1.3-dev.5+abcdef0`。同一提交重复打包或修改未提交文件不会增加编号。缺少当前标签时计数回退到 0，无 Git 信息时显示 unknown。

- 第三位是常规发布计数，集中交付修复、体验优化和普通新功能，例如 0.1.2 → 0.1.3。安全或数据风险可单独紧急发布。
- 第二位留给重大功能、架构调整和里程碑。进入稳定期后使用 1.0.0，后续不兼容变动提升主版本。
- 决定发布时才调整 Cargo 版本，更新锁文件和中英文日志，验证后从同一提交打包。此规则属于本项目的发布约定。

开发版无需编写更新日志。「关于」中的更新日志仅展示已有发布记录，开发编号不会创建日志条目。正式发布前再整理对应版本的中英文日志。

默认运行 `bash scripts/package-all.sh` 仅生成 `dist/dev/` 下的开发包、VERSION 和 SHA256SUMS，不生成更新清单。正式包需显式传入 `--release`，单平台正式构建设置 `WQSHELL_RELEASE=1`。两者均不上传。

## 本地准备

1. 修改根包版本和 Cargo.lock，添加 changelog 下同名版本目录的 zh-CN.md 与 en.md，并在官网两个 changelog.md 中引用。
2. 在项目根目录运行以下命令。第二条只读取本地文件，验证签名、架构、版本、两种语言的日志和校验值。两条命令都不会发布。

~~~sh
bash scripts/package-all.sh --release
python3 scripts/publish.py
~~~

## 取得发布授权后

先将对应源码提交推送到 GitHub main。CNB 是独立的下载仓库，版本标签使用该仓库的 main 分支。准备好 GitHub CLI 登录或 GH_TOKEN，以及 CNB_TOKEN 或 CNB_TOKEN_FILE。后者指向包含 Token: 行的本地凭据文件。不要把凭据提交到仓库。CNB 需要个人访问令牌及对应仓库的代码和发布权限。

按顺序单独执行，每步完成后检查结果。

| 命令 | 作用 |
|---|---|
| python3 scripts/publish.py stage | 创建两个草稿、上传六个附件并核对远端摘要。此步骤会向外部发送文件，可能创建标签。 |
| python3 scripts/publish.py publish | 重新检查两份草稿的版本、日志和附件，随后依次设为最新正式版。 |
| python3 scripts/publish.py verify | 匿名回下载两个来源的全部附件并验证 latest 地址。全部一致后仅更新本地 site/public/downloads.json。 |

草稿 ID 保存于 dist。中断后保留该目录，重跑同一步可跳过已上传附件。两个站点无法原子发布，若只有一站成功，修复原因后重跑 publish。若丢失草稿 ID，先在对应平台核实草稿和标签，避免重复创建。

最后运行 cd site && npm run check，确认下载索引指向已公开且完成验证的版本，再提交索引并推送官网。发布脚本不会推送 Git 分支。
