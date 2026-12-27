use std::collections::VecDeque;

use alacritty_terminal::vte::ansi::Rgb;
use regex::Regex;

use super::theme::{Palette, to_hsla};
use crate::i18n::Language;
use crate::settings::{HighlightRule, HighlightSettings, parse_hex_color};

#[derive(Clone, Debug)]
pub struct CompiledRule {
    regex: Regex,
    color: Rgb,
    dark_color: Rgb,
    light_color: Rgb,
    night_color: Rgb,
    note: String,
    notify: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HighlightSet {
    rules: Vec<CompiledRule>,
}

impl HighlightSet {
    pub fn from_settings(settings: &HighlightSettings, language: Language) -> Self {
        if !settings.enabled {
            return Self::default();
        }
        let mut active = Self::new(&settings.rules);
        if settings.builtins_enabled {
            let builtins: Vec<_> = settings
                .preset
                .rules(language)
                .map(|(rule, _)| rule)
                .collect();
            let mut compiled = Self::new(&builtins);
            for rule in &mut compiled.rules {
                // Map presets only. User rules retain their chosen ink on all themes.

                let ink = rule.color;
                let preset = |ansi: &[Rgb; 16]| match (ink.r, ink.g, ink.b) {
                    (0xe1, 0x46, 0x46) => ansi[1],
                    (0x22, 0x91, 0x3e) => ansi[2],
                    (0x7b, 0x83, 0x12) => ansi[3],
                    (0x18, 0x88, 0xa3) => ansi[6],
                    (0xaf, 0x70, 0x07) => ansi[11],
                    (0x5f, 0x74, 0xe8) => ansi[5],
                    _ => ink,
                };
                rule.light_color = preset(&Palette::WQSHELL_LIGHT.ansi);
                rule.night_color = preset(&Palette::WQSHELL_DARK.ansi);
                rule.dark_color = match rule.color {
                    Rgb {
                        r: 0x18,
                        g: 0x88,
                        b: 0xa3,
                    } => rgb(0x80deef),
                    Rgb {
                        r: 0xaf,
                        g: 0x70,
                        b: 0x07,
                    } => rgb(0xffd18a),
                    Rgb {
                        r: 0x5f,
                        g: 0x74,
                        b: 0xe8,
                    } => rgb(0xbdc9ff),
                    color => color,
                };
            }
            active.rules.extend(compiled.rules);
        }
        active
    }

    pub fn new(rules: &[HighlightRule]) -> Self {
        Self {
            rules: rules
                .iter()
                .filter(|rule| rule.enabled && rule.valid_pattern() && rule.valid_color())
                .filter_map(|rule| {
                    let color = rgb(parse_hex_color(&rule.color)?);
                    Some(CompiledRule {
                        regex: Regex::new(&rule.pattern).ok()?,
                        color,
                        dark_color: color,
                        light_color: color,
                        night_color: color,
                        note: rule.note.clone(),
                        notify: rule.notify,
                    })
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn rows(&self, lines: &[String]) -> Vec<Vec<Option<Rgb>>> {
        self.rows_for_background(lines, false)
    }

    pub(crate) fn rows_for_palette(
        &self,
        lines: &[String],
        palette: &Palette,
    ) -> Vec<Vec<Option<Rgb>>> {
        if *palette == Palette::WQSHELL_LIGHT {
            self.paint_rows(lines, |rule| rule.light_color)
        } else if *palette == Palette::WQSHELL_DARK {
            self.paint_rows(lines, |rule| rule.night_color)
        } else {
            self.rows_for_background(lines, to_hsla(palette.background).l < 0.5)
        }
    }

    pub(crate) fn rows_for_background(
        &self,
        lines: &[String],
        dark_background: bool,
    ) -> Vec<Vec<Option<Rgb>>> {
        self.paint_rows(lines, |rule| {
            if dark_background {
                rule.dark_color
            } else {
                rule.color
            }
        })
    }

    fn paint_rows(
        &self,
        lines: &[String],
        ink: impl Fn(&CompiledRule) -> Rgb,
    ) -> Vec<Vec<Option<Rgb>>> {
        let mut colors: Vec<_> = lines
            .iter()
            .map(|line| vec![None; line.chars().count()])
            .collect();
        if self.rules.is_empty() {
            return colors;
        }
        let text = lines.join("\n");
        for rule in self.rules.iter().rev() {
            let color = ink(rule);
            for found in rule.regex.find_iter(&text) {
                paint_range(lines, &mut colors, found.start(), found.end(), color);
            }
        }
        colors
    }

    pub fn notification(&self, lines: &[String]) -> Option<String> {
        for rule in &self.rules {
            if !rule.notify {
                continue;
            }
            let text = lines.join("\n");
            if let Some(found) = rule.regex.find(&text) {
                let line = text[..found.start()]
                    .bytes()
                    .filter(|byte| *byte == b'\n')
                    .count()
                    + 1;
                let detail = lines.get(line - 1).cloned().unwrap_or_default();
                return Some(if rule.note.is_empty() {
                    detail.to_string()
                } else {
                    format!("{}: {detail}", rule.note)
                });
            }
        }
        None
    }
}

fn paint_range(
    lines: &[String],
    colors: &mut [Vec<Option<Rgb>>],
    start: usize,
    end: usize,
    color: Rgb,
) {
    let mut offset = 0;
    for (row, line) in lines.iter().enumerate() {
        let row_end = offset + line.len();
        let match_start = start.max(offset);
        let match_end = end.min(row_end);
        if match_start < match_end {
            let first = line[..match_start - offset].chars().count();
            let last = line[..match_end - offset].chars().count();
            for cell in &mut colors[row][first..last] {
                *cell = Some(color);
            }
        }
        offset = row_end + 1;
    }
}

fn rgb(value: u32) -> Rgb {
    Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

#[derive(Default)]
pub struct NotificationHistory {
    entries: VecDeque<(String, std::time::Instant)>,
}

impl NotificationHistory {
    pub fn should_notify(&mut self, key: String) -> bool {
        let now = std::time::Instant::now();
        while self
            .entries
            .front()
            .is_some_and(|(_, at)| now.duration_since(*at).as_secs() > 300)
        {
            self.entries.pop_front();
        }
        if self.entries.iter().any(|(existing, _)| existing == &key) {
            return false;
        }
        self.entries.push_back((key, now));
        while self.entries.len() > 64 {
            self.entries.pop_front();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::HighlightRule;

    #[test]
    fn dark_background_lightens_builtin_colors_only() {
        let mut settings = HighlightSettings {
            enabled: true,
            builtins_enabled: true,
            ..HighlightSettings::default()
        };
        let lines = ["192.0.2.10 09:12:03 8080".into()];
        let active = HighlightSet::from_settings(&settings, Language::English);
        let paper = active.rows_for_palette(&lines, &super::Palette::WQSHELL_LIGHT);
        assert_eq!(paper[0][0], Some(rgb(0x087c87)));
        assert_eq!(paper[0][11], Some(rgb(0x8b5000)));
        assert_eq!(paper[0][20], Some(rgb(0x8250df)));
        let night = active.rows_for_palette(&lines, &super::Palette::WQSHELL_DARK);
        assert_eq!(night[0][0], Some(rgb(0x72c1c3)));
        assert_eq!(night[0][11], Some(rgb(0xebcb8b)));
        assert_eq!(night[0][20], Some(rgb(0xb39ddb)));
        let dark = active.rows_for_background(&lines, true);
        assert_eq!(dark[0][0], Some(rgb(0x80deef)));
        assert_eq!(dark[0][11], Some(rgb(0xffd18a)));
        assert_eq!(dark[0][20], Some(rgb(0xbdc9ff)));
        assert_eq!(active.rows(&lines)[0][0], Some(rgb(0x1888a3)));

        settings.rules.push(HighlightRule {
            color: "#1888a3".into(),
            ..HighlightRule::new("192")
        });
        let active = HighlightSet::from_settings(&settings, Language::English);
        assert_eq!(
            active.rows_for_palette(&lines, &super::Palette::WQSHELL_DARK)[0][0],
            Some(rgb(0x1888a3))
        );
        assert_eq!(
            active.rows_for_palette(&lines, &super::Palette::WQSHELL_LIGHT)[0][0],
            Some(rgb(0x1888a3))
        );
        assert_eq!(
            active.rows_for_background(&lines, true)[0][0],
            Some(rgb(0x1888a3))
        );
    }

    #[test]
    fn earlier_rules_win_overlaps() {
        let set = HighlightSet::new(&[
            HighlightRule::new("ERROR"),
            HighlightRule {
                color: "#00ff00".into(),
                ..HighlightRule::new("connection")
            },
        ]);
        let colors = set.rows(&["ERROR connection".into()]);
        assert_eq!(colors[0][0], Some(rgb(0xe14646)));
        assert_eq!(colors[0][6], Some(rgb(0x00ff00)));
    }

    #[test]
    fn builtins_color_output_without_custom_rules_and_yield_to_custom_rules() {
        let mut settings = HighlightSettings {
            enabled: true,
            ..HighlightSettings::default()
        };
        let lines = ["ERROR WARN".to_owned()];
        let active =
            |settings: &HighlightSettings| HighlightSet::from_settings(settings, Language::English);
        let colors = active(&settings).rows(&lines);
        assert_eq!(colors[0][0], Some(rgb(0xe14646)));
        assert_eq!(colors[0][6], Some(rgb(0x7b8312)));
        assert!(active(&settings).notification(&lines).is_none());

        settings.rules.push(HighlightRule {
            color: "#00ff00".into(),
            ..HighlightRule::new("ERROR")
        });
        let colors = active(&settings).rows(&lines);
        assert_eq!(colors[0][0], Some(rgb(0x00ff00)));
        assert_eq!(colors[0][6], Some(rgb(0x7b8312)));

        settings.builtins_enabled = false;
        assert_eq!(active(&settings).rows(&lines)[0][6], None);
        settings.enabled = false;
        assert!(active(&settings).is_empty());
    }

    #[test]
    fn presets_change_matching_without_changing_custom_rules() {
        use crate::settings::HighlightPreset;
        let mut settings = HighlightSettings {
            enabled: true,
            ..HighlightSettings::default()
        };
        let lines = ["ERROR 192.0.2.10 8080".into()];
        let marks = |settings: &HighlightSettings| {
            HighlightSet::from_settings(settings, Language::English).rows(&lines)
        };
        assert!(marks(&settings)[0][17].is_some());
        settings.preset = HighlightPreset::Log;
        assert!(marks(&settings)[0][0].is_some());
        assert!(marks(&settings)[0][6].is_none());
        settings.preset = HighlightPreset::Network;
        assert!(marks(&settings)[0][6].is_some());
        assert!(marks(&settings)[0][17].is_none());
    }

    #[test]
    fn built_in_log_levels_match_mixed_case_without_changing_custom_patterns() {
        let settings = HighlightSettings {
            enabled: true,
            preset: crate::settings::HighlightPreset::Log,
            rules: vec![HighlightRule::new(r"\bCUSTOM\b")],
            ..HighlightSettings::default()
        };
        let lines = vec!["warning Failed error custom".into()];
        let marks = HighlightSet::from_settings(&settings, Language::English).rows(&lines);
        assert_eq!(marks[0][0], Some(rgb(0x7b8312)));
        assert_eq!(marks[0][8], Some(rgb(0xe14646)));
        assert_eq!(marks[0][15], Some(rgb(0xe14646)));
        assert_eq!(marks[0][21], None);
    }

    #[test]
    fn invalid_rules_are_ignored() {
        let set = HighlightSet::new(&[
            HighlightRule::new("["),
            HighlightRule {
                color: "red".into(),
                ..HighlightRule::new("error")
            },
        ]);
        assert!(set.is_empty());
    }

    #[test]
    fn unicode_matches_map_to_terminal_columns() {
        let set = HighlightSet::new(&[HighlightRule::new("错误")]);
        let colors = set.rows(&["前缀错误后缀".into()]);
        assert_eq!(colors[0].len(), 6);
        assert_eq!(
            &colors[0][2..4],
            &[Some(rgb(0xe14646)), Some(rgb(0xe14646))]
        );
        assert_eq!(colors[0][1], None);
        assert_eq!(colors[0][4], None);
    }

    #[test]
    fn notifications_use_notes_and_deduplicate() {
        let set = HighlightSet::new(&[HighlightRule {
            note: "Deploy".into(),
            notify: true,
            ..HighlightRule::new("ERROR")
        }]);
        let lines = ["ERROR connection failed".into()];
        let message = set.notification(&lines).unwrap();
        assert_eq!(message, "Deploy: ERROR connection failed");
        let mut history = NotificationHistory::default();
        assert!(history.should_notify(message.clone()));
        assert!(!history.should_notify(message));
    }

    #[test]
    fn wrapped_rows_keep_byte_offsets() {
        let set = HighlightSet::new(&[HighlightRule::new(r"alpha\sbeta")]);
        let colors = set.rows(&["alpha".into(), "beta".into()]);
        assert_eq!(colors[0][0], Some(rgb(0xe14646)));
        assert_eq!(colors[1][0], Some(rgb(0xe14646)));
    }
}
