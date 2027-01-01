use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::terminal::theme::TerminalScheme;
use anyhow::Context as _;
use gpui_kit::component::ActiveTheme;
use gpui_kit::{App, Window, component::theme::Theme};

pub const DEFAULT_TERMINAL_FONT_SIZE: u32 = 14;
pub const MIN_TERMINAL_FONT_SIZE: u32 = 9;
pub const MAX_TERMINAL_FONT_SIZE: u32 = 32;
pub const DEFAULT_TERMINAL_LINE_HEIGHT: u32 = 140;
pub const MIN_TERMINAL_LINE_HEIGHT: u32 = 100;
pub const MAX_TERMINAL_LINE_HEIGHT: u32 = 250;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn apply(self, window: &mut Window, cx: &mut App) {
        let font_size = cx.theme().font_size;
        crate::visual::configure_theme_palettes(cx);
        match self {
            Self::System => Theme::sync_system_appearance(Some(window), cx),
            Self::Light => Theme::change(
                gpui_kit::component::theme::ThemeMode::Light,
                Some(window),
                cx,
            ),
            Self::Dark => Theme::change(
                gpui_kit::component::theme::ThemeMode::Dark,
                Some(window),
                cx,
            ),
        }
        Theme::global_mut(cx).font_size = font_size;
        configure_editor_gutter(cx);
        window.refresh();
    }
}

fn configure_editor_gutter(cx: &mut App) {
    let (muted, dark) = {
        let theme = cx.theme();
        (theme.muted, theme.is_dark())
    };
    let gutter = muted.opacity(if dark { 0.55 } else { 0.72 });
    let theme = Theme::global_mut(cx);
    Arc::make_mut(&mut theme.highlight_theme)
        .style
        .editor_gutter_background = Some(gutter);
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Beam,
}

impl CursorStyle {
    pub const ALL: [Self; 3] = [Self::Block, Self::Underline, Self::Beam];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Underline => "underline",
            Self::Beam => "beam",
        }
    }

    pub fn label(self) -> std::borrow::Cow<'static, str> {
        use crate::i18n::t;
        match self {
            Self::Block => t!("Block"),
            Self::Underline => t!("Underline"),
            Self::Beam => t!("Beam"),
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "underline" => Self::Underline,
            "beam" => Self::Beam,
            _ => Self::Block,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HighlightRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "default_highlight_color")]
    pub color: String,
    #[serde(default)]
    pub notify: bool,
}

fn default_true() -> bool {
    true
}

fn default_highlight_color() -> String {
    "#e14646".to_string()
}

impl HighlightRule {
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            enabled: true,
            pattern: pattern.into(),
            note: String::new(),
            color: default_highlight_color(),
            notify: false,
        }
    }

    pub fn valid_color(&self) -> bool {
        parse_hex_color(&self.color).is_some()
    }

    pub fn valid_pattern(&self) -> bool {
        !self.pattern.is_empty()
            && self.pattern.len() <= 500
            && regex::Regex::new(&self.pattern).is_ok()
    }
}

// Preset patterns, order, and colors from ShellRS (GPL-3.0).
pub(crate) fn default_highlight_rules(language: Language) -> Vec<HighlightRule> {
    let locale = language.resolved_locale();
    [
        (r"\b(?:ERROR|FAILED|FAIL|FATAL|PANIC|DENIED|DENY|DOWN|CONFLICT|UNRECOGNIZED|INVALID|DROP|ALARM|errors)\b", "terminal.highlight.preset.error", "#e14646"),
        (r"\b(?:SUCCESS|SUCCEEDED|OK|PASSED|DONE|READY|HEALTHY|UP|ESTABLISHED|NORMAL|ONLINE|PERMIT|ACTIVE|RUNNING|UNSPEC)\b", "terminal.highlight.preset.success", "#22913e"),
        (r"\b(?:WARNING|WARN|CHANGED|TRAP|STANDBY|INACTIVE|TIMEOUT)\b", "terminal.highlight.preset.warning", "#7b8312"),
        (r"\b(?:(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\.){3}(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\b", "terminal.highlight.preset.ipv4", "#1888a3"),
        (r"\b(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}\b|\b(?:[0-9a-fA-F]{1,4}:){1,7}:[0-9a-fA-F]{0,4}(?::[0-9a-fA-F]{1,4}){0,7}\b", "terminal.highlight.preset.ipv6", "#1888a3"),
        (r"\b(?:[0-9a-fA-F]{2}[:-]){5,15}[0-9a-fA-F]{2}\b", "terminal.highlight.preset.mac", "#1888a3"),
        (r"\bunspec\b", "terminal.highlight.preset.unspec", "#1888a3"),
        (r"\(\d+(?:\.\d+)?\s*[KMGT]i?B\)", "terminal.highlight.preset.size", "#1888a3"),
        (r"\b\d{4}-\d{2}-\d{2}(?:[ T]\d{2}:\d{2}(?::\d{2})?)?\b", "terminal.highlight.preset.date", "#af7007"),
        (r"\b\d{2}:\d{2}:\d{2}\b", "terminal.highlight.preset.time", "#af7007"),
        (r"\b\d+\b", "terminal.highlight.preset.number", "#5f74e8"),
    ]
    .into_iter()
    .map(|(pattern, note, color)| HighlightRule {
        note: crate::i18n::t!(note, locale = locale).into_owned(),
        color: color.into(),
        ..HighlightRule::new(pattern)
    })
    .collect()
}

pub fn parse_hex_color(value: &str) -> Option<u32> {
    let value = value.trim().trim_start_matches('#');
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(value, 16).ok()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightPreset {
    Log,
    #[default]
    Operations,
    Network,
}

impl HighlightPreset {
    pub(crate) const ALL: [Self; 3] = [Self::Log, Self::Operations, Self::Network];

    pub(crate) fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Log => crate::i18n::t!("Simple logs"),
            Self::Operations => crate::i18n::t!("General operations"),
            Self::Network => crate::i18n::t!("Network diagnostics"),
        }
    }

    pub(crate) fn rules(
        self,
        language: Language,
    ) -> impl Iterator<Item = (HighlightRule, &'static str)> {
        let examples = [
            "ERROR, FAILED",
            "READY, UP",
            "WARN, TIMEOUT",
            "192.0.2.10",
            "2001:db8::1",
            "00:1a:2b:3c:4d:5e",
            "unspec",
            "(12 MiB)",
            "2026-12-02",
            "09:12:03",
            "8080",
        ];
        default_highlight_rules(language)
            .into_iter()
            .zip(examples)
            .enumerate()
            .filter_map(move |(index, (mut rule, example))| {
                if index < 3 {
                    rule.pattern = format!("(?i:{})", rule.pattern);
                }
                match self {
                    Self::Log => index < 3,
                    Self::Operations => true,
                    Self::Network => index < 6,
                }
                .then_some((rule, example))
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HighlightSettings {
    pub enabled: bool,
    pub builtins_enabled: bool,
    pub preset: HighlightPreset,
    pub rules: Vec<HighlightRule>,
}

impl Default for HighlightSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            builtins_enabled: true,
            preset: HighlightPreset::default(),
            rules: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundFit {
    #[default]
    Cover,
    Contain,
    Tile,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalVisuals {
    pub image: Option<String>,
    pub fit: BackgroundFit,
    pub opacity: u8,
    pub background_brightness: u8,
    pub brightness: u8,
}

impl Default for TerminalVisuals {
    fn default() -> Self {
        Self {
            image: None,
            fit: BackgroundFit::Cover,
            opacity: 30,
            background_brightness: 100,
            brightness: 100,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMark {
    #[default]
    Mark,
    Classic,
    Heritage,
    Circle,
    Soft,
    Square,
    Mono,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostIconStyle {
    #[default]
    #[serde(alias = "custom", alias = "theme")]
    Brand,
    Generic,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferMode {
    #[default]
    Auto,
    Direct,
    Tar,
    Gzip,
}

pub type HostIcons = BTreeMap<String, HostMark>;

fn default_hidden_tools() -> BTreeSet<String> {
    ["forwarding", "schedules", "route-trace", "container-files"]
        .map(String::from)
        .into()
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingsExtras {
    #[serde(default)]
    pub terminal_cjk_font: Option<String>,
    #[serde(default)]
    pub terminal_visuals: TerminalVisuals,
    #[serde(default)]
    pub download_directory: PathBuf,
    #[serde(default)]
    pub ask_download_destination: bool,
    #[serde(default, alias = "upload_mode")]
    pub transfer_mode: TransferMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_forward_port: Option<u16>,
    #[serde(default)]
    pub file_icon_theme: crate::file_icons::FileIconTheme,
    #[serde(default)]
    pub show_forwarding_button: bool,
    #[serde(default)]
    pub show_host_address: bool,
    #[serde(default)]
    pub shell_integration: bool,
    #[serde(default)]
    pub minimize_on_close: bool,
    #[serde(default)]
    pub restore_last_session: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub host_icons: HostIcons,
    #[serde(default)]
    pub host_icon_style: HostIconStyle,
    #[serde(default)]
    pub ubuntu_icon: Option<HostMark>,
    #[serde(default = "default_hidden_tools")]
    pub hidden_tool_tabs: BTreeSet<String>,
    #[serde(default)]
    pub cursor_style: CursorStyle,
    #[serde(default = "default_true")]
    pub cursor_blinking: bool,
    #[serde(default = "default_true")]
    pub preview_paste: bool,
    #[serde(default)]
    pub highlight_enabled: Option<bool>,
    #[serde(default)]
    pub highlight_rules: Vec<HighlightRule>,
    #[serde(default)]
    pub highlight_presets_initialized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_builtins_enabled: Option<bool>,
    #[serde(default)]
    pub highlight_preset: HighlightPreset,
    #[serde(default)]
    pub shortcut_overrides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disabled_shortcut_keys: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub language: Language,
    pub appearance: Appearance,
    pub interface_font_size: u32,
    pub show_forwarding_button: bool,
    pub show_host_address: bool,
    pub shell_integration: bool,
    pub minimize_on_close: bool,
    pub restore_last_session: bool,
    pub host_icons: HostIcons,
    pub host_icon_style: HostIconStyle,
    pub hidden_tool_tabs: BTreeSet<String>,
    pub terminal_scheme: TerminalScheme,
    pub terminal_font: String,
    pub terminal_cjk_font: Option<String>,
    pub terminal_font_size: u32,
    pub terminal_line_height: u32,
    pub terminal_visuals: TerminalVisuals,
    pub download_directory: PathBuf,
    pub ask_download_destination: bool,
    pub transfer_mode: TransferMode,
    pub http_forward_port: u16,
    pub file_icon_theme: crate::file_icons::FileIconTheme,
    pub cursor_style: CursorStyle,
    pub cursor_blinking: bool,
    pub preview_paste: bool,
    pub highlights: HighlightSettings,
    pub shortcut_overrides: BTreeMap<String, Option<String>>,
    pub disabled_shortcut_keys: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            appearance: Appearance::default(),
            interface_font_size: 14,
            show_forwarding_button: false,
            show_host_address: false,
            shell_integration: false,
            minimize_on_close: false,
            restore_last_session: false,
            host_icons: HostIcons::new(),
            host_icon_style: HostIconStyle::default(),
            hidden_tool_tabs: default_hidden_tools(),
            terminal_scheme: TerminalScheme::default(),
            terminal_font: default_terminal_font().to_string(),
            terminal_cjk_font: cfg!(target_os = "windows").then(|| "Microsoft YaHei UI".into()),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            terminal_line_height: DEFAULT_TERMINAL_LINE_HEIGHT,
            terminal_visuals: TerminalVisuals::default(),
            download_directory: default_download_directory(),
            ask_download_destination: false,
            transfer_mode: TransferMode::Auto,
            http_forward_port: wqshell_ssh::DEFAULT_HTTP_FORWARD_PORT,
            file_icon_theme: Default::default(),
            cursor_style: CursorStyle::default(),
            cursor_blinking: true,
            preview_paste: true,
            highlights: HighlightSettings::default(),
            shortcut_overrides: BTreeMap::new(),
            disabled_shortcut_keys: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn effective_download_directory(&self) -> PathBuf {
        if self.download_directory.as_os_str().is_empty() {
            default_download_directory()
        } else {
            self.download_directory.clone()
        }
    }

    pub fn terminal_line_height(&self) -> f32 {
        self.terminal_line_height as f32 / 100.
    }

    pub fn normalize_terminal_font(&mut self, cx: &App) {
        self.terminal_font = resolve_terminal_font(&self.terminal_font, cx);
        if let Some(saved) = self.terminal_cjk_font.as_deref() {
            self.terminal_cjk_font = cx
                .text_system()
                .all_font_names()
                .into_iter()
                .find(|name| name.eq_ignore_ascii_case(saved) && has_chinese_glyphs(name, cx));
        }
        self.terminal_font_size = self
            .terminal_font_size
            .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE);
        self.terminal_line_height = self
            .terminal_line_height
            .clamp(MIN_TERMINAL_LINE_HEIGHT, MAX_TERMINAL_LINE_HEIGHT);
    }

    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(path) {
            Ok(contents) => Self::parse(&contents),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!("wqshell: cannot read settings: {err}");
                Self::default()
            }
        }
    }

    pub fn save(self) -> anyhow::Result<()> {
        let path = settings_path().context("cannot resolve the settings directory")?;
        write_settings_file(&path, self.serialize().as_bytes())?;
        Ok(())
    }

    pub fn parse(contents: &str) -> Self {
        let mut settings = Self::default();
        let extras = toml::from_str::<SettingsExtras>(contents).unwrap_or_default();
        if !extras.download_directory.as_os_str().is_empty() {
            settings.download_directory = extras.download_directory;
        }
        if let Some(font) = extras.terminal_cjk_font {
            settings.terminal_cjk_font = Some(font).filter(|font| !font.trim().is_empty());
        }
        settings.terminal_visuals = extras.terminal_visuals;
        settings.terminal_visuals.background_brightness = settings
            .terminal_visuals
            .background_brightness
            .clamp(60, 120);
        settings.terminal_visuals.opacity = settings.terminal_visuals.opacity.min(100);
        settings.terminal_visuals.brightness = settings.terminal_visuals.brightness.clamp(50, 150);
        settings.ask_download_destination = extras.ask_download_destination;
        settings.transfer_mode = extras.transfer_mode;
        if let Some(port) = extras.http_forward_port.filter(|port| *port != 0) {
            settings.http_forward_port = port;
        }
        settings.file_icon_theme = extras.file_icon_theme;
        settings.show_forwarding_button = extras.show_forwarding_button;
        settings.show_host_address = extras.show_host_address;
        settings.shell_integration = extras.shell_integration;
        settings.minimize_on_close = extras.minimize_on_close;
        settings.restore_last_session = extras.restore_last_session;
        settings.host_icons = extras.host_icons;
        settings.host_icon_style = extras.host_icon_style;
        if let Some(mark) = extras.ubuntu_icon {
            settings.host_icons.entry("ubuntu".into()).or_insert(mark);
        }
        settings.hidden_tool_tabs = extras.hidden_tool_tabs;
        settings.cursor_style = extras.cursor_style;
        settings.cursor_blinking = extras.cursor_blinking;
        settings.preview_paste = extras.preview_paste;
        let mut rules = extras.highlight_rules;
        let builtins_enabled = match extras.highlight_builtins_enabled {
            Some(enabled) => enabled,
            None if rules.is_empty() => !extras.highlight_presets_initialized,
            None if [Language::English, Language::SimplifiedChinese]
                .into_iter()
                .any(|language| rules == default_highlight_rules(language)) =>
            {
                rules.clear();
                true
            }
            None => false,
        };
        settings.highlights = HighlightSettings {
            enabled: extras
                .highlight_enabled
                .unwrap_or(settings.highlights.enabled),
            builtins_enabled,
            preset: extras.highlight_preset,
            rules,
        };
        settings.shortcut_overrides = extras
            .shortcut_overrides
            .into_iter()
            .map(|(id, key)| (id, (!key.is_empty()).then_some(key)))
            .collect();
        settings.disabled_shortcut_keys = extras.disabled_shortcut_keys;
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches(['"', '\'']);
            match key.trim() {
                "language" => settings.language = Language::parse(value),
                "appearance" => settings.appearance = Appearance::parse(value),
                "interface_font_size" => {
                    if let Ok(size) = value.parse::<u32>() {
                        settings.interface_font_size =
                            ((size as f32 * 0.875).round() as u32).clamp(13, 16);
                    }
                }
                "interface_body_font_size" => {
                    if let Ok(size) = value.parse::<u32>() {
                        settings.interface_font_size = size.clamp(13, 16);
                    }
                }
                "terminal_scheme" => {
                    settings.terminal_scheme = TerminalScheme::parse(value);
                }
                "terminal_font" if !value.is_empty() => {
                    settings.terminal_font =
                        parse_font_name(contents).unwrap_or_else(|| value.to_string());
                }
                "terminal_font_size" => {
                    if let Ok(size) = value.parse::<u32>() {
                        settings.terminal_font_size = size;
                    }
                }
                "terminal_line_height" => {
                    if let Ok(height) = value.parse::<f32>() {
                        settings.terminal_line_height = (height * 100.).round() as u32;
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn serialize(self) -> String {
        let mut contents = format!(
            "language = \"{}\"\nappearance = \"{}\"\ninterface_body_font_size = {}\nterminal_scheme = \"{}\"\nterminal_font = {}\nterminal_font_size = {}\nterminal_line_height = {:.2}\n",
            self.language.as_str(),
            self.appearance.as_str(),
            self.interface_font_size,
            self.terminal_scheme.as_str(),
            toml::Value::String(self.terminal_font.clone()),
            self.terminal_font_size,
            self.terminal_line_height(),
        );
        let extras = SettingsExtras {
            terminal_cjk_font: self
                .terminal_cjk_font
                .or_else(|| cfg!(target_os = "windows").then(String::new)),
            terminal_visuals: self.terminal_visuals,
            download_directory: self.download_directory,
            ask_download_destination: self.ask_download_destination,
            transfer_mode: self.transfer_mode,
            http_forward_port: Some(self.http_forward_port),
            file_icon_theme: self.file_icon_theme,
            show_forwarding_button: self.show_forwarding_button,
            show_host_address: self.show_host_address,
            shell_integration: self.shell_integration,
            minimize_on_close: self.minimize_on_close,
            restore_last_session: self.restore_last_session,
            host_icons: self.host_icons.clone(),
            host_icon_style: self.host_icon_style,
            ubuntu_icon: None,
            hidden_tool_tabs: self.hidden_tool_tabs,
            cursor_style: self.cursor_style,
            cursor_blinking: self.cursor_blinking,
            preview_paste: self.preview_paste,
            highlight_enabled: Some(self.highlights.enabled),
            highlight_rules: self.highlights.rules,
            highlight_presets_initialized: true,
            highlight_builtins_enabled: Some(self.highlights.builtins_enabled),
            highlight_preset: self.highlights.preset,
            shortcut_overrides: self
                .shortcut_overrides
                .iter()
                .map(|(id, key)| (id.clone(), key.clone().unwrap_or_default()))
                .collect(),
            disabled_shortcut_keys: self.disabled_shortcut_keys,
        };
        contents.push_str(&toml::to_string(&extras).expect("settings serialize"));
        contents
    }
}

fn parse_font_name(contents: &str) -> Option<String> {
    contents
        .parse::<toml::Table>()
        .ok()?
        .remove("terminal_font")?
        .as_str()
        .map(str::to_owned)
}

pub(crate) fn write_settings_file(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write as _;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn default_download_directory() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

pub fn installed_monospace_fonts(cx: &App) -> Vec<String> {
    let mut fonts = cx.text_system().all_font_names();
    fonts.retain(|font| is_monospace_font(font));
    let theme_font = cx.theme().mono_font_family.to_string();
    if !fonts.iter().any(|font| font == &theme_font) {
        fonts.push(theme_font);
    }
    fonts.sort_by_key(|font| font.to_lowercase());
    fonts.dedup();
    fonts
}

pub fn installed_chinese_fonts(cx: &App) -> Vec<String> {
    let mut fonts = cx.text_system().all_font_names();
    fonts.retain(|name| has_chinese_glyphs(name, cx));
    fonts.sort_by_key(|name| name.to_lowercase());
    fonts.dedup();
    fonts
}

fn has_chinese_glyphs(name: &str, cx: &App) -> bool {
    let text = cx.text_system();
    let font_id = text.resolve_font(&gpui_kit::font(name.to_owned()));
    ['中', '文', '字']
        .into_iter()
        .all(|sample| text.advance(font_id, gpui_kit::px(13.), sample).is_ok())
}

pub fn resolve_terminal_font(saved: &str, cx: &App) -> String {
    let fonts = installed_monospace_fonts(cx);
    fonts
        .iter()
        .find(|font| font.eq_ignore_ascii_case(saved))
        .or_else(|| {
            if cfg!(target_os = "windows") {
                ["Cascadia Mono", "Consolas"]
                    .into_iter()
                    .find_map(|fallback| {
                        fonts
                            .iter()
                            .find(|font| font.eq_ignore_ascii_case(fallback))
                    })
            } else {
                None
            }
        })
        .cloned()
        .unwrap_or_else(|| cx.theme().mono_font_family.to_string())
}

fn is_monospace_font(font: &str) -> bool {
    let normalized = font.trim().to_ascii_lowercase();
    normalized.contains("mono")
        || matches!(
            normalized.as_str(),
            "menlo"
                | "monaco"
                | "courier"
                | "courier new"
                | "consolas"
                | "lucida console"
                | "simsun"
                | "nsimsun"
                | "simsong"
        )
}

fn default_terminal_font() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Cascadia Mono"
    } else {
        "Noto Sans Mono"
    }
}

fn settings_path() -> Option<PathBuf> {
    dirs::data_dir().map(|path| path.join("wqshell").join("settings.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_theme_has_no_independent_accent_setting() {
        let settings = Settings {
            appearance: Appearance::Dark,
            ..Settings::default()
        };
        let serialized = settings.serialize();
        assert!(!serialized.contains("accent_color"));
        assert_eq!(Settings::parse(&serialized).appearance, Appearance::Dark);
    }

    #[test]
    fn interface_font_size_round_trips_independently_of_terminal_size() {
        let settings = Settings::parse("interface_body_font_size = 15\nterminal_font_size = 14");
        let saved = Settings::parse(&settings.serialize());
        assert_eq!(saved.interface_font_size, 15);
        assert_eq!(saved.terminal_font_size, 14);
        assert_eq!(Settings::parse("").interface_font_size, 14);
        assert_eq!(
            Settings::parse("interface_font_size = 16").interface_font_size,
            14
        );
        assert_eq!(
            Settings::parse("interface_font_size = 18").interface_font_size,
            16
        );
    }

    #[test]
    fn appearance_values_round_trip() {
        for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
            assert_eq!(Appearance::parse(appearance.as_str()), appearance);
        }
        assert_eq!(Appearance::parse("unknown"), Appearance::System);
    }

    #[test]
    fn combined_settings_round_trip_without_losing_choices() {
        for language in Language::ALL {
            for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
                for scheme in TerminalScheme::ALL.iter().copied() {
                    let settings = Settings {
                        language,
                        appearance,
                        terminal_scheme: scheme,
                        ..Settings::default()
                    };
                    let serialized = settings.clone().serialize();
                    assert_eq!(Settings::parse(&serialized), settings);
                    assert!(!serialized.contains("password"));
                    assert!(!serialized.contains("secret"));
                }
            }
        }
    }

    #[test]
    fn legacy_settings_only_containing_appearance_remain_readable() {
        let settings = Settings::parse("appearance = \"dark\"\n");
        assert_eq!(settings.appearance, Appearance::Dark);
        assert_eq!(settings.language, Language::System);
        assert_eq!(settings.terminal_scheme, TerminalScheme::default());
    }

    #[test]
    fn unknown_language_falls_back_to_following_the_system() {
        assert_eq!(
            Settings::parse("language = \"unknown\"\n").language,
            Language::System
        );
    }

    #[test]
    fn unknown_scheme_falls_back_to_the_default() {
        assert_eq!(
            Settings::parse("terminal_scheme = \"unknown\"\n").terminal_scheme,
            TerminalScheme::default()
        );
    }

    #[test]
    fn terminal_font_settings_round_trip() {
        let settings = Settings {
            terminal_font: "JetBrains Mono".to_string(),
            terminal_font_size: 17,
            terminal_line_height: 155,
            ..Settings::default()
        };
        let serialized = settings.clone().serialize();
        assert_eq!(Settings::parse(&serialized), settings);
        assert!(serialized.contains("terminal_line_height = 1.55"));
    }

    #[test]
    fn legacy_settings_keep_terminal_font_defaults() {
        let settings = Settings::parse("appearance = \"dark\"\n");
        assert_eq!(settings.terminal_font, default_terminal_font());
        assert_eq!(settings.terminal_font_size, DEFAULT_TERMINAL_FONT_SIZE);
        assert_eq!(settings.terminal_line_height, DEFAULT_TERMINAL_LINE_HEIGHT);
    }

    #[test]
    fn chinese_font_is_optional_and_persisted() {
        let mut settings = Settings::parse("terminal_font = \"Menlo\"");
        assert_eq!(
            settings.terminal_cjk_font,
            Settings::default().terminal_cjk_font
        );
        settings.terminal_cjk_font = None;
        assert_eq!(
            Settings::parse(&settings.clone().serialize()).terminal_cjk_font,
            None
        );
        settings.terminal_cjk_font = Some("Sample CJK".into());
        let parsed = Settings::parse(&settings.serialize());
        assert_eq!(parsed.terminal_cjk_font.as_deref(), Some("Sample CJK"));
        assert_eq!(parsed.terminal_font, "Menlo");
    }

    #[test]
    fn terminal_visuals_survive_a_settings_round_trip() {
        let defaults = Settings::parse("appearance = \"dark\"");
        assert_eq!(defaults.terminal_visuals.background_brightness, 100);
        assert_eq!(defaults.terminal_visuals.opacity, 30);
        assert_eq!(defaults.terminal_visuals.brightness, 100);
        let settings = Settings {
            terminal_visuals: TerminalVisuals {
                image: Some("sample.png".into()),
                fit: BackgroundFit::Tile,
                opacity: 45,
                background_brightness: 85,
                brightness: 120,
            },
            ..Settings::default()
        };
        let serialized = settings.clone().serialize();
        assert_eq!(Settings::parse(&serialized), settings);
        let legacy = serialized.replacen(
            "[terminal_visuals]",
            "[terminal_visuals]\ntext_shadow = false",
            1,
        );
        assert_ne!(legacy, serialized);
        assert_eq!(Settings::parse(&legacy), settings);
    }

    #[test]
    fn http_forward_port_round_trips_and_defaults_for_old_settings() {
        let default = wqshell_ssh::DEFAULT_HTTP_FORWARD_PORT;
        assert!(!Settings::parse("").show_forwarding_button);
        let enabled = Settings {
            show_forwarding_button: true,
            ..Settings::default()
        };
        assert!(Settings::parse(&enabled.serialize()).show_forwarding_button);
        assert_eq!(Settings::parse("").http_forward_port, default);
        assert_eq!(
            Settings::parse("http_forward_port = 0").http_forward_port,
            default
        );
        for port in [80, 9090] {
            let settings = Settings {
                http_forward_port: port,
                ..Settings::default()
            };
            assert_eq!(
                Settings::parse(&settings.serialize()).http_forward_port,
                port
            );
        }
    }

    #[test]
    fn extended_settings_round_trip() {
        let settings = Settings {
            download_directory: "/tmp/wqshell-downloads".into(),
            ask_download_destination: true,
            transfer_mode: TransferMode::Tar,
            file_icon_theme: crate::file_icons::FileIconTheme::Monochrome,
            show_host_address: true,
            shell_integration: true,
            minimize_on_close: true,
            restore_last_session: true,
            host_icons: HostIcons::from([
                ("ubuntu".into(), HostMark::Heritage),
                ("debian".into(), HostMark::Circle),
            ]),
            hidden_tool_tabs: BTreeSet::from(["network".into(), "docker".into()]),
            cursor_style: CursorStyle::Beam,
            cursor_blinking: false,
            preview_paste: false,
            highlights: HighlightSettings {
                enabled: true,
                builtins_enabled: false,
                preset: HighlightPreset::Network,
                rules: vec![HighlightRule {
                    pattern: "ERROR|WARN".into(),
                    note: "Needs attention".into(),
                    color: "#ff8800".into(),
                    notify: true,
                    ..HighlightRule::new("")
                }],
            },
            shortcut_overrides: BTreeMap::from([
                ("open-settings".into(), None),
                ("save-file".into(), Some("cmd-alt-s".into())),
            ]),
            disabled_shortcut_keys: BTreeMap::from([("open-settings".into(), "cmd-alt-k".into())]),
            ..Settings::default()
        };
        let serialized = settings.clone().serialize();
        assert_eq!(
            Settings::parse(&serialized.replace("transfer_mode", "upload_mode")),
            settings
        );
        assert_eq!(Settings::parse(&serialized), settings);
    }

    #[test]
    fn old_icon_preferences_keep_ubuntu_and_drop_custom_color() {
        let old = Settings::parse(
            r#"host_icon_style = "custom"
ubuntu_icon = "heritage"
host_icon_color = "blue"
show_host_address = true"#,
        );
        assert!(old.show_host_address);
        assert_eq!(old.host_icon_style, HostIconStyle::Brand);
        assert_eq!(old.host_icons["ubuntu"], HostMark::Heritage);
        let saved = old.serialize();
        assert!(!saved.contains("host_icon_color"));
        assert!(!saved.contains("ubuntu_icon"));
    }

    #[test]
    fn unpinned_defaults_and_explicit_all_tabs_round_trip() {
        assert!(Settings::parse("").hidden_tool_tabs.contains("forwarding"));
        let mut s = Settings::default();
        s.hidden_tool_tabs.clear();
        assert!(Settings::parse(&s.serialize()).hidden_tool_tabs.is_empty());
    }
    #[test]
    fn legacy_settings_keep_extended_defaults() {
        let settings = Settings::parse("appearance = \"dark\"\n");
        assert!(!settings.ask_download_destination);
        assert_eq!(settings.transfer_mode, TransferMode::Auto);
        assert!(!settings.show_host_address);
        assert!(settings.host_icons.is_empty());
        assert_eq!(settings.host_icon_style, HostIconStyle::Brand);
        assert_eq!(settings.cursor_style, CursorStyle::Block);
        assert!(settings.cursor_blinking);
        assert!(settings.highlights.enabled);
        assert!(settings.highlights.rules.is_empty());
        assert!(settings.highlights.builtins_enabled);
        assert!(settings.shortcut_overrides.is_empty());
    }

    #[test]
    fn keyword_highlighting_defaults_on_and_preserves_explicit_opt_out() {
        assert!(Settings::default().highlights.enabled);
        assert!(Settings::parse("").highlights.enabled);
        let disabled = Settings::parse("highlight_enabled = false");
        assert!(!disabled.highlights.enabled);
        assert_eq!(Settings::parse(&disabled.clone().serialize()), disabled);
    }

    #[test]
    fn untouched_legacy_presets_move_out_of_custom_rules() {
        let legacy = SettingsExtras {
            highlight_enabled: Some(true),
            highlight_rules: default_highlight_rules(Language::English),
            highlight_presets_initialized: true,
            ..SettingsExtras::default()
        };
        let upgraded = Settings::parse(&toml::to_string(&legacy).unwrap());
        assert!(upgraded.highlights.enabled);
        assert!(upgraded.highlights.rules.is_empty());
        assert!(upgraded.highlights.builtins_enabled);
        assert_eq!(Settings::parse(&upgraded.clone().serialize()), upgraded);
    }

    #[test]
    fn older_customized_rules_and_saved_empty_lists_are_preserved() {
        let mut edited = default_highlight_rules(Language::SimplifiedChinese);
        edited[0].note = "My errors".into();
        for rules in [edited, Vec::new()] {
            let legacy = SettingsExtras {
                highlight_enabled: Some(true),
                highlight_rules: rules.clone(),
                highlight_presets_initialized: true,
                ..SettingsExtras::default()
            };
            let upgraded = Settings::parse(&toml::to_string(&legacy).unwrap());
            assert_eq!(upgraded.highlights.rules, rules);
            assert!(!upgraded.highlights.builtins_enabled);
        }
    }

    #[test]
    fn monospace_filter_keeps_fixed_pitch_families_only() {
        for font in [
            "Menlo",
            "Monaco",
            "Courier New",
            "Cascadia Mono",
            "JetBrains Mono",
            "SimSong",
        ] {
            assert!(is_monospace_font(font), "{font}");
        }
        for font in ["Helvetica", "Arial", "PingFang SC", "SimHei"] {
            assert!(!is_monospace_font(font), "{font}");
        }
    }
}
