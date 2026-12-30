//! Absolute row ranges in the scrollback, never a second copy of shell output.
use super::*;
use std::collections::VecDeque;

struct Block {
    id: u64,
    start: i32,
    end: i32,
    folded: bool,
    command: Option<(i32, usize)>,
}

#[derive(Default)]
pub(super) struct Folds {
    blocks: VecDeque<Block>,
    pending: Option<i32>,
    command: Option<(i32, usize)>,
    next: u64,
}

impl Folds {
    pub(super) fn clear(&mut self) {
        self.blocks.clear();
        self.command = None;
        self.pending = None;
    }

    pub(super) fn tracking(&self) -> bool {
        self.command.is_some() || self.pending.is_some() || !self.blocks.is_empty()
    }

    pub(super) fn shift(&mut self, n: i32) {
        if n <= 0 {
            return;
        }
        let shift = |(r, c): (i32, usize)| (r >= n).then_some((r - n, c));
        self.command = self.command.and_then(shift);
        self.pending = self.pending.map(|r| r - n).filter(|r| *r >= 0);
        for b in &mut self.blocks {
            b.command = b.command.and_then(shift);
            b.start -= n;
            b.end -= n;
        }
        while self.blocks.front().is_some_and(|b| b.start < 0) {
            self.blocks.pop_front();
        }
    }

    pub(super) fn mark(&mut self, marker: u8, row: i32, col: usize) {
        while self.blocks.back().is_some_and(|b| b.end > row) {
            self.blocks.pop_back();
        }
        match marker {
            b'A' => {
                self.pending = None;
                self.command = None;
            }
            b'B' => self.command = Some((row, col)),
            b'C' => self.pending = Some(row + i32::from(col != 0)),
            b'D' => {
                if let Some(start) = self
                    .pending
                    .take()
                    .filter(|s| row > *s || (row == *s && self.command.is_some()))
                {
                    if self.blocks.len() == 512 {
                        self.blocks.pop_front();
                    }
                    self.next = self.next.wrapping_add(1);
                    self.blocks.push_back(Block {
                        id: self.next,
                        start,
                        end: row,
                        folded: false,
                        command: self.command.take().filter(|(r, _)| *r < start),
                    });
                }
            }
            _ => {}
        }
    }

    pub(super) fn at(&self, row: i32) -> Option<(u64, bool)> {
        self.blocks
            .iter()
            .rev()
            .find(|b| b.end - b.start >= 2 && row >= b.start - 1 && row < b.end)
            .map(|b| (b.id, b.folded))
    }

    pub(super) fn context(&self, row: i32) -> Option<(u64, bool, bool)> {
        self.blocks
            .iter()
            .rev()
            .find(|b| row >= b.command.map_or(b.start, |p| p.0) && row < b.end)
            .map(|b| (b.id, b.command.is_some(), b.end > b.start))
    }
    pub(super) fn text(&self, id: u64, command: bool, term: &AlacTerm) -> Option<String> {
        let b = self.blocks.iter().find(|b| b.id == id)?;
        let ((first, col), end) = if command {
            (b.command?, b.start)
        } else {
            ((b.start, 0), b.end)
        };
        let base = term.history_size() as i32;
        if first < 0
            || end <= first
            || end > base + term.screen_lines() as i32
            || col >= term.columns()
        {
            return None;
        }
        let text = term.bounds_to_string(
            Point::new(Line(first - base), Column(col)),
            Point::new(Line(end - 1 - base), Column(term.columns() - 1)),
        );
        Some(text.trim_end_matches('\n').to_owned()).filter(|v| !v.is_empty())
    }
    pub(super) fn hidden(&self, row: i32) -> bool {
        self.blocks
            .iter()
            .any(|b| b.folded && (b.start..b.end).contains(&row))
    }

    pub(super) fn any(&self) -> bool {
        self.blocks.iter().any(|b| b.folded)
    }

    pub(super) fn compressed(&self, row: i32) -> i32 {
        row - self
            .blocks
            .iter()
            .filter(|b| b.folded)
            .map(|b| (row - b.start).clamp(0, b.end - b.start - 1))
            .sum::<i32>()
    }

    pub(super) fn bottom(&self, term: &AlacTerm) -> i32 {
        (term.history_size() as i32
            - self
                .blocks
                .iter()
                .filter(|b| b.folded)
                .map(|b| b.end - b.start - 1)
                .sum::<i32>())
        .max(0)
    }

    // Each entry gives the underlying grid line and the number of folded lines.
    pub(super) fn viewport(&self, term: &AlacTerm) -> Vec<(i32, usize)> {
        let history = term.history_size() as i32;
        let height = term.screen_lines();
        let offset = term.grid().display_offset() as i32;
        if term.mode().contains(TermMode::ALT_SCREEN) || !self.any() {
            return (0..height as i32).map(|i| (i - offset, 0)).collect();
        }
        let mut raw = (self.bottom(term) - offset).max(0);
        let mut rows = Vec::with_capacity(height);
        for b in self.blocks.iter().filter(|b| b.folded) {
            if raw > b.start {
                raw += b.end - b.start - 1;
                continue;
            }
            while raw < b.start && rows.len() < height {
                rows.push((raw - history, 0));
                raw += 1;
            }
            if rows.len() == height {
                return rows;
            }
            rows.push((raw - history, (b.end - b.start) as usize));
            raw = b.end;
        }
        while rows.len() < height && raw < history + height as i32 {
            rows.push((raw - history, 0));
            raw += 1;
        }
        rows
    }

    pub(super) fn toggle(&mut self, term: &mut AlacTerm, id: Option<u64>) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let old = term.grid().display_offset() as i32;
        let anchor = self.viewport(term)[0].0 + term.history_size() as i32;
        for b in &mut self.blocks {
            if id == Some(b.id) {
                b.folded = !b.folded;
            } else if id.is_none() {
                b.folded = false;
            }
        }
        if old > 0 {
            let new = (self.bottom(term) - self.compressed(anchor)).max(0);
            term.scroll_display(Scroll::Delta(new - old));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_marked_command_and_folded_output() {
        let mut t = Terminal::new(40, 8);
        t.feed(b"$ \x1b]133;B\x07docker ps\r\n\x1b]133;C\x07one\r\ntwo\r\n\x1b]133;D;0\x07$ ");
        let (id, cmd, out) = t.folds.context(0).unwrap();
        assert!(cmd && out);
        t.folds.toggle(&mut t.term.lock(), Some(id));
        assert_eq!(
            t.folds.text(id, true, &t.term.lock()).as_deref(),
            Some("docker ps")
        );
        assert_eq!(
            t.folds.text(id, false, &t.term.lock()).as_deref(),
            Some("one\ntwo")
        );
    }
    #[test]
    fn fold_projects_history_and_keeps_live_prompt() {
        let mut t = Terminal::new(24, 4);
        t.feed(b"$ run\r\n\x1b]133;");
        t.feed(b"C\x071\r\n2\r\n3\r\n4\r\n\x1b]133;D;0\x07$ ");
        let id = t.folds.at(0).unwrap().0;
        t.folds.toggle(&mut t.term.lock(), Some(id));
        t.scroll(10);
        assert_eq!(
            t.folds.viewport(&t.term.lock()),
            vec![(-2, 0), (-1, 4), (3, 0)]
        );
        let (a, b) = t.select_all_range();
        assert!(!t.selected_text(a, b).unwrap().contains('3'));
        t.folds.toggle(&mut t.term.lock(), None);
        assert!(t.selected_text(a, b).unwrap().contains('3'));
    }
    #[test]
    fn alternate_screen_and_reflow_do_not_hide_live_output() {
        let mut t = Terminal::new(24, 6);
        t.feed(b"$ run\r\n\x1b]633;C\x071\r\n2\r\n");
        assert!(!t.folds.any());
        assert!(t.folds.at(1).is_none());
        t.feed(b"\x1b]633;D;1\x07$ ");
        let id = t.folds.at(1).unwrap().0;
        t.folds.toggle(&mut t.term.lock(), Some(id));
        t.feed(b"\x1b[?1049h");
        assert_eq!(t.folds.viewport(&t.term.lock())[1], (1, 0));
        t.feed(b"\x1b[?1049l");
        assert_eq!(t.folds.viewport(&t.term.lock())[1], (1, 2));
        t.resize(18, 6);
        assert!(!t.folds.tracking());
    }

    #[test]
    fn adjacent_ranges_and_eviction() {
        let mut f = Folds::default();
        for start in [1, 6] {
            f.mark(b'C', start, 0);
            f.mark(b'D', start + 4, 0);
        }
        let t = Terminal::new(20, 12);
        let mut term = t.term.lock();
        for i in [1, 2] {
            f.toggle(&mut term, Some(i));
        }
        assert_eq!(
            f.viewport(&term),
            vec![(0, 0), (1, 4), (5, 0), (6, 4), (10, 0), (11, 0)]
        );
        f.shift(2);
        assert_eq!(f.at(4), Some((2, true)));
        assert!(!f.hidden(0));
    }
}
