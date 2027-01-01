//! Terminal engine: feeds SSH output into an alacritty_terminal grid and
//! routes emulator events (title, clipboard, PTY replies) back to the session.

pub(crate) mod background;
mod folds;
pub mod highlight;
pub mod input;
mod shell;
pub(crate) use shell::CommandStatus;
pub mod theme;
pub mod view;

pub use shell::{ShellPhase, ShellState};
pub use view::TerminalView;

use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use gpui_kit::{Context, Entity};
use wqshell_ssh::{Session, SessionEvent, SessionWriter};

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
    Reconnecting,
    Disconnected { reason: Option<String> },
}

pub struct Terminal {
    term: Arc<FairMutex<AlacTerm>>,
    processor: Processor,
    unread_rows: usize,
    revision: u64,
    reports: shell::Reports,
    folds: folds::Folds,
    prompts: std::collections::VecDeque<i32>,
    event_rx: std::sync::mpsc::Receiver<Event>,
    size: TermSize,
    writer: Option<SessionWriter>,
    forwarding: Option<wqshell_ssh::ForwardLease>,
    session_generation: u64,
    pub(crate) connected_since: Option<std::time::Instant>,
    pub(super) background: bool,
    transport_lost: bool,
    pub status: TerminalStatus,
    pub title: Option<String>,
    pending_clipboard: Vec<String>,
    palette: theme::Palette,
}

// Drain only data already available. Never hold a keystroke echo for
// another packet. A final packet can overshoot by at most one SSH chunk.
fn output_batch(
    first: SessionEvent,
    events: &mut tokio::sync::mpsc::Receiver<SessionEvent>,
) -> (Vec<u8>, Option<SessionEvent>) {
    let SessionEvent::Output(mut bytes) = first else {
        return (Vec::new(), Some(first));
    };
    for _ in 1..64 {
        if bytes.len() >= wqshell_ssh::OUTPUT_CHUNK_BYTES {
            break;
        }
        match events.try_recv() {
            Ok(SessionEvent::Output(next)) => bytes.extend_from_slice(&next),
            Ok(end) => return (bytes, Some(end)),
            Err(_) => break,
        }
    }
    (bytes, None)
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
            unread_rows: 0,
            revision: 0,
            reports: Default::default(),
            folds: Default::default(),
            prompts: Default::default(),
            event_rx,
            size,
            writer: None,
            forwarding: None,
            session_generation: 0,
            connected_since: None,
            background: false,
            transport_lost: false,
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
        let generation = entity.update(cx, |terminal, cx| {
            terminal.session_generation += 1;
            terminal.reports = Default::default();
            let _ = writer.resize(terminal.size.columns as u32, terminal.size.rows as u32);
            terminal.forwarding = None;
            terminal.writer = Some(writer);
            terminal.connected_since = Some(std::time::Instant::now());
            terminal.status = TerminalStatus::Connected;
            terminal.transport_lost = false;
            cx.notify();
            terminal.session_generation
        });
        let entity = entity.downgrade();
        cx.spawn(async move |cx| {
            use std::time::{Duration, Instant};
            let mut slice = Instant::now();
            let mut processed = 0;
            while let Some(event) = events.recv().await {
                let (bytes, end) = output_batch(event, &mut events);
                processed += bytes.len();
                let updated = entity.update(cx, |terminal, cx| {
                    if terminal.session_generation != generation {
                        return None;
                    }
                    if !bytes.is_empty() {
                        terminal.feed(&bytes);
                    }
                    terminal.flush_clipboard(cx);
                    if let Some(SessionEvent::Disconnected {
                        reason,
                        transport_lost,
                    }) = end
                    {
                        terminal.reports = Default::default();
                        terminal.transport_lost = transport_lost;
                        terminal.writer = None;
                        terminal.status = TerminalStatus::Disconnected { reason };
                    }
                    if terminal.needs_output_notification() {
                        cx.notify();
                    }
                    terminal.is_connected().then_some(terminal.background)
                });
                let Ok(Some(background)) = updated else { break };
                // Even an always-ready channel must return control to GPUI.
                let (budget, millis, delay) = if background {
                    (64 * 1024, 2, 4)
                } else {
                    (128 * 1024, 3, 1)
                };
                if processed >= budget || slice.elapsed() >= Duration::from_millis(millis) {
                    if !events.is_empty() {
                        cx.background_executor()
                            .timer(Duration::from_millis(delay))
                            .await;
                    }
                    slice = Instant::now();
                    processed = 0;
                }
            }
        })
        .detach();
    }

    // Parse every packet. Background output needs an observer only when
    // a command status changes or the transport goes away.
    fn needs_output_notification(&self) -> bool {
        !self.background || !self.is_connected() || self.reports.commands.has_update()
    }

    pub fn term(&self) -> &Arc<FairMutex<AlacTerm>> {
        &self.term
    }

    pub fn size(&self) -> TermSize {
        self.size
    }

    pub(crate) fn session_generation(&self) -> u64 {
        self.session_generation
    }

    pub fn is_connected(&self) -> bool {
        self.status == TerminalStatus::Connected
    }

    /// Passive shell state. Ordinary terminal text never implies a phase.
    pub fn shell_state(&self) -> ShellState {
        self.reports.state
    }

    /// Unverified (authority, absolute path) from OSC 7, 633 or 1337.
    pub fn reported_directory(&self) -> Option<(&str, &str)> {
        self.reports
            .directory
            .as_ref()
            .map(|(host, path)| (host.as_str(), path.as_str()))
    }

    /// Parse remote output and answer emulator requests in order.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.revision = self.revision.wrapping_add(1);
        self.reports.feed(bytes);
        let mut term = self.term.lock();
        let offset = term.grid().display_offset();
        let reading = offset > 0 && !term.mode().contains(TermMode::ALT_SCREEN);
        if !reading {
            self.unread_rows = 0;
        }
        let mut start = 0;
        for (end, marker) in self
            .reports
            .markers
            .iter()
            .copied()
            .chain(std::iter::once((bytes.len(), 0)))
        {
            let history = term.history_size() as i32;
            // Once scrollback fills, history_size stops growing. Track the previous
            // top row by its backing allocation without copying any terminal text.
            let anchor = ((!self.prompts.is_empty() || self.folds.tracking())
                && !term.mode().contains(TermMode::ALT_SCREEN))
            .then(|| std::ptr::from_ref(&term.grid()[Line(0)][Column(0)]));
            self.processor.advance(&mut *term, &bytes[start..end]);
            start = end;
            if term.mode().contains(TermMode::ALT_SCREEN) {
                continue;
            }
            let now = term.history_size() as i32;
            if let Some(anchor) = anchor {
                if now < history {
                    self.prompts.clear();
                    self.folds.clear();
                } else if now == 10_000 && !std::ptr::eq(anchor, &term.grid()[Line(0)][Column(0)]) {
                    // Bound work after large bursts or a screen reset.
                    if let Some(shift) = (1..=now.min(512))
                        .find(|i| std::ptr::eq(anchor, &term.grid()[Line(-*i)][Column(0)]))
                    {
                        self.folds.shift(shift - (now - history));
                        for row in &mut self.prompts {
                            *row -= shift - (now - history);
                        }
                        while self.prompts.front().is_some_and(|row| *row < 0) {
                            self.prompts.pop_front();
                        }
                    } else {
                        self.prompts.clear();
                        self.folds.clear();
                    }
                }
            }
            let row = now + term.grid().cursor.point.line.0;
            self.folds
                .mark(marker, row, term.grid().cursor.point.column.0);
            if marker == b'A' && self.prompts.back() != Some(&row) {
                if self.prompts.len() == 512 {
                    self.prompts.pop_front();
                }
                self.prompts.push_back(row);
            }
        }
        if self.reports.markers.len() > 512 {
            self.folds.clear();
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
        if reading {
            if term.mode().contains(TermMode::ALT_SCREEN) || term.grid().display_offset() == 0 {
                self.unread_rows = 0;
            } else {
                let delta = term.grid().display_offset().saturating_sub(offset);
                let lines = if delta == 0 && term.history_size() == 10000 {
                    bytes.iter().filter(|b| **b == b'\n').count()
                } else {
                    delta
                };
                self.unread_rows = self.unread_rows.saturating_add(lines).min(1000);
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

    // Alacritty returns inclusive bounds. The view uses an exclusive end column.
    fn word_range(&self, mut at: Point) -> (Point, Point) {
        let term = self.term.lock();
        at.line = at.line.clamp(term.topmost_line(), term.bottommost_line());
        at.column.0 = at.column.0.min(term.columns() - 1);
        if term.grid()[at].flags.contains(Flags::WIDE_CHAR_SPACER) {
            at.column.0 = at.column.0.saturating_sub(1);
        }
        if term.semantic_escape_chars().contains(term.grid()[at].c) {
            return (at, Point::new(at.line, Column(at.column.0 + 1)));
        }
        let start = term.semantic_search_left(at);
        let mut end = term.semantic_search_right(at);
        end.column.0 += 1;
        (start, end)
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
        let folded = !term.mode().contains(TermMode::ALT_SCREEN) && self.folds.any();
        for line in first_line..=last_line {
            if folded && self.folds.hidden(line + term.history_size() as i32) {
                continue;
            }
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
                    Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
                ) {
                    row_text.push(cell.c);
                    if let Some(zerowidth) = cell.zerowidth() {
                        row_text.extend(zerowidth);
                    }
                }
            }
            if last == term.columns() && row[Column(last - 1)].flags.contains(Flags::WRAPLINE) {
                text.push_str(&row_text);
                continue;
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
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }

        self.prompts.clear();
        self.folds.clear();
        self.revision = self.revision.wrapping_add(1);
        let last_column = Column(term.columns() - 1);
        let screen_end = Line(term.screen_lines() as i32);
        let grid = term.grid_mut();
        let mut start = grid.cursor.point.line;
        let mut end = start;
        while start > Line(0)
            && grid[start - 1i32][last_column]
                .flags
                .contains(Flags::WRAPLINE)
        {
            start -= 1;
        }
        while end + 1 < screen_end && grid[end][last_column].flags.contains(Flags::WRAPLINE) {
            end += 1;
        }

        // Bring the logical input line to the top before discarding older rows.
        if start > Line(0) {
            grid.scroll_up(&(Line(0)..screen_end), start.0 as usize);
            grid.cursor.point.line -= start.0;
        }
        let first_blank = Line(end.0 - start.0 + 1);
        if first_blank < screen_end {
            grid.reset_region(first_blank..);
        }
        grid.clear_history();
        self.unread_rows = 0;
        term.scroll_display(Scroll::Bottom);
    }

    pub fn send_input(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() || !self.is_connected() {
            return;
        }
        self.unread_rows = 0;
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

    pub(crate) fn session_writer(&self) -> Option<SessionWriter> {
        self.writer.clone()
    }

    pub(crate) fn exec_with_file(
        &self,
        command: String,
        input: std::path::PathBuf,
    ) -> Option<tokio::sync::oneshot::Receiver<anyhow::Result<()>>> {
        self.writer.as_ref()?.exec_with_file(command, input).ok()
    }

    pub fn start_forward(
        &mut self,
        forward: wqshell_ssh::Forward,
    ) -> Option<(u64, tokio::sync::oneshot::Receiver<anyhow::Result<u16>>)> {
        if self.forwarding.is_none() {
            let writer = self.writer.as_ref()?;
            if let Some(transport) = writer.transport() {
                self.forwarding = Some(transport.forwarding());
            } else {
                return writer.start_forward(forward).ok();
            }
        }
        self.forwarding.as_ref()?.start(forward).ok()
    }

    pub fn stop_forward(
        &self,
        id: u64,
    ) -> Option<tokio::sync::oneshot::Receiver<anyhow::Result<()>>> {
        if let Some(lease) = &self.forwarding {
            return lease.stop(id).ok();
        }
        self.writer.as_ref()?.stop_forward(id).ok()
    }

    fn navigate_prompt(&mut self, previous: bool) -> bool {
        let mut term = self.term.lock();
        if self.prompts.is_empty() || term.mode().contains(TermMode::ALT_SCREEN) {
            return false;
        }
        let bottom = self.folds.bottom(&term);
        let top = bottom - term.grid().display_offset() as i32;
        let target = if previous {
            self.prompts
                .iter()
                .map(|r| self.folds.compressed(*r))
                .filter(|r| *r < top)
                .max()
        } else {
            self.prompts
                .iter()
                .map(|r| self.folds.compressed(*r))
                .filter(|r| *r > top)
                .min()
                .or(Some(bottom))
        };
        if let Some(row) = target {
            term.scroll_display(Scroll::Delta(top - row.min(bottom)));
        }
        true
    }

    pub fn scroll(&mut self, delta: i32) {
        let mut term = self.term.lock();
        let delta = if self.folds.any() && !term.mode().contains(TermMode::ALT_SCREEN) {
            delta.min(self.folds.bottom(&term) - term.grid().display_offset() as i32)
        } else {
            delta
        };
        term.scroll_display(Scroll::Delta(delta));
        if term.grid().display_offset() == 0 {
            self.unread_rows = 0;
        }
    }

    pub fn resize(&mut self, columns: usize, rows: usize) {
        if columns == 0 || rows == 0 || (self.size.columns == columns && self.size.rows == rows) {
            return;
        }
        if columns != self.size.columns {
            self.prompts.clear();
            self.folds.clear();
        }
        self.revision = self.revision.wrapping_add(1);
        self.size = TermSize { columns, rows };
        self.term.lock().resize(self.size);
        if let Some(writer) = &self.writer {
            let _ = writer.resize(columns as u32, rows as u32);
        }
    }

    pub(super) fn prepare_reconnected_output(&mut self) {
        self.unread_rows = 0;
        let mut fresh = Self::new(self.size.columns, self.size.rows);
        {
            let mut previous = self.term.lock();
            if previous.mode().contains(TermMode::ALT_SCREEN) {
                previous.swap_alt();
            }
            let mut next = fresh.term.lock();
            std::mem::swap(previous.grid_mut(), next.grid_mut());
            next.grid_mut().saved_cursor = Default::default();
            next.grid_mut().cursor = Default::default();
            next.grid_mut().cursor.point.line = Line(self.size.rows as i32 - 1);
            next.scroll_display(Scroll::Bottom);
        }
        let message = crate::i18n::t!("SSH session reconnected");
        fresh.feed(format!("\r\n── {message} ──\r\n").as_bytes());
        self.term = fresh.term;
        self.processor = fresh.processor;
        self.prompts.clear();
        self.folds.clear();
        self.reports = fresh.reports;
        self.event_rx = fresh.event_rx;
        self.title = None;
        self.pending_clipboard.clear();
    }

    pub(super) fn take_transport_loss(&mut self) -> bool {
        std::mem::take(&mut self.transport_lost)
    }

    pub fn close(&mut self) {
        self.transport_lost = false;
        self.session_generation += 1;
        self.reports = Default::default();
        self.forwarding = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_keeps_output_and_command_events() {
        let mut t = Terminal::new(40, 6);
        t.status = TerminalStatus::Connected;
        t.background = true;
        t.feed(b"background output\r\n");
        assert!(!t.needs_output_notification());
        t.feed(b"\x1b]133;C\x07");
        assert!(t.needs_output_notification());
        t.reports.commands.take_update();
        assert!(!t.needs_output_notification());
        t.feed(b"\x1b]133;D;0\x07");
        assert!(t.needs_output_notification());
        t.reports.commands.take_update();
        t.background = false;
        assert!(t.needs_output_notification());
        assert!(
            t.term()
                .lock()
                .renderable_content()
                .display_iter
                .map(|cell| cell.cell.c)
                .collect::<String>()
                .contains("background output")
        );
        t.background = true;
        t.status = TerminalStatus::Disconnected { reason: None };
        assert!(t.needs_output_notification());
    }

    #[test]
    fn switching_many_sessions_preserves_output_and_foreground_notifications() {
        let mut sessions: Vec<_> = (0..32)
            .map(|_| {
                let mut t = Terminal::new(40, 6);
                t.status = TerminalStatus::Connected;
                t
            })
            .collect();
        for round in 0..128 {
            let visible = round % sessions.len();
            for (id, session) in sessions.iter_mut().enumerate() {
                session.background = id != visible;
                session.feed(format!("session-{id}:round-{round}\r\n").as_bytes());
                assert_eq!(session.needs_output_notification(), id == visible);
            }
        }
        for (id, session) in sessions.iter_mut().enumerate() {
            session.background = false;
            let grid = session.term().lock();
            let text: String = grid
                .renderable_content()
                .display_iter
                .map(|c| c.cell.c)
                .collect();
            for round in 123..128 {
                assert!(text.contains(&format!("session-{id}:round-{round}")));
            }
        }
    }

    #[test]
    fn unread_when_scrolled() {
        let mut t = Terminal::new(20, 3);
        t.feed(b"1\r\n2\r\n3\r\n4\r\n5");
        assert_eq!(t.unread_rows, 0);
        t.scroll(1);
        t.feed(b"\r\n6");
        assert_eq!(t.unread_rows, 1);
        t.scroll(-100000);
        assert_eq!(t.unread_rows, 0);
    }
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
    fn words_and_soft_wraps_in_scrollback() {
        let mut terminal = Terminal::new(10, 3);
        terminal.feed(b"run 192.168.0.1 now\r\nnext\r\nlast");
        let (start, end) = terminal.word_range(Point::new(Line(-1), Column(6)));
        assert_eq!(
            terminal.selected_text(start, end).as_deref(),
            Some("192.168.0.1")
        );
        assert_eq!(
            terminal
                .selected_text(Point::new(Line(1), Column(4)), start)
                .as_deref(),
            Some("192.168.0.1 now\nnext")
        );
        let mut wide = Terminal::new(20, 3);
        wide.feed("中文 log-file.txt".as_bytes());
        let (start, end) = wide.word_range(Point::new(Line(0), Column(1)));
        assert_eq!(wide.selected_text(start, end).as_deref(), Some("中文"));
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
    fn clear_screen_preserves_wrapped_input_and_cursor() {
        let mut terminal = Terminal::new(8, 5);
        terminal.feed(b"history\r\noutput\r\n$ abcdefghijk\x1b[1A\x1b[4G");
        terminal.clear_screen();
        let term = terminal.term().lock();
        assert_eq!(term.history_size(), 0);
        assert_eq!(term.grid().cursor.point, Point::new(Line(0), Column(3)));
        drop(term);
        let (start, end) = terminal.select_all_range();
        assert_eq!(
            terminal.selected_text(start, end).as_deref(),
            Some("$ abcdefghijk")
        );
    }

    #[test]
    fn clear_screen_discards_existing_scrollback_and_returns_to_live_input() {
        let mut terminal = Terminal::new(16, 2);
        terminal.feed(b"history\r\nvisible\r\n$ typed");
        terminal.term().lock().scroll_display(Scroll::Top);
        terminal.clear_screen();

        let term = terminal.term().lock();
        assert_eq!(term.history_size(), 0);
        assert_eq!(term.grid().display_offset(), 0);
        assert_eq!(term.grid().cursor.point, Point::new(Line(0), Column(7)));
        drop(term);
        let (start, end) = terminal.select_all_range();
        assert_eq!(
            terminal.selected_text(start, end).as_deref(),
            Some("$ typed")
        );
    }

    #[test]
    fn clear_screen_leaves_the_alternate_screen_alone() {
        let mut terminal = Terminal::new(16, 3);
        terminal.feed(b"\x1b[?1049hfullscreen\r\nstatus");
        terminal.clear_screen();

        let (start, end) = terminal.select_all_range();
        assert_eq!(
            terminal.selected_text(start, end).as_deref(),
            Some("fullscreen\nstatus")
        );
    }

    #[test]
    fn reconnect_preserves_shell_scrollback_and_resets_terminal_modes() {
        let mut terminal = Terminal::new(80, 4);
        terminal.feed(b"old history\r\nsecond\r\nthird\r\nfourth\r\nold shell prompt");
        terminal.feed(b"\x1b[?1049h\x1b[?2004hfullscreen");
        terminal.prepare_reconnected_output();
        terminal.feed(b"new shell prompt");

        let term = terminal.term().lock();
        assert!(
            !term
                .mode()
                .intersects(TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE)
        );
        drop(term);
        let (start, end) = terminal.select_all_range();
        let output = terminal.selected_text(start, end).unwrap();
        assert!(output.contains("old history"));
        assert!(output.contains("old shell prompt"));
        assert!(output.contains(crate::i18n::t!("SSH session reconnected").as_ref()));
        assert!(output.ends_with("new shell prompt"));
    }

    #[test]
    fn input_is_dropped_when_disconnected() {
        let mut terminal = Terminal::new(20, 5);
        terminal.status = TerminalStatus::Disconnected { reason: None };
        terminal.send_input(b"x".to_vec());
        assert!(!terminal.is_connected());
    }
}

#[cfg(test)]
#[test]
#[ignore = "manual terminal output benchmark"]
fn terminal_output_benchmark() {
    use std::time::Instant;
    let mut term = Terminal::new(120, 40);
    let mut packet = [b'x'; 256];
    packet[254..].copy_from_slice(b"\r\n");
    let (tx, mut rx) = tokio::sync::mpsc::channel(wqshell_ssh::OUTPUT_QUEUE_DEPTH);
    let start = Instant::now();
    let producer = std::thread::spawn(move || {
        for _ in 0..65536 {
            tx.blocking_send(SessionEvent::Output(packet.to_vec()))
                .unwrap();
        }
    });
    let mut batches = 0;
    let mut total = 0;
    while let Some(event) = rx.blocking_recv() {
        let (bytes, _) = output_batch(event, &mut rx);
        term.feed(&bytes);
        total += bytes.len();
        batches += 1;
    }
    producer.join().unwrap();
    assert_eq!(total, 16 * 1024 * 1024);
    assert_eq!(term.term.lock().history_size(), 10_000);
    eprintln!("16 MiB: {:?}, {batches} updates", start.elapsed());
}

#[cfg(test)]
#[test]
fn output_batches_preserve_order_and_disconnect() {
    use tokio::sync::mpsc::channel;
    use wqshell_ssh::OUTPUT_CHUNK_BYTES;
    let (tx, mut rx) = channel(100);
    let mut input = vec![b'a'; OUTPUT_CHUNK_BYTES - 1];
    input.extend_from_slice("中文\x1b]7;file://vm/tmp/a%20b\x07\x1b[31mend".as_bytes());
    for part in input.chunks(257) {
        tx.try_send(SessionEvent::Output(part.to_vec())).unwrap();
    }
    tx.try_send(SessionEvent::Disconnected {
        reason: Some("test".into()),
        transport_lost: true,
    })
    .unwrap();
    let mut term = Terminal::new(80, 24);
    let mut received = Vec::new();
    loop {
        let (batch, end) = output_batch(rx.try_recv().unwrap(), &mut rx);
        assert!(batch.len() < 2 * OUTPUT_CHUNK_BYTES);
        term.feed(&batch);
        received.extend_from_slice(&batch);
        if let Some(event) = end {
            assert!(matches!(event, SessionEvent::Disconnected {
                reason: Some(reason), transport_lost: true
            } if reason == "test"));
            break;
        }
    }
    assert_eq!(input, received);
    assert_eq!(term.reported_directory(), Some(("vm", "/tmp/a b")));
    assert!(rx.is_empty());
    let (echo, end) = output_batch(SessionEvent::Output(vec![b'x']), &mut rx);
    assert_eq!(echo, b"x");
    assert!(end.is_none());
}

#[cfg(test)]
#[test]
fn prompt_navigation_handles_fragmented_and_batched_markers() {
    let mut t = Terminal::new(30, 3);
    t.feed(b"\x1b]133;");
    t.feed(b"A\x07$ one\r\n1\r\n\x1b]633;A\x07$ two\r\n2\r\n3\r\n4");
    assert!(t.navigate_prompt(true));
    assert_eq!(t.term.lock().grid().display_offset(), 1);
    t.navigate_prompt(true);
    assert_eq!(t.term.lock().grid().display_offset(), 3);
    t.navigate_prompt(false);
    assert_eq!(t.term.lock().grid().display_offset(), 1);
    t.clear_screen();
    assert!(!t.navigate_prompt(true));
}
