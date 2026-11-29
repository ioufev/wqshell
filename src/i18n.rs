pub use rust_i18n::t;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Language {
    #[default]
    System,
    English,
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
    let locale = std::env::var("RSSH_LANGUAGE")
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

#[cfg(test)]
mod tests {
    use super::{Language, normalize_locale, t};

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
    fn translates_app_strings_and_placeholders() {
        assert_eq!(t!("New host", locale = "zh-CN"), "新建主机");
        assert_eq!(t!("New host", locale = "en"), "New host");
        assert_eq!(t!("Copy path", locale = "zh-CN"), "复制路径");
        assert_eq!(t!("Path copied.", locale = "zh-CN"), "已复制路径。");
        assert_eq!(
            t!("Imported {count} host(s).", locale = "zh-CN", count = 2),
            "已导入 2 台主机。"
        );
    }
}
