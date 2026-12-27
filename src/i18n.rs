pub use rust_i18n::t;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::System, Self::English, Self::SimplifiedChinese];

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Self::English,
            "zh" | "zh-cn" | "chinese" | "simplified chinese" => Self::SimplifiedChinese,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    pub fn resolved_locale(self) -> &'static str {
        match self {
            Self::System => system_locale(),
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    pub fn apply(self) {
        set_locale(self.resolved_locale());
    }
}

pub fn init(language: Language) {
    let locale = std::env::var("WQSHELL_LANGUAGE")
        .ok()
        .as_deref()
        .and_then(normalize_locale)
        .unwrap_or_else(|| language.resolved_locale());
    set_locale(locale);
}

fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale);
    gpui_kit::component::set_locale(locale);
}

fn system_locale() -> &'static str {
    sys_locale::get_locale()
        .as_deref()
        .and_then(normalize_locale)
        .unwrap_or("zh-CN")
}

fn normalize_locale(value: &str) -> Option<&'static str> {
    let value = value
        .split(['.', '@'])
        .next()?
        .trim()
        .replace('_', "-")
        .to_ascii_lowercase();
    match value.as_str() {
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-hans-cn" | "zh-hans-sg" => Some("zh-CN"),
        _ if value == "en" || value.starts_with("en-") => Some("en"),
        _ => None,
    }
}

pub(crate) fn tcp_probe_summary(result: &wqshell_ssh::TcpProbe) -> String {
    match result {
        wqshell_ssh::TcpProbe::DnsFailed(error) => {
            t!("Address lookup failed: {error}", error = error).into_owned()
        }
        wqshell_ssh::TcpProbe::TcpFailed { addresses, error } => {
            let addresses = addresses
                .iter()
                .take(6)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            t!(
                "Address resolved to {addresses}. TCP connection failed: {error}",
                addresses = addresses,
                error = error
            )
            .into_owned()
        }
        wqshell_ssh::TcpProbe::Reachable { address, elapsed } => t!(
            "TCP connection to {address} succeeded in {ms} ms.",
            address = address,
            ms = format!("{:.1}", elapsed.as_secs_f64() * 1000.)
        )
        .into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Language, normalize_locale, t};

    #[test]
    fn file_identity_messages_include_login_and_error() {
        for (locale, status, action, failure) in [
            (
                "zh-CN",
                "正在以 ubuntu 身份管理文件。",
                "切回 ubuntu",
                "无法切换文件身份：denied",
            ),
            (
                "en",
                "Managing files as ubuntu.",
                "Switch back to ubuntu",
                "Could not switch file identity: denied",
            ),
        ] {
            assert_eq!(
                t!(
                    "Managing files as {user}.",
                    locale = locale,
                    user = "ubuntu"
                ),
                status
            );
            assert_eq!(
                t!("Switch back to {user}", locale = locale, user = "ubuntu"),
                action
            );
            assert_eq!(
                t!(
                    "Could not switch file identity: {error}",
                    locale = locale,
                    error = "denied"
                ),
                failure
            );
        }
    }

    #[test]
    fn ssh_host_key_dialog_interpolates_details_in_both_languages() {
        for (locale, expected, previous) in [
            (
                "en",
                "Host: example.net:2222\nAlgorithm: ssh-ed25519\nSHA-256 fingerprint: SHA256:new",
                "Previously trusted fingerprints:\nSHA256:old",
            ),
            (
                "zh-CN",
                "主机：example.net:2222\n算法：ssh-ed25519\nSHA-256 指纹：SHA256:new",
                "之前信任的指纹：\nSHA256:old",
            ),
        ] {
            assert_eq!(
                t!(
                    "Host: {host}:{port}\nAlgorithm: {algorithm}\nSHA-256 fingerprint: {fingerprint}",
                    locale = locale,
                    host = "example.net",
                    port = 2222,
                    algorithm = "ssh-ed25519",
                    fingerprint = "SHA256:new"
                ),
                expected
            );
            assert_eq!(
                t!(
                    "Previously trusted fingerprints:\n{fingerprints}",
                    locale = locale,
                    fingerprints = "SHA256:old"
                ),
                previous
            );
        }
    }

    #[test]
    fn forwarding_status_and_delete_confirmation_include_rule_values() {
        for (locale, status, description, confirm, cancel) in [
            (
                "en",
                "Listening on port 23306",
                "Delete Local MySQL? Any running tunnel will be stopped.",
                "Confirm",
                "Cancel",
            ),
            (
                "zh-CN",
                "正在监听端口 23306",
                "确定删除「Local MySQL」吗？正在运行的隧道将停止。",
                "确定",
                "取消",
            ),
        ] {
            assert_eq!(
                t!("Listening on port {port}", locale = locale, port = 23306),
                status
            );
            assert_eq!(
                t!(
                    "Delete {label}? Any running tunnel will be stopped.",
                    locale = locale,
                    label = "Local MySQL"
                ),
                description
            );
            assert_eq!(t!("Confirm", locale = locale), confirm);
            assert_eq!(t!("Cancel", locale = locale), cancel);
        }
    }

    #[test]
    fn language_values_round_trip() {
        for language in Language::ALL {
            assert_eq!(Language::parse(language.as_str()), language);
        }
        assert_eq!(Language::parse("unknown"), Language::System);
        assert_eq!(Language::English.resolved_locale(), "en");
        assert_eq!(Language::SimplifiedChinese.resolved_locale(), "zh-CN");
    }

    #[test]
    fn recognizes_supported_system_locales() {
        assert_eq!(normalize_locale("zh_CN.UTF-8"), Some("zh-CN"));
        assert_eq!(normalize_locale("zh-Hans"), Some("zh-CN"));
        assert_eq!(normalize_locale("en_US.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("en_AU.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("fr_FR.UTF-8"), None);
    }

    #[test]
    fn interpolates_connection_and_saved_key_names_in_both_languages() {
        for (locale, expected_copy, expected_key) in [
            ("zh-CN", "腾讯云 2（副本）", "已保存的密钥：部署密钥"),
            ("en", "腾讯云 2 (copy)", "Saved key: 部署密钥"),
        ] {
            assert_eq!(
                t!("{name} (copy)", locale = locale, name = "腾讯云 2"),
                expected_copy
            );
            assert_eq!(
                t!("Saved key: {name}", locale = locale, name = "部署密钥"),
                expected_key
            );
        }
    }

    #[test]
    fn remote_rename_title_includes_the_filename_in_both_languages() {
        assert_eq!(
            t!("Rename {name}", locale = "zh-CN", name = "1.txt"),
            "重命名「1.txt」"
        );
        assert_eq!(
            t!("Rename {name}", locale = "en", name = "1.txt"),
            "Rename “1.txt”"
        );
    }

    #[test]
    fn container_mount_labels_include_the_path_or_volume_name() {
        for (locale, bind, volume) in [
            (
                "en",
                "Bind mount: /srv/mysql/test",
                "Docker volume: mysql-data",
            ),
            (
                "zh-CN",
                "绑定挂载：/srv/mysql/test",
                "Docker 卷：mysql-data",
            ),
        ] {
            assert_eq!(
                t!(
                    "Bind mount: {path}",
                    locale = locale,
                    path = "/srv/mysql/test"
                ),
                bind
            );
            assert_eq!(
                t!(
                    "Docker volume: {name}",
                    locale = locale,
                    name = "mysql-data"
                ),
                volume
            );
        }
    }

    #[test]
    fn translates_process_menu_and_confirmation() {
        assert_eq!(t!("Copy PID", locale = "zh-CN"), "复制 PID");
        assert_eq!(t!("Copy command", locale = "zh-CN"), "复制命令");
        assert_eq!(t!("Terminate", locale = "zh-CN"), "终止进程");
        assert_eq!(t!("Force kill", locale = "zh-CN"), "强制结束进程");
        assert_eq!(t!("Force kill", locale = "en"), "Force kill");
        assert_eq!(
            t!(
                "{label} PID {pid}?",
                locale = "zh-CN",
                label = "终止进程",
                pid = 42
            ),
            "确定要终止进程（PID 42）吗？"
        );
    }

    #[test]
    fn translates_app_strings_and_placeholders() {
        assert_eq!(t!("New host", locale = "zh-CN"), "新建主机");
        assert_eq!(t!("New host", locale = "en"), "New host");
        assert_eq!(t!("Copy path", locale = "zh-CN"), "复制路径");
        assert_eq!(t!("New file", locale = "zh-CN"), "新建文件");
        assert_eq!(t!("File created.", locale = "zh-CN"), "文件已创建。");
        assert_eq!(t!("Path copied.", locale = "zh-CN"), "已复制路径。");
        assert_eq!(t!("Command history", locale = "zh-CN"), "历史命令");
        assert_eq!(t!("Search commands", locale = "zh-CN"), "搜索命令");
        assert_eq!(
            t!("No matching commands.", locale = "zh-CN"),
            "没有匹配的命令。"
        );
        assert_eq!(t!("Go to line", locale = "zh-CN"), "跳转到行");
        assert_eq!(t!("Word wrap", locale = "zh-CN"), "自动换行");
        assert_eq!(
            t!(
                "Ln {line}, Col {column}",
                locale = "zh-CN",
                line = 2,
                column = 3
            ),
            "行 2, 列 3"
        );
        assert_eq!(
            t!(
                "Line number must be between 1 and {count}.",
                locale = "zh-CN",
                count = 4
            ),
            "行号必须在 1 到 4 之间。"
        );
        assert_eq!(
            t!("Edit {name}", locale = "zh-CN", name = "main.rs"),
            "编辑 main.rs"
        );
        assert_eq!(
            t!("Discard unsaved changes?", locale = "zh-CN"),
            "放弃未保存的修改？"
        );
        assert_eq!(
            t!("Only UTF-8 text files are supported.", locale = "zh-CN"),
            "仅支持 UTF-8 文本文件。"
        );
        assert_eq!(
            t!("Imported {count} host(s).", locale = "zh-CN", count = 2),
            "已导入 2 台主机。"
        );
    }
}
