pub use rust_i18n::t;

pub fn init() {
    let locale = std::env::var("RSSH_LANGUAGE")
        .ok()
        .as_deref()
        .and_then(normalize_locale)
        .unwrap_or_else(system_locale);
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

#[cfg(test)]
mod tests {
    use super::{normalize_locale, t};

    #[test]
    fn recognizes_supported_system_locales() {
        assert_eq!(normalize_locale("zh_CN.UTF-8"), Some("zh-CN"));
        assert_eq!(normalize_locale("zh-Hans"), Some("zh-CN"));
        assert_eq!(normalize_locale("en_US.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("en_AU.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("fr_FR.UTF-8"), None);
    }

    #[test]
    fn translates_app_strings_and_placeholders() {
        assert_eq!(t!("New host", locale = "zh-CN"), "新建主机");
        assert_eq!(t!("New host", locale = "en"), "New host");
        assert_eq!(
            t!("Imported {count} host(s).", locale = "zh-CN", count = 2),
            "已导入 2 台主机。"
        );
    }
}
