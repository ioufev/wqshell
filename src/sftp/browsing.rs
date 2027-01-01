use super::*;
use std::collections::{HashSet, VecDeque};
#[derive(Default)]
pub(super) struct Browsing {
    pub(super) marks: HashSet<String>,
    pub(super) history: VecDeque<Position>,
}
pub(super) struct Position {
    pub(super) path: String,
    first: String,
    y: f32,
    pub(super) order: FileOrder,
    selected: Option<String>,
}
impl SftpView {
    pub(super) fn leave_directory(&mut self) {
        let pane = &self.remote;
        self.browsing.marks.clear();
        if pane.path.is_empty() {
            return;
        }
        let offset = -self.remote_scroll.offset().y.as_f32();
        let first = (offset / 28.).floor() as usize;
        self.browsing.history.retain(|p| p.path != pane.path);
        self.browsing.history.push_front(Position {
            path: pane.path.clone(),
            first: pane
                .entries
                .get(first)
                .map(|e| e.path.clone())
                .unwrap_or_default(),
            y: offset % 28.,
            order: self.file_order,
            selected: pane
                .selected
                .and_then(|i| pane.entries.get(i))
                .map(|e| e.path.clone()),
        });
        self.browsing.history.truncate(32);
    }
    pub(super) fn restore_position(&mut self, from: &str) -> Option<String> {
        let pane = &self.remote;
        let child = parent_path(from)
            .filter(|p| p == &pane.path)
            .map(|_| from.to_owned());
        let Some(p) = self.browsing.history.iter().find(|p| p.path == pane.path) else {
            return child;
        };
        let chosen = child.or_else(|| p.selected.clone());
        let mut first = pane
            .entries
            .iter()
            .position(|e| e.path == p.first)
            .unwrap_or(0);
        if let Some(i) = pane
            .entries
            .iter()
            .position(|e| Some(&e.path) == chosen.as_ref())
        {
            let height = self.remote_scroll.bounds().size.height.as_f32();
            if i < first || (i - first + 1) as f32 * 28. > height {
                first = i.saturating_sub(2);
            }
        }
        self.remote_scroll
            .set_offset(point(px(0.), px(-(first as f32 * 28. + p.y))));
        chosen
    }
    pub(super) fn select_entry(&mut self, i: usize, mods: Modifiers) {
        select(&mut self.remote, &mut self.browsing.marks, i, mods)
    }
    pub(super) fn multi_summary(&self) -> Option<String> {
        let n = self.browsing.marks.len();
        if n < 2 {
            return None;
        }
        let mut dirs = 0;
        let mut bytes = 0u64;
        for e in self
            .remote
            .entries
            .iter()
            .filter(|e| self.browsing.marks.contains(&e.path))
        {
            if e.is_dir {
                dirs += 1;
            } else {
                bytes = bytes.saturating_add(e.size);
            }
        }
        let size = format_size(bytes);
        let files = n - dirs;
        Some(if rust_i18n::locale().starts_with("zh") {
            format!("已选 {n} 项 · {files} 个文件 · {dirs} 个文件夹 · 文件共 {size}")
        } else {
            format!("{n} selected · Files {files} · Folders {dirs} · File size {size}")
        })
    }
}

fn select(pane: &mut Pane, marks: &mut HashSet<String>, i: usize, mods: Modifiers) {
    let Some(entry) = pane.entries.get(i) else {
        return;
    };

    if mods.shift
        && let Some(start) = pane.selected.filter(|s| *s < pane.entries.len())
    {
        marks.clear();
        marks.extend(
            pane.entries[start.min(i)..=start.max(i)]
                .iter()
                .map(|e| e.path.clone()),
        );
    } else if mods.control || mods.platform {
        if marks.is_empty()
            && let Some(e) = pane.selected.and_then(|s| pane.entries.get(s))
        {
            marks.insert(e.path.clone());
        }
        if !marks.insert(entry.path.clone()) {
            marks.remove(&entry.path);
        }
        pane.selected = if marks.contains(&entry.path) {
            Some(i)
        } else {
            pane.entries.iter().position(|e| marks.contains(&e.path))
        };
    } else {
        marks.clear();
        pane.selected = Some(i);
    }
    if marks.len() < 2 {
        marks.clear();
    }
}

#[core::prelude::v1::test]
fn range_toggle_and_clear() {
    let mut pane = Pane::new("/".into());
    pane.entries = (0..5)
        .map(|i| FileEntry::created(format!("/{i}"), false))
        .collect();
    let mut marks = HashSet::new();
    select(&mut pane, &mut marks, 3, Modifiers::default());
    select(
        &mut pane,
        &mut marks,
        1,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    assert_eq!(marks.len(), 3);
    select(
        &mut pane,
        &mut marks,
        2,
        Modifiers {
            platform: true,
            ..Default::default()
        },
    );
    assert!(!marks.contains("/2"));
    assert_eq!(marks.len(), 2);
    select(
        &mut pane,
        &mut marks,
        1,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    assert_eq!(pane.selected, Some(3));
    assert!(marks.is_empty());
    select(
        &mut pane,
        &mut marks,
        3,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    assert_eq!(pane.selected, None);
}
