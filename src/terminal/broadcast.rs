use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use alacritty_terminal::term::TermMode;
use gpui_kit::{App, Entity, Keystroke, WeakEntity};

use super::{
    Terminal,
    input::{encode_key, encode_paste},
};

pub(crate) enum Input<'a> {
    Key(&'a Keystroke),
    Text(&'a str),
    Paste(&'a str),
    Tab { backwards: bool },
}

impl Input<'_> {
    fn encode(&self, mode: TermMode) -> Option<Vec<u8>> {
        match self {
            Self::Key(key) => encode_key(key, mode),
            Self::Text(text) => Some(text.as_bytes().to_vec()),
            Self::Paste(text) => Some(encode_paste(text, mode)),
            Self::Tab { backwards: true } => Some(b"\x1b[Z".to_vec()),
            Self::Tab { backwards: false } => Some(vec![b'\t']),
        }
    }
}

pub(crate) struct Member {
    terminal: WeakEntity<Terminal>,
    generation: u64,
}

impl Member {
    pub(crate) fn new(terminal: &Entity<Terminal>, cx: &App) -> Self {
        Self {
            terminal: terminal.downgrade(),
            generation: terminal.read(cx).session_generation(),
        }
    }

    pub(crate) fn live(&self, cx: &App) -> Option<Entity<Terminal>> {
        let terminal = self.terminal.upgrade()?;
        let state = terminal.read(cx);
        (state.is_connected() && state.session_generation() == self.generation).then_some(terminal)
    }
}

pub(crate) type Members = BTreeMap<usize, Member>;

pub(crate) fn sender(
    members: Rc<RefCell<Members>>,
    paused: Rc<Cell<bool>>,
    source: usize,
) -> impl Fn(Input<'_>, &mut App) {
    move |input, cx| {
        if !paused.get() {
            publish(&members.borrow(), source, input, cx);
        }
    }
}

pub(crate) fn publish(members: &Members, source: usize, input: Input<'_>, cx: &mut App) {
    if members
        .get(&source)
        .and_then(|member| member.live(cx))
        .is_none()
    {
        return;
    }
    for (&id, member) in members {
        if id == source {
            continue;
        }
        if let Some(terminal) = member.live(cx) {
            terminal.update(cx, |terminal, cx| {
                let mode = *terminal.term().lock().mode();
                if let Some(bytes) = input.encode(mode) {
                    terminal.send_input(bytes);
                    cx.notify();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Input, TermMode};

    #[test]
    fn paste_respects_the_receiving_terminal_mode() {
        assert_eq!(
            Input::Paste("pwd").encode(TermMode::empty()),
            Some(b"pwd".to_vec())
        );
        assert_eq!(
            Input::Paste("a\nb").encode(TermMode::empty()),
            Some(b"a\nb".to_vec())
        );
        assert_eq!(
            Input::Paste("a\nb").encode(TermMode::BRACKETED_PASTE),
            Some(b"\x1b[200~a\nb\x1b[201~".to_vec())
        );
        assert_eq!(
            Input::Text("终端").encode(TermMode::empty()),
            Some("终端".as_bytes().to_vec())
        );
    }

    #[gpui_kit::test]
    fn input_reaches_only_selected_peers_and_skips_reconnected_sessions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Member, Members, Terminal, publish};
        use crate::terminal::TerminalStatus;
        use alacritty_terminal::grid::Scroll;
        use gpui_kit::AppContext as _;

        cx.update(|cx| {
            let new_terminal = |cx: &mut gpui_kit::App| {
                cx.new(|_| {
                    let mut terminal = Terminal::new(20, 3);
                    terminal.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\n");
                    terminal.term().lock().scroll_display(Scroll::Top);
                    terminal
                })
            };
            let source = new_terminal(cx);
            let target = new_terminal(cx);
            let outside = new_terminal(cx);
            let members =
                Members::from([(0, Member::new(&source, cx)), (1, Member::new(&target, cx))]);

            let offset = |terminal: &gpui_kit::Entity<Terminal>, cx: &gpui_kit::App| {
                terminal.read(cx).term().lock().grid().display_offset()
            };
            assert!(offset(&target, cx) > 0);
            publish(&members, 2, Input::Text("pwd"), cx);
            assert!(offset(&target, cx) > 0);
            publish(&members, 0, Input::Text("pwd"), cx);
            assert_eq!(offset(&target, cx), 0);
            assert!(offset(&source, cx) > 0);
            assert!(offset(&outside, cx) > 0);

            target.update(cx, |target, _| {
                target.close();
                target.status = TerminalStatus::Connected;
                target.term().lock().scroll_display(Scroll::Top);
            });
            publish(&members, 0, Input::Text("pwd"), cx);
            assert!(offset(&target, cx) > 0);
        });
    }
}
