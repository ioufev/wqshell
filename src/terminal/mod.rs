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
use alacritty_terminal::index::{Column, Line, Point};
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
    working_directory: Option<String>,
    osc7: Osc7Detector,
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
            working_directory: None,
            osc7: Osc7Detector::default(),
        }
    }

    pub fn working_directory(&self) -> Option<String> {
        self.working_directory.clone()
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
        self.osc7.observe(bytes);
        self.processor.advance(&mut *term, bytes);
        if let Some(path) = self.osc7.take_directory() {
            self.working_directory = Some(path);
        }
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

    pub fn select_all_range(&self) -> (Point, Point) {
        let term = self.term.lock();
        (
            Point::new(term.topmost_line(), Column(0)),
            Point::new(term.bottommost_line(), Column(term.columns())),
        )
    }

    pub fn selected_text(&self, start: Point, end: Point) -> Option<String> {
        let (start, end) = normalize_selection(start, end)?;
        let term = self.term.lock();
        let first_line = start.line.0.max(term.topmost_line().0);
        let last_line = end.line.0.min(term.bottommost_line().0);
        if first_line > last_line {
            return None;
        }
        let mut text = String::new();
        for line in first_line..=last_line {
            let first = if line == start.line.0 {
                start.column.0.min(term.columns())
            } else {
                0
            };
            let last = if line == end.line.0 {
                end.column.0.clamp(0, term.columns())
            } else {
                term.columns()
            };
            let row = &term.grid()[Line(line)];
            let mut row_text = String::new();
            for column in first..last {
                let cell = &row[Column(column)];
                if !cell.flags.intersects(
                    alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER
                        | alacritty_terminal::term::cell::Flags::HIDDEN,
                ) {
                    row_text.push(cell.c);
                    if let Some(zerowidth) = cell.zerowidth() {
                        row_text.extend(zerowidth);
                    }
                }
            }
            text.push_str(row_text.trim_end_matches(' '));
            if line != end.line.0 {
                text.push('\n');
            }
        }
        while text.ends_with('\n') {
            text.pop();
        }
        (!text.is_empty()).then_some(text)
    }

    pub fn clear_screen(&mut self) {
        let mut term = self.term.lock();
        self.processor.advance(&mut *term, b"\x1b[H\x1b[2J\x1b[3J");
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

pub fn normalize_selection(start: Point, end: Point) -> Option<(Point, Point)> {
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    (start != end).then_some((start, end))
}

#[derive(Default)]
struct Osc7Detector {
    sequence: Vec<u8>,
    directory: Option<String>,
}

impl Osc7Detector {
    fn observe(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.sequence.is_empty() {
                if byte == b'\x1b' {
                    self.sequence.push(byte);
                }
                continue;
            }
            self.sequence.push(byte);
            if self.sequence == b"\x1b]" {
                continue;
            }
            if self.sequence.len() == 2 {
                self.sequence.clear();
                continue;
            }
            let complete = byte == b'\x07'
                || (self.sequence.len() >= 2
                    && self.sequence[self.sequence.len() - 2..] == *b"\x1b\\");
            if !complete {
                if self.sequence.len() > 4096 {
                    self.sequence.clear();
                }
                continue;
            }
            let end = if byte == b'\x07' {
                self.sequence.len() - 1
            } else {
                self.sequence.len() - 2
            };
            if self.sequence.starts_with(b"\x1b]7;")
                && let Some(path) = osc7_path(&self.sequence[4..end])
            {
                self.directory = Some(path);
            }
            self.sequence.clear();
        }
    }

    fn take_directory(&mut self) -> Option<String> {
        self.directory.take()
    }
}

fn osc7_path(uri: &[u8]) -> Option<String> {
    let uri = std::str::from_utf8(uri).ok()?.strip_prefix("file://")?;
    let path = uri.split_once('/').map(|(_, path)| path)?;
    let mut decoded = Vec::with_capacity(path.len());
    let bytes = path.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    let path = format!("/{}", String::from_utf8(decoded).ok()?);
    (path.starts_with('/') && !path.contains('\0')).then_some(path)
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
    fn tracks_osc7_working_directories_across_output_chunks() {
        let mut terminal = Terminal::new(20, 5);
        terminal.feed(b"before\x1b]7;file://server/home/deploy/app");
        terminal.feed(b"%20logs\x07after");
        assert_eq!(
            terminal.working_directory(),
            Some("/home/deploy/app logs".into())
        );
    }

    #[test]
    fn osc7_paths_reject_other_schemes_and_decode_escapes() {
        assert_eq!(
            osc7_path(b"file://localhost/tmp/a%2Fb"),
            Some("/tmp/a/b".into())
        );
        assert_eq!(osc7_path(b"file://localhost/"), Some("/".into()));
        assert_eq!(osc7_path(b"https://localhost/tmp"), None);
        assert_eq!(osc7_path(b"file://localhost/tmp/%ZZ"), None);
    }

    #[test]
    fn osc7_supports_string_terminators_and_ignores_other_escape_sequences() {
        let mut terminal = Terminal::new(20, 5);
        terminal.feed(b"\x1b[31mred\x1b]7;file://server/tmp/project\x1b\\\x1b[0m");
        assert_eq!(terminal.working_directory(), Some("/tmp/project".into()));
    }

    #[test]
    fn copies_selection_in_either_direction() {
        let mut terminal = Terminal::new(20, 3);
        terminal.feed(b"hello world\r\nsecond line");
        let start = Point::new(Line(0), Column(6));
        let end = Point::new(Line(1), Column(2));
        assert_eq!(terminal.selected_text(start, end), Some("world\nse".into()));
        assert_eq!(
            terminal.selected_text(end, start),
            terminal.selected_text(start, end)
        );
        assert_eq!(
            terminal.selected_text(start, Point::new(Line(0), Column(5))),
            None
        );
    }

    #[test]
    fn select_all_includes_scrollback_and_the_visible_screen() {
        let mut terminal = Terminal::new(8, 2);
        for index in 0..6 {
            terminal.feed(format!("line {index}\r\n").as_bytes());
        }
        let (start, end) = terminal.select_all_range();
        let text = terminal.selected_text(start, end).unwrap();
        assert_eq!(text, "line 0\nline 1\nline 2\nline 3\nline 4\nline 5");
    }

    #[test]
    fn clear_erases_the_screen_and_scrollback() {
        let mut terminal = Terminal::new(20, 3);
        for index in 0..8 {
            terminal.feed(format!("line {index}\r\n").as_bytes());
        }
        terminal.clear_screen();
        let term = terminal.term().lock();
        assert_eq!(term.history_size(), 0);
        assert_eq!(term.grid().cursor.point, Point::new(Line(0), Column(0)));
        drop(term);
        let (start, end) = terminal.select_all_range();
        assert!(terminal.selected_text(start, end).is_none());
    }

    #[test]
    fn input_is_dropped_when_disconnected() {
        let mut terminal = Terminal::new(20, 5);
        terminal.status = TerminalStatus::Disconnected { reason: None };
        terminal.send_input(b"x".to_vec());
        assert!(!terminal.is_connected());
    }
}
