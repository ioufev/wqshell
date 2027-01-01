use super::*;
use alacritty_terminal::{
    index::Direction,
    term::search::{RegexIter, RegexSearch},
};
use gpui_kit::{AppContext as _, component::Selectable as _};
use gpui_kit::{
    Focusable as _,
    component::input::{Escape, Input, InputEvent, InputState},
};

pub(super) struct Find {
    input: Entity<InputState>,
    _subscription: Subscription,
    regex: bool,
    case: bool,
    invalid: bool,
    hits: Vec<(GridPoint, GridPoint)>,
    index: usize,
    revision: u64,
}

fn matches(
    term: &super::super::AlacTerm,
    pattern: &str,
    case: bool,
    regex: bool,
) -> Option<Vec<(GridPoint, GridPoint)>> {
    if pattern.is_empty() {
        return Some(vec![]);
    }
    let pattern = if regex {
        pattern.to_owned()
    } else {
        regex::escape(pattern)
    };
    let flags = if case { "-i" } else { "i" };
    let mut search = RegexSearch::new(&format!("(?{flags}:{pattern})")).ok()?;
    let start = GridPoint::new(term.topmost_line(), Column(0));
    let end = GridPoint::new(term.bottommost_line(), term.last_column());
    // Keep the most recent matches when a broad query fills the result budget.
    let mut hits = RegexIter::new(end, start, Direction::Left, term, &mut search)
        .take(10001)
        .map(|m| {
            let mut end = *m.start().max(m.end());
            if term.grid()[end].flags.contains(Flags::WIDE_CHAR) {
                end.column.0 += 1;
            }
            end.column.0 += 1;
            (*m.start().min(m.end()), end)
        })
        .collect::<Vec<_>>();
    hits.reverse();
    Some(hits)
}

impl TerminalView {
    pub(super) fn find_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.selected_text(cx) else {
            return;
        };
        self.selection_toolbar = None;
        self.show_find(w, cx);
        if let Some(find) = &mut self.find {
            find.regex = false;
            find.input
                .update(cx, |input, cx| input.set_value(text, w, cx));
            self.find_step(0, cx);
        }
    }

    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .selected_text(cx)
            .is_some_and(|s| !s.is_empty() && s.len() <= 4096 && !s.contains(['\r', '\n']))
        {
            self.find_selection(window, cx)
        } else {
            self.show_find(window, cx)
        }
    }
    fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.read(cx).folds.any() {
            self.toggle_fold(None, cx);
        }
        let find = self.find.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search terminal")));
            let subscription =
                cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.find_step(0, cx),
                    InputEvent::PressEnter { shift, .. } => {
                        this.find_step(if *shift { -1 } else { 1 }, cx)
                    }
                    _ => {}
                });
            Find {
                input,
                _subscription: subscription,
                regex: false,
                case: false,
                invalid: false,
                hits: vec![],
                index: 0,
                revision: 0,
            }
        });
        find.input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn find_step(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(f) = &mut self.find else { return };
        let terminal = self.terminal.read(cx);
        let mut term = terminal.term().lock();
        if step == 0 || terminal.revision != f.revision {
            let result = matches(
                &term,
                &f.input.read(cx).value().to_string(),
                f.case,
                f.regex,
            );
            f.invalid = result.is_none();
            f.hits = result.unwrap_or_default();
            f.index = f.hits.len().saturating_sub(1);
            f.revision = terminal.revision;
        } else if !f.hits.is_empty() {
            f.index = (f.index as isize + step).rem_euclid(f.hits.len() as isize) as usize;
        }
        if let Some((hit, _)) = f.hits.get(f.index) {
            let delta =
                term.screen_lines() as i32 / 2 - hit.line.0 - term.grid().display_offset() as i32;
            term.scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
        }
        drop(term);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn find_hit(&self, cx: &App) -> Option<(GridPoint, GridPoint)> {
        let f = self.find.as_ref()?;
        if self.terminal.read(cx).revision != f.revision {
            return None;
        }
        f.hits.get(f.index).copied()
    }

    pub(super) fn find_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let f = self.find.as_ref()?;
        let count = if self.terminal.read(cx).revision != f.revision
            && !f.input.read(cx).value().is_empty()
        {
            t!("Enter to refresh").into_owned()
        } else if f.invalid {
            t!("Invalid regex").into_owned()
        } else if f.hits.is_empty() {
            "0/0".into()
        } else {
            format!(
                "{}/{}{}",
                f.index + 1,
                f.hits.len(),
                if f.hits.len() > 10000 { "+" } else { "" }
            )
        };
        Some(
            h_flex()
                .id("terminal-find-bar")
                .test_support()
                .absolute()
                .top_1()
                .right_1()
                .max_w(relative(1.))
                .w(px(390.))
                .gap_1()
                .p_1()
                .rounded_md()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .on_action(cx.listener(|this, _: &Escape, w, cx| this.close_find(w, cx)))
                .child(div().flex_1().min_w_0().child(Input::new(&f.input).small()))
                .child(
                    div()
                        .id("terminal-find-count")
                        .test_support()
                        .aria_value(count.clone())
                        .text_xs()
                        .child(count),
                )
                .child(
                    Button::new("find-case")
                        .small()
                        .ghost()
                        .label("Aa")
                        .selected(f.case)
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Some(f) = &mut this.find {
                                f.case = !f.case;
                            }
                            this.find_step(0, cx);
                            this.open_find(w, cx)
                        })),
                )
                .child(
                    Button::new("find-regex")
                        .small()
                        .ghost()
                        .label(".*")
                        .selected(f.regex)
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Some(f) = &mut this.find {
                                f.regex = !f.regex;
                            }
                            this.find_step(0, cx);
                            this.open_find(w, cx)
                        })),
                )
                .children(
                    [("find-prev", "↑", -1), ("find-next", "↓", 1)]
                        .into_iter()
                        .map(|(id, label, step)| {
                            Button::new(id)
                                .small()
                                .ghost()
                                .label(label)
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.find_step(step, cx);
                                    this.open_find(w, cx)
                                }))
                        })
                        .collect::<Vec<_>>(),
                )
                .child(
                    Button::new("find-close")
                        .small()
                        .ghost()
                        .label("×")
                        .on_click(cx.listener(|this, _, w, cx| this.close_find(w, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::matches;
    use crate::terminal::Terminal;
    #[test]
    fn searches_history_case_regex_wide_and_wrap() {
        let mut t = Terminal::new(8, 3);
        t.feed("Foo.中文abc\r\nfooX\r\nbar\r\nbaz\r\n".as_bytes());
        let term = t.term().lock();
        assert_eq!(matches(&term, "foo", false, false).unwrap().len(), 2);
        assert_eq!(matches(&term, "foo.", false, false).unwrap().len(), 1);
        assert_eq!(matches(&term, "foo.", true, true).unwrap().len(), 1);
        assert!(matches(&term, "[", false, true).is_none());
        let (start, end) = matches(&term, "中文abc", false, false).unwrap()[0];
        assert!(start.line.0 < 0);
        assert_eq!(start.column.0, 4);
        assert_eq!(end.column.0, 3);
        assert_eq!(
            matches(&term, "中文", false, false).unwrap()[0].1.column.0,
            8
        );
    }
}
