use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use alacritty_terminal::vte::ansi::Rgb;
use regex::Regex;

use super::theme::{Palette, to_hsla};
use crate::i18n::Language;
use crate::settings::{HighlightRule, HighlightSettings, parse_hex_color};

#[derive(Clone, Debug)]
pub struct CompiledRule {
    regex: Regex,
    local: bool,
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
                        local: line_local(&rule.pattern),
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
        self.paint_rows(lines, |rule| rule.ink(palette))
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
        let mut joined = None;
        for rule in &self.rules {
            if !rule.notify {
                continue;
            }
            let text = joined.get_or_insert_with(|| lines.join("\n"));
            if let Some(found) = rule.regex.find(text) {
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

impl CompiledRule {
    fn ink(&self, palette: &Palette) -> Rgb {
        if *palette == Palette::WQSHELL_LIGHT {
            self.light_color
        } else if *palette == Palette::WQSHELL_DARK {
            self.night_color
        } else if to_hsla(palette.background).l < 0.5 {
            self.dark_color
        } else {
            self.color
        }
    }
}

// Only reuse matches where a newline cannot be consumed and where starting
// a new haystack cannot change an anchor or an empty match.
fn line_local(pattern: &str) -> bool {
    use regex_syntax::hir::{Class, Hir, HirKind};
    fn accepts_lf(hir: &Hir) -> bool {
        match hir.kind() {
            HirKind::Literal(l) => l.0.contains(&b'\n'),
            HirKind::Class(Class::Bytes(c)) => {
                c.iter().any(|r| r.start() <= b'\n' && b'\n' <= r.end())
            }
            HirKind::Class(Class::Unicode(c)) => {
                c.iter().any(|r| r.start() <= '\n' && '\n' <= r.end())
            }
            k => k.subs().iter().any(accepts_lf),
        }
    }
    regex_syntax::parse(pattern).is_ok_and(|hir| {
        hir.properties().minimum_len().is_some_and(|n| n > 0)
            && !hir.properties().look_set().contains_anchor()
            && !accepts_lf(&hir)
    })
}

#[derive(Default)]
struct LocalRow {
    // First matching rule wins, even if a viewport-wide rule overlaps it.
    winners: Vec<usize>,
    notify: Option<usize>,
    seen: bool,
}

#[derive(Default)]
pub(super) struct HighlightCache {
    rules: Weak<HighlightSet>,
    local: HashMap<String, LocalRow>,
    previous: Vec<String>,
    palette: Option<Palette>,
    colors: Rc<Vec<Vec<Option<Rgb>>>>,
    message: Option<String>,
    #[cfg(test)]
    scans: usize,
}

type HighlightRows = Rc<Vec<Vec<Option<Rgb>>>>;
impl HighlightCache {
    pub(super) fn render(
        &mut self,
        rules: &Rc<HighlightSet>,
        lines: Vec<String>,
        palette: &Palette,
    ) -> (HighlightRows, Option<String>) {
        if !self.rules.ptr_eq(&Rc::downgrade(rules)) {
            *self = Self {
                rules: Rc::downgrade(rules),
                ..Default::default()
            };
        }
        if self.palette.as_ref() == Some(palette) && self.previous == lines {
            return (self.colors.clone(), self.message.clone());
        }
        // Unusually large frames use the original algorithm and are never retained.
        if lines.len() > 256 || lines.iter().map(String::len).sum::<usize>() > 65536 {
            *self = Self::default();
            return (
                Rc::new(rules.rows_for_palette(&lines, palette)),
                rules.notification(&lines),
            );
        }
        for row in self.local.values_mut() {
            row.seen = false
        }
        let mut notice = None;
        let mut winners = Vec::with_capacity(lines.len());
        let mut observe = |rule: usize, row: usize| {
            notice = Some(notice.map_or((rule, row), |old: (usize, usize)| old.min((rule, row))));
        };
        for (i, line) in lines.iter().enumerate() {
            if !self.local.contains_key(line) {
                #[cfg(test)]
                {
                    self.scans += 1;
                }
                let mut entry = LocalRow {
                    winners: vec![usize::MAX; line.chars().count()],
                    ..Default::default()
                };
                for (idx, rule) in rules
                    .rules
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, r)| r.local)
                {
                    for found in rule.regex.find_iter(line) {
                        let first = line[..found.start()].chars().count();
                        let len = found.as_str().chars().count();
                        entry.winners[first..first + len].fill(idx);
                        if rule.notify {
                            entry.notify = Some(idx);
                        }
                    }
                }
                self.local.insert(line.clone(), entry);
            }
            let entry = self.local.get_mut(line).unwrap();
            entry.seen = true;
            if let Some(idx) = entry.notify {
                observe(idx, i)
            }
            winners.push(entry.winners.clone());
        }
        self.local.retain(|_, entry| entry.seen);
        let mut joined = None;
        let mut starts = Vec::new();
        for (idx, rule) in rules.rules.iter().enumerate().filter(|(_, r)| !r.local) {
            let text = joined.get_or_insert_with(|| {
                let mut offset = 0;
                for line in &lines {
                    starts.push(offset);
                    offset += line.len() + 1;
                }
                lines.join("\n")
            });
            for found in rule.regex.find_iter(text) {
                let start = starts
                    .partition_point(|&offset| offset <= found.start())
                    .saturating_sub(1);
                if rule.notify && start < lines.len() {
                    observe(idx, start)
                }
                for row in start..lines.len() {
                    let offset = starts[row];
                    if offset >= found.end() {
                        break;
                    }
                    let line = &lines[row];
                    let first = found.start().saturating_sub(offset);
                    let last = (found.end() - offset).min(line.len());
                    if first < last {
                        let a = line[..first].chars().count();
                        let b = a + line[first..last].chars().count();
                        for cell in &mut winners[row][a..b] {
                            *cell = (*cell).min(idx)
                        }
                    }
                }
            }
        }
        let inks: Vec<_> = rules.rules.iter().map(|r| r.ink(palette)).collect();
        self.colors = Rc::new(
            winners
                .into_iter()
                .map(|row| row.into_iter().map(|idx| inks.get(idx).copied()).collect())
                .collect(),
        );
        self.message = notice.map(|(idx, row)| {
            let note = &rules.rules[idx].note;
            let detail = &lines[row];
            if note.is_empty() {
                detail.clone()
            } else {
                format!("{note}: {detail}")
            }
        });
        self.previous = lines;
        self.palette = Some(*palette);
        (self.colors.clone(), self.message.clone())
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

    #[test]
    fn incremental_matches_full_for_scroll_overlap_notifications_and_theme() {
        assert!(line_local(r"\bERROR\b"));
        for p in [
            r"\Afoo",
            r"(?m)^foo",
            r"foo\s+bar",
            r"(?s:.*)",
            r"[^a]+",
            r"x\nz",
            r"a*",
        ] {
            assert!(!line_local(p), "{p}")
        }
        let mut cache = HighlightCache::default();
        let mut settings = HighlightSettings {
            enabled: true,
            ..Default::default()
        };
        for (pattern, color) in [
            (r"前缀", "#ff0000"),
            (r"前缀\s+ERROR", "#008866"),
            (r"\bERROR\b", "#ff00ff"),
            (r"(?m)^foo$", "#112233"),
            (r"\Afoo|bar\z", "#ffeedd"),
        ] {
            settings.rules.push(HighlightRule {
                notify: true,
                note: pattern.into(),
                color: color.into(),
                ..HighlightRule::new(pattern)
            });
        }
        let rules = Rc::new(HighlightSet::from_settings(&settings, Language::English));
        let mut lines: Vec<String> = ["foo", "前缀", "ERROR 192.0.2.1", "(12", "MiB)", "", "bar"]
            .map(String::from)
            .into();
        let compare = |cache: &mut HighlightCache, lines: &Vec<String>, p: Palette| {
            let (actual, notice) = cache.render(&rules, lines.clone(), &p);
            assert_eq!(*actual, rules.rows_for_palette(lines, &p));
            assert_eq!(notice, rules.notification(lines));
            actual
        };
        let first = compare(&mut cache, &lines, Palette::WQSHELL_DARK);
        assert!(Rc::ptr_eq(
            &first,
            &compare(&mut cache, &lines, Palette::WQSHELL_DARK)
        ));
        compare(&mut cache, &lines, Palette::WQSHELL_LIGHT);
        assert_eq!(cache.scans, 7);
        lines.remove(0);
        lines.push("WARN".into());
        compare(&mut cache, &lines, Palette::WQSHELL_LIGHT);
        assert_eq!(cache.scans, 8);
        lines[1] = "已完成".into();
        compare(&mut cache, &lines, Palette::WQSHELL_LIGHT);
        assert_eq!(cache.scans, 9);
        let changed = Rc::new(HighlightSet::new(&[HighlightRule::new("WARN")]));
        let (colors, note) = cache.render(&changed, lines.clone(), &Palette::WQSHELL_LIGHT);
        assert_eq!(
            *colors,
            changed.rows_for_palette(&lines, &Palette::WQSHELL_LIGHT)
        );
        assert_eq!(note, None);
        let huge = vec!["WARN".to_string(); 257];
        let (colors, _) = cache.render(&changed, huge.clone(), &Palette::WQSHELL_LIGHT);
        assert_eq!(
            *colors,
            changed.rows_for_palette(&huge, &Palette::WQSHELL_LIGHT)
        );
        assert!(cache.local.is_empty());
    }

    #[test]
    #[ignore = "manual keyword benchmark"]
    fn keyword_benchmark() {
        let rules = Rc::new(HighlightSet::from_settings(
            &HighlightSettings {
                enabled: true,
                ..Default::default()
            },
            Language::English,
        ));
        let p = Palette::WQSHELL_DARK;
        let rows: Vec<_> = (0..2400)
            .map(|i| format!("10:20:30 INFO request {i} 192.0.2.10 ERROR upstream :8080 (12 MiB)"))
            .collect();
        for step in [0, 1, 40] {
            for incremental in [false, true] {
                let mut samples = Vec::new();
                for _ in 0..3 {
                    let mut cache = HighlightCache::default();
                    let start = std::time::Instant::now();
                    for f in 0..60 {
                        let lines = rows[step * f..step * f + 40].to_vec();
                        if incremental {
                            std::hint::black_box(cache.render(&rules, lines, &p));
                        } else {
                            std::hint::black_box((
                                rules.rows_for_palette(&lines, &p),
                                rules.notification(&lines),
                            ));
                        }
                    }
                    samples.push(start.elapsed().as_micros());
                }
                samples.sort();
                eprintln!(
                    "keywords step={step} incremental={incremental} median={} us",
                    samples[1]
                );
            }
        }
    }
}
