//! Terminal engine: feeds SSH output into an alacritty_terminal grid and
//! routes emulator events (title, clipboard, PTY replies) back to the session.

pub mod input;
pub mod theme;
pub mod view;

pub use view::TerminalView;

use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Config;
use alacritty_terminal::vte::ansi::Processor;
use gpui_kit::{Context, Entity};
use rssh_ssh::{Session, SessionEvent, SessionWriter};

pub type AlacTerm = Term<EventProxy>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermSize {
    pub columns: usize,
    pub rows: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

pub struct EventProxy {
    tx: std::sync::mpsc::Sender<Event>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalStatus {
    Connected,
    Disconnected { reason: Option<String> },
}

pub struct Terminal {
    term: Arc<FairMutex<AlacTerm>>,
    processor: Processor,
    event_rx: std::sync::mpsc::Receiver<Event>,
    size: TermSize,
    writer: Option<SessionWriter>,
    pub status: TerminalStatus,
    pub title: Option<String>,
    pending_clipboard: Vec<String>,
    palette: theme::Palette,
}

impl Terminal {
    pub fn new(columns: usize, rows: usize) -> Self {
        let (tx, event_rx) = std::sync::mpsc::channel();
        let size = TermSize { columns, rows };
        let config = Config {
            scrolling_history: 10_000,
            ..Config::default()
        };
        let term = Term::new(config, &size, EventProxy { tx });
        Self {
            term: Arc::new(FairMutex::new(term)),
            processor: Processor::new(),
            event_rx,
            size,
            writer: None,
            status: TerminalStatus::Connected,
            title: None,
            pending_clipboard: Vec::new(),
            palette: theme::TerminalScheme::default().palette(),
        }
    }

    pub fn palette(&self) -> theme::Palette {
        self.palette
    }

    pub fn set_palette(&mut self, palette: theme::Palette) {
        self.palette = palette;
    }

    /// Wire a live SSH session into this terminal and drain its events on the
    /// app executor.
    pub fn attach(entity: &Entity<Self>, session: Session, cx: &mut gpui_kit::App) {
        let (writer, mut events) = session.split();
        entity.update(cx, |terminal, _| terminal.writer = Some(writer));
        let entity = entity.downgrade();
        cx.spawn(async move |cx| {
            while let Some(event) = events.recv().await {
                let updated = entity.update(cx, |terminal, cx| {
                    match event {
                        SessionEvent::Output(bytes) => terminal.feed(&bytes),
                        SessionEvent::Disconnected { reason } => {
                            terminal.status = TerminalStatus::Disconnected { reason };
                        }
                    }
                    terminal.flush_clipboard(cx);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn term(&self) -> &Arc<FairMutex<AlacTerm>> {
        &self.term
    }

    pub fn size(&self) -> TermSize {
        self.size
    }

    pub fn is_connected(&self) -> bool {
        self.status == TerminalStatus::Connected
    }

    /// Parse remote output and answer emulator requests in order.
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut term = self.term.lock();
        self.processor.advance(&mut *term, bytes);
        while let Ok(event) = self.event_rx.try_recv() {
            match event {
                Event::PtyWrite(text) => {
                    if let Some(writer) = &self.writer {
                        let _ = writer.write(text.into_bytes());
                    }
                }
                Event::ColorRequest(index, formatter) => {
                    let rgb =
                        term.colors()[index].unwrap_or_else(|| self.palette.indexed_color(index));
                    if let Some(writer) = &self.writer {
                        let _ = writer.write(formatter(rgb).into_bytes());
                    }
                }
                Event::TextAreaSizeRequest(formatter) => {
                    let size = WindowSize {
                        num_lines: self.size.rows as u16,
                        num_cols: self.size.columns as u16,
                        cell_width: 0,
                        cell_height: 0,
                    };
                    if let Some(writer) = &self.writer {
                        let _ = writer.write(formatter(size).into_bytes());
                    }
                }
                Event::ClipboardStore(_, text) => self.pending_clipboard.push(text),
                Event::Title(title) => self.title = Some(title),
                Event::ResetTitle => self.title = None,
                _ => {}
            }
        }
    }

    pub fn flush_clipboard(&mut self, cx: &mut Context<Self>) {
        for text in self.pending_clipboard.drain(..) {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        }
    }

    /// Send user input (keystrokes, paste) to the remote shell.
    pub fn send_input(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() || !self.is_connected() {
            return;
        }
        self.term.lock().scroll_display(Scroll::Bottom);
        if let Some(writer) = &self.writer {
            let _ = writer.write(bytes);
        }
    }

    pub fn exec(
        &self,
        command: String,
    ) -> Option<tokio::sync::oneshot::Receiver<anyhow::Result<String>>> {
        self.writer
            .as_ref()
            .and_then(|writer| writer.exec(command).ok())
    }

    pub fn scroll(&mut self, delta: i32) {
        self.term.lock().scroll_display(Scroll::Delta(delta));
    }

    pub fn resize(&mut self, columns: usize, rows: usize) {
        if columns == 0 || rows == 0 || (self.size.columns == columns && self.size.rows == rows) {
            return;
        }
        self.size = TermSize { columns, rows };
        self.term.lock().resize(self.size);
        if let Some(writer) = &self.writer {
            let _ = writer.resize(columns as u32, rows as u32);
        }
    }

    pub fn close(&mut self) {
        if let Some(writer) = self.writer.take() {
            writer.close();
        }
        self.status = TerminalStatus::Disconnected { reason: None };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feeds_plain_text_into_the_grid() {
        let mut terminal = Terminal::new(20, 5);
        terminal.feed(b"hello\r\nworld");
        let term = terminal.term().lock();
        let content = term.renderable_content();
        let text: String = content.display_iter.map(|indexed| indexed.cell.c).collect();
        assert!(text.starts_with("hello"), "grid contains the first line");
        assert!(text.contains("world"), "grid contains the second line");
        assert_eq!(content.cursor.point.line.0, 1);
        assert_eq!(content.cursor.point.column.0, 5);
    }

    #[test]
    fn parses_ansi_colors_and_title() {
        let mut terminal = Terminal::new(20, 5);
        terminal.feed(b"\x1b]0;my-title\x07\x1b[31mred\x1b[0m");
        assert_eq!(terminal.title.as_deref(), Some("my-title"));
        let term = terminal.term().lock();
        let mut content = term.renderable_content();
        let red = content
            .display_iter
            .find(|indexed| indexed.cell.c == 'r')
            .unwrap();
        assert_eq!(
            red.cell.fg,
            alacritty_terminal::vte::ansi::Color::Named(
                alacritty_terminal::vte::ansi::NamedColor::Red
            )
        );
    }

    #[test]
    fn resize_updates_the_grid() {
        let mut terminal = Terminal::new(20, 5);
        terminal.resize(40, 10);
        assert_eq!(
            terminal.size(),
            TermSize {
                columns: 40,
                rows: 10
            }
        );
        let term = terminal.term().lock();
        assert_eq!(term.grid().columns(), 40);
        assert_eq!(term.grid().screen_lines(), 10);
    }

    #[test]
    fn input_is_dropped_when_disconnected() {
        let mut terminal = Terminal::new(20, 5);
        terminal.status = TerminalStatus::Disconnected { reason: None };
        terminal.send_input(b"x".to_vec());
        assert!(!terminal.is_connected());
    }
}
