# 安全问题 / Security

请通过维护者提供的私密渠道报告可能导致凭据泄露、主机身份校验失效或同步数据被篡改的问题。如果 GitHub 仓库启用了私密漏洞报告，可在 **Security → Report a vulnerability** 提交。

请附上 wqshell 版本或提交号、系统和架构、复现条件以及预期和实际行为。请使用测试主机和脱敏日志，避免提交真实密码、私钥、令牌、同步密码或完整的本地数据目录。

Please report credential exposure, host identity verification failures, or unauthorized changes to synced data through a private maintainer channel. If private vulnerability reporting is enabled on GitHub, use **Security → Report a vulnerability**.

Include the wqshell version or commit, operating system and architecture, reproduction conditions, and expected and actual behavior. Use test hosts and redact credentials, tokens, sync passwords, and personal data.

## 更新包核对 / Update verification

应用内更新使用仓库中的 `assets/update.pub` 验证 Ed25519 清单签名，再核对对应 ZIP 的大小和 SHA-256。首次安装请从项目的 GitHub Releases 下载。若验签失败，请停止安装，并在反馈中注明版本和平台。请勿分享更新签名私钥。

The updater verifies the Ed25519 manifest signature with `assets/update.pub`, then checks the selected ZIP size and SHA-256. For a first installation, download from the project's GitHub Releases. Stop installation if verification fails and report the affected version and platform privately.
