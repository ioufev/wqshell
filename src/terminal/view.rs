//! GPUI view of a terminal: paints the character grid, forwards keyboard,
//! IME and paste input to the session.

mod find;
mod layout;
mod paste_preview;
mod proxy;

use crate::visual::ToolbarButton as _;
use std::ops::Range;
use std::panic::Location;
use std::rc::Rc;
use std::time::Duration;

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Point as GridPoint};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::ContextMenuExt as _,
    menu::PopupMenuItem,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Bounds, ClipboardItem, ContentMask, Context, Element, ElementId, Entity,
    EntityInputHandler, FocusHandle, Font, FontStyle, FontWeight, GlobalElementId, Hsla,
    InputHandler, InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, ShapedLine, StatefulInteractiveElement as _, StrikethroughStyle,
    Style, Styled as _, Subscription, Task, TestSupportExt as _, TextAlign, TextInputConfiguration,
    TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, font, point, px, relative, rgb,
    size,
};
use unicode_script::{Script, UnicodeScript};
use wqshell_hosts::Host;

use super::background;
use super::highlight::{HighlightCache, HighlightSet, NotificationHistory};
use super::input::{command_paste_text, encode_history_command, encode_key, encode_paste};
use super::{Terminal, TerminalStatus, normalize_selection, theme};
use crate::i18n::t;
use crate::settings::{CursorStyle, Settings, TerminalVisuals};

const TERMINAL_PADDING_X: f32 = 24.;
const TERMINAL_PADDING_Y: f32 = 12.;

pub(crate) enum ReconnectAction {
    Automatic(u64),
    Manual(u64),
    Cancel(u64),
}
pub(crate) enum TerminalAction {
    Trace(std::net::IpAddr),
    Path(String),
    Favorite(String),
}
type ActionHandler = Rc<dyn Fn(TerminalAction, &mut Window, &mut App)>;
type Reconnect = Rc<dyn Fn(ReconnectAction, &mut App)>;

#[derive(Default)]
struct RecoveryWindow(std::collections::VecDeque<std::time::Instant>);

impl RecoveryWindow {
    fn allow(&mut self, now: std::time::Instant) -> bool {
        self.0
            .retain(|at| now.duration_since(*at) < Duration::from_secs(60));
        if self.0.len() >= 3 {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

impl super::CommandStatus {
    pub(crate) fn color(self, cx: &App) -> Hsla {
        match self {
            Self::Running => cx.theme().warning,
            Self::Finished { code: Some(0), .. } => cx.theme().success,
            Self::Finished { code: Some(_), .. } => cx.theme().danger,
            Self::Finished { code: None, .. } => cx.theme().muted_foreground,
        }
    }
}

pub(crate) struct CommandUpdate(pub Option<super::CommandStatus>);
impl gpui_kit::EventEmitter<CommandUpdate> for TerminalView {}

pub struct TerminalView {
    pub host: Host,
    pub terminal: Entity<Terminal>,
    pub(crate) last_activated: std::time::Instant,
    batch_output: Option<(Entity<crate::group_task::TerminalOutput>, Subscription)>,
    batch_output_expanded: bool,
    focus_handle: FocusHandle,
    pub(crate) integrate_on_open: bool,
    parked_integration: Option<proxy::ProxyShell>,
    proxy_pending: bool,
    proxy_failed: Option<u64>,
    proxy_shell: Option<proxy::ProxyShell>,
    reconnect: Option<Reconnect>,
    recoveries: RecoveryWindow,
    font_family: String,
    chinese_font_family: Option<gpui_kit::SharedString>,
    font_size: u32,
    line_height: u32,
    marked_text: String,
    marked_selection: Range<usize>,
    ime_bounds: Option<Bounds<Pixels>>,
    find: Option<find::Find>,
    selection: Option<(GridPoint, GridPoint)>,
    selection_toolbar: Option<Point<Pixels>>,
    drag: Option<SelectionDrag>,
    selection_scroll: Option<Task<()>>,
    scroll_remainder: f32,
    pasted_command: std::cell::RefCell<Option<PasteEcho>>,
    pub(crate) action_handler: Option<ActionHandler>,
    highlight_cache: HighlightCache,
    layout_cache: std::cell::RefCell<layout::LayoutCache>,
    paint_metrics: Option<(Bounds<Pixels>, Pixels, Pixels)>,
    visuals: TerminalVisuals,
    background_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    cursor_style: CursorStyle,
    cursor_blinking: bool,
    preview_paste: bool,
    cursor_visible: bool,
    foreground: bool,
    blink_task: Option<Task<()>>,
    highlights: Rc<HighlightSet>,
    notification_history: NotificationHistory,
    _subscription: Subscription,
}

struct SelectionDrag {
    anchor: (GridPoint, GridPoint),
    words: bool,
    position: Point<Pixels>,
}

fn edge_scroll(bounds: Bounds<Pixels>, row: Pixels, y: Pixels) -> i32 {
    let band = (row * 0.5).min(bounds.size.height * 0.25);
    if y < bounds.top() + band {
        1 + (((bounds.top() - y) / row) as i32).clamp(0, 5)
    } else if y > bounds.bottom() - band {
        -1 - (((y - bounds.bottom()) / row) as i32).clamp(0, 5)
    } else {
        0
    }
}

impl TerminalView {
    pub fn new(host: Host, terminal: Entity<Terminal>, cx: &mut Context<Self>) -> Self {
        let settings = Settings::default();
        Self {
            host,
            terminal: terminal.clone(),
            last_activated: std::time::Instant::now(),
            batch_output: None,
            batch_output_expanded: true,
            focus_handle: cx.focus_handle(),
            integrate_on_open: false,
            parked_integration: None,
            proxy_pending: false,
            proxy_failed: None,
            proxy_shell: None,
            reconnect: None,
            recoveries: Default::default(),
            font_family: settings.terminal_font,
            chinese_font_family: None,
            font_size: settings.terminal_font_size,
            line_height: settings.terminal_line_height,
            marked_text: String::new(),
            marked_selection: 0..0,
            ime_bounds: None,
            find: None,
            selection: None,
            selection_toolbar: None,
            drag: None,
            selection_scroll: None,
            scroll_remainder: 0.,
            pasted_command: Default::default(),
            highlight_cache: Default::default(),
            layout_cache: Default::default(),
            paint_metrics: None,
            action_handler: None,
            visuals: settings.terminal_visuals,
            background_image: None,
            cursor_style: settings.cursor_style,
            cursor_blinking: settings.cursor_blinking,
            preview_paste: settings.preview_paste,
            cursor_visible: true,
            foreground: true,
            blink_task: None,
            highlights: Rc::new(HighlightSet::default()),
            notification_history: NotificationHistory::default(),
            _subscription: cx.observe(&terminal, |view, terminal, cx| {
                if !terminal.read(cx).is_connected() {
                    view.proxy_shell = None;
                    view.parked_integration = None;
                }
                let (lost, update) = terminal.update(cx, |term, _| {
                    // The parent observes temporary shells. Drain hidden root updates silently.
                    let update = view
                        .reconnect
                        .as_ref()
                        .and_then(|_| term.reports.commands.take_update());
                    (term.take_transport_loss(), update)
                });
                if let Some(result) = update
                    && view.proxy_shell.is_none()
                {
                    cx.emit(CommandUpdate(result));
                }
                if lost
                    && let Some(reconnect) = view.reconnect.clone()
                    && view.recoveries.allow(std::time::Instant::now())
                {
                    let generation = terminal.read(cx).session_generation();
                    cx.defer(move |cx| reconnect(ReconnectAction::Automatic(generation), cx));
                }
                cx.notify();
            }),
        }
    }

    pub(crate) fn recent_commands<'a>(&'a self, cx: &'a App) -> &'a [String] {
        if !self.integration_active() {
            return &[];
        }
        let visible = self.proxy_shell.as_ref().map_or(self, |s| s.view.read(cx));
        &visible.terminal.read(cx).reports.recent
    }
    pub(crate) fn command_status(&self, cx: &App) -> Option<super::CommandStatus> {
        let visible = self.proxy_shell.as_ref().map_or(self, |s| s.view.read(cx));
        let terminal = visible.terminal.read(cx);
        terminal
            .is_connected()
            .then_some(terminal.reports.commands.status)
            .flatten()
    }

    pub(crate) fn set_reconnect(&mut self, reconnect: Reconnect) {
        self.reconnect = Some(reconnect);
    }

    pub(crate) fn reset_session_input(&mut self) {
        *self.layout_cache.get_mut() = Default::default();
        self.highlight_cache = Default::default();
        self.proxy_shell = None;
        self.parked_integration = None;
        self.find = None;
        self.scroll_remainder = 0.;
        self.marked_text.clear();
        self.marked_selection = 0..0;
        *self.pasted_command.get_mut() = None;
        self.stop_drag();
        self.selection = None;
        self.selection_toolbar = None;
        self.notification_history = NotificationHistory::default();
    }

    fn request_reconnect(&self, cx: &mut Context<Self>) {
        if let Some(reconnect) = self.reconnect.clone()
            && matches!(
                self.terminal.read(cx).status,
                TerminalStatus::Disconnected { .. }
            )
        {
            let generation = self.terminal.read(cx).session_generation();
            cx.defer(move |cx| reconnect(ReconnectAction::Manual(generation), cx));
        }
    }

    fn temporary_views(&self) -> impl Iterator<Item = &Entity<TerminalView>> {
        self.proxy_shell
            .iter()
            .chain(&self.parked_integration)
            .map(|shell| &shell.view)
    }

    pub(crate) fn set_palette(&self, palette: super::theme::Palette, cx: &mut Context<Self>) {
        self.terminal
            .update(cx, |terminal, _| terminal.set_palette(palette));
        for child in self.temporary_views() {
            child.update(cx, |child, cx| child.set_palette(palette, cx));
        }
        cx.notify();
    }

    pub fn set_terminal_font(
        &mut self,
        family: String,
        size: u32,
        line_height: u32,
        cx: &mut Context<Self>,
    ) {
        for child in self.temporary_views() {
            child.update(cx, |child, cx| {
                child.set_terminal_font(family.clone(), size, line_height, cx)
            });
        }
        self.font_family = family;
        self.font_size = size;
        self.line_height = line_height;
        cx.notify();
    }

    pub(crate) fn set_terminal_cjk_font(&mut self, family: Option<&str>, cx: &mut Context<Self>) {
        for child in self.temporary_views() {
            child.update(cx, |child, cx| child.set_terminal_cjk_font(family, cx));
        }
        self.chinese_font_family = family.map(|name| name.to_owned().into());
        cx.notify();
    }

    pub(crate) fn set_terminal_visuals(
        &mut self,
        visuals: TerminalVisuals,
        image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        for child in self.temporary_views() {
            child.update(cx, |child, cx| {
                child.set_terminal_visuals(visuals.clone(), image.clone(), cx)
            });
        }
        self.visuals = visuals;
        self.background_image = image;
        cx.notify();
    }

    pub fn set_terminal_interaction(
        &mut self,
        cursor_style: CursorStyle,
        cursor_blinking: bool,
        preview_paste: bool,
        highlights: Rc<HighlightSet>,
        cx: &mut Context<Self>,
    ) {
        self.cursor_style = cursor_style;
        self.cursor_blinking = cursor_blinking;
        self.preview_paste = preview_paste;
        for child in self.temporary_views() {
            child.update(cx, |child, cx| {
                child.set_terminal_interaction(
                    cursor_style,
                    cursor_blinking,
                    preview_paste,
                    highlights.clone(),
                    cx,
                );
            });
        }
        self.highlights = highlights;
        self.sync_blink(cx);
        cx.notify();
    }

    pub(crate) fn needs_schedule(&self, visible: bool, cx: &App) -> bool {
        let background = !visible || self.proxy_shell.is_some();
        self.foreground != visible
            || self.terminal.read(cx).background != background
            || self
                .proxy_shell
                .as_ref()
                .is_some_and(|p| p.view.read(cx).foreground != visible)
            || self
                .parked_integration
                .as_ref()
                .is_some_and(|p| p.view.read(cx).foreground)
    }

    pub(crate) fn schedule(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.foreground = visible;
        let show = visible && self.proxy_shell.is_none();
        self.terminal.update(cx, |t, _| t.background = !show);
        for child in self.temporary_views() {
            let active = visible && self.proxy_shell.as_ref().is_some_and(|p| p.view == *child);
            child.update(cx, |v, cx| v.schedule(active, cx));
        }
        self.sync_blink(cx);
        if visible {
            cx.notify();
        }
    }

    fn sync_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        self.blink_task = None;
        if self.foreground && self.proxy_shell.is_none() && self.cursor_blinking {
            self.blink_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    if this
                        .update(cx, |view, cx| {
                            view.cursor_visible = !view.cursor_visible;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn cursor_style_for_layout_test(&self) -> CursorStyle {
        self.cursor_style
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn terminal_font_for_layout_test(&self) -> (&str, u32, u32) {
        (&self.font_family, self.font_size, self.line_height)
    }

    pub(crate) fn enter_history_command(
        &mut self,
        command: &str,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        // Resolve before checking connection or alternate-screen mode. The
        // original shell may still be running a completely different program.
        if let Some(shell) = &self.proxy_shell {
            return shell.view.update(cx, |child, cx| {
                child.enter_history_command(command, run, window, cx)
            });
        }
        if !self.terminal.read(cx).is_connected() {
            return Err(t!("The terminal session is not connected.").into_owned());
        }
        let mode = self.mode(cx);
        if mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
            return Err(
                t!("Exit the full-screen terminal program before using history.").into_owned(),
            );
        }
        let (bytes, executed) = encode_history_command(command, run, mode).ok_or_else(|| {
            t!("This command cannot be safely inserted in the current terminal mode.").into_owned()
        })?;
        self.send_paste_bytes(command.to_owned(), bytes, mode, cx);
        self.stop_drag();
        self.selection = None;
        self.selection_toolbar = None;
        self.focus(window, cx);
        cx.notify();
        Ok(executed)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    fn mode(&self, cx: &App) -> alacritty_terminal::term::TermMode {
        *self.terminal.read(cx).term().lock().mode()
    }

    fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            self.stop_drag();
            self.selection = None;
            let bytes = text.as_bytes().to_vec();
            self.terminal
                .update(cx, |terminal, _| terminal.send_input(bytes));
        }
    }

    fn paste_current_command(&mut self, text: &str, cx: &mut Context<Self>) {
        let command = command_paste_text(text);
        if command.is_empty() {
            return;
        }
        self.send_paste(command, cx);
    }

    fn send_paste(&mut self, command: String, cx: &mut Context<Self>) {
        let mode = self.mode(cx);
        let bytes = encode_paste(&command, mode);
        self.send_paste_bytes(command, bytes, mode, cx);
    }

    fn send_paste_bytes(
        &mut self,
        command: String,
        bytes: Vec<u8>,
        mode: TermMode,
        cx: &mut Context<Self>,
    ) {
        let (cursor, history) = {
            let term = self.terminal.read(cx).term().lock();
            (term.renderable_content().cursor.point, term.history_size())
        };
        *self.pasted_command.get_mut() = (mode.contains(TermMode::BRACKETED_PASTE)
            && !mode.contains(TermMode::ALT_SCREEN)
            && !command.is_empty()
            && !command
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')))
        .then(|| PasteEcho::new(cursor, history, command));
        self.terminal
            .update(cx, |terminal, _| terminal.send_input(bytes));
    }

    fn selected_text(&self, cx: &App) -> Option<String> {
        let (start, end) = self.selection?;
        self.terminal.read(cx).selected_text(start, end)
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.focus(window, cx);
    }

    fn select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_drag();
        let range = self.terminal.read(cx).select_all_range();
        self.selection = Some(range);
        self.focus(window, cx);
        cx.notify();
    }

    fn clear_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal
            .update(cx, |terminal, _| terminal.clear_screen());
        *self.pasted_command.get_mut() = None;
        self.stop_drag();
        self.selection = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn link_at(&self, pos: Point<Pixels>, cx: &App) -> Option<(Range<usize>, String)> {
        if !self.paint_metrics?.0.contains(&pos) || self.find.is_some() {
            return None;
        }
        let point = self.grid_point(pos, cx)?;
        let terminal = self.terminal.read(cx);
        let term = terminal.term().lock();
        if term.mode().contains(TermMode::ALT_SCREEN)
            || terminal
                .folds
                .hidden(point.line.0 + term.history_size() as i32)
        {
            return None;
        }
        grid_link(term.grid(), point)
    }
    fn fold_target(&self, point: GridPoint, cx: &App) -> Option<(u64, bool)> {
        let terminal = self.terminal.read(cx);
        let term = terminal.term().lock();
        if self.find.is_some() || term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        terminal.folds.at(point.line.0 + term.history_size() as i32)
    }

    fn toggle_fold(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        self.stop_drag();
        self.selection = None;
        self.selection_toolbar = None;
        self.terminal.update(cx, |terminal, cx| {
            terminal.folds.toggle(&mut terminal.term.lock(), id);
            cx.notify();
        });
        cx.notify();
    }

    fn grid_point(&self, position: Point<Pixels>, cx: &App) -> Option<GridPoint> {
        let (bounds, cell_width, row_height) = self.paint_metrics?;

        let terminal = self.terminal.read(cx);
        let term = terminal.term().lock();
        let column = (((position.x - bounds.left()) / cell_width).floor() as usize)
            .min(term.columns().saturating_sub(1));
        let row = (((position.y - bounds.top()) / row_height).floor() as usize)
            .min(term.screen_lines().saturating_sub(1));
        Some(GridPoint::new(
            alacritty_terminal::index::Line(terminal.folds.viewport(&term).get(row)?.0),
            Column(column),
        ))
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.selection_toolbar = None;
        self.stop_drag();
        self.selection = None;
        cx.notify();
        self.focus(window, cx);
        let Some(point) = self.grid_point(event.position, cx) else {
            return;
        };
        if link_modifier(event.modifiers)
            && let Some((_, value)) = self.link_at(event.position, cx)
        {
            if value.starts_with("https://") || value.starts_with("http://") {
                cx.open_url(&value)
            } else if let Some(handler) = self.action_handler.clone() {
                window.defer(cx, move |w, cx| handler(TerminalAction::Path(value), w, cx));
            }
            cx.stop_propagation();
            return;
        }
        if let Some((id, true)) = self.fold_target(point, cx) {
            let terminal = self.terminal.read(cx);
            let history = terminal.term().lock().history_size() as i32;
            if terminal.folds.hidden(point.line.0 + history) {
                self.toggle_fold(Some(id), cx);
                return;
            }
        }
        let words = event.click_count == 2;
        let anchor = if words {
            self.terminal.read(cx).word_range(point)
        } else {
            (point, point)
        };
        self.selection = Some(anchor);
        self.drag = Some(SelectionDrag {
            anchor,
            words,
            position: event.position,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn stop_drag(&mut self) {
        self.drag = None;
        self.selection_scroll = None;
    }

    fn extend_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let Some(mut at) = self.grid_point(drag.position, cx) else {
            return;
        };
        let (start, end) = drag.anchor;
        let range = if drag.words {
            let (left, right) = self.terminal.read(cx).word_range(at);
            (start.min(left), end.max(right))
        } else {
            if let Some((bounds, width, _)) = self.paint_metrics {
                let col = (drag.position.x - bounds.left()) / width;
                if col >= at.column.0 as f32 + 0.5 {
                    at.column.0 += 1;
                }
            }
            (start, at)
        };
        if self.selection != Some(range) {
            self.selection = Some(range);
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.stop_drag();
            return;
        }
        drag.position = event.position;
        self.extend_drag(cx);
        let Some((bounds, _, row)) = self.paint_metrics else {
            return;
        };
        if edge_scroll(bounds, row, event.position.y) == 0 {
            self.selection_scroll = None;
        } else if self.selection_scroll.is_none() {
            self.selection_scroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(60))
                        .await;
                    if this
                        .update(cx, |view, cx| {
                            let Some(drag) = &view.drag else { return };
                            let Some((bounds, _, row)) = view.paint_metrics else {
                                return;
                            };
                            let lines = edge_scroll(bounds, row, drag.position.y);
                            if lines != 0 {
                                view.scroll_selection(lines, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn scroll_selection(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| {
            let before = terminal.term().lock().grid().display_offset();
            terminal.scroll(lines);
            if terminal.term().lock().grid().display_offset() != before {
                cx.notify();
            }
        });
        self.extend_drag(cx);
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left || self.drag.is_none() {
            return;
        }
        self.stop_drag();
        if self.selection.is_some_and(|(start, end)| start != end)
            && self
                .selected_text(cx)
                .is_some_and(|text| !text.trim().is_empty())
            && let Some((bounds, _, row_height)) = self.paint_metrics
        {
            let x = event.position.x - bounds.left() + px(TERMINAL_PADDING_X);
            let y = (event.position.y - bounds.top()).clamp(px(0.), bounds.size.height)
                + px(TERMINAL_PADDING_Y);
            let max_x = (bounds.size.width + px(TERMINAL_PADDING_X - 142.)).max(px(0.));
            let below = y + row_height;
            let top = if below + px(32.) > bounds.size.height + px(TERMINAL_PADDING_Y) {
                (y - px(34.)).max(px(0.))
            } else {
                below
            };
            self.selection_toolbar = Some(point(x.clamp(px(0.), max_x), top));
            cx.notify();
        }
        if self.selection.is_some() {
            cx.stop_propagation();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        if self.selection_toolbar.take().is_some() {
            cx.notify();
        }
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        let ctrl_shift = m.control && m.shift && !m.alt && !m.platform;
        let mac_command =
            cfg!(target_os = "macos") && m.platform && !m.control && !m.shift && !m.alt;
        if keystroke.key == "f" && (mac_command || ctrl_shift) {
            self.open_find(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.reconnect.is_some()
            && self.focus_handle.is_focused(window)
            && self.marked_text.is_empty()
            && reconnect_on_enter(event, &self.terminal.read(cx).status)
        {
            self.request_reconnect(cx);
            cx.stop_propagation();
            return;
        }
        if keystroke.modifiers.control
            && keystroke.modifiers.shift
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.platform
            && matches!(keystroke.key.as_str(), "up" | "down")
            && self.terminal.update(cx, |terminal, _| {
                terminal.navigate_prompt(keystroke.key == "up")
            })
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if keystroke.modifiers.platform && keystroke.key == "c" {
            self.copy(window, cx);
            return;
        }
        if keystroke.modifiers.platform && keystroke.key == "a" {
            self.select_all(window, cx);
            return;
        }
        if (m.platform || ctrl_shift) && keystroke.key == "v" {
            cx.stop_propagation();
            if let Some(item) = cx.read_from_clipboard() {
                self.paste(item, window, cx);
            }
            return;
        }
        let mode = self.mode(cx);
        if let Some(bytes) = encode_key(keystroke, mode) {
            self.send_key_input(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn send_key_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        self.stop_drag();
        self.selection = None;
        self.selection_toolbar = None;
        self.terminal
            .update(cx, |terminal, _| terminal.send_input(bytes));
        cx.notify();
    }

    fn on_scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Trackpads often send deltas smaller than one row.
        self.scroll_remainder += match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => {
                delta.y.as_f32() / (self.font_size as f32 * self.line_height as f32 / 100.).max(1.)
            }
        };
        let lines = self.scroll_remainder.trunc() as i32;
        self.scroll_remainder -= lines as f32;
        if lines != 0 {
            self.selection_toolbar = None;
            if let Some(drag) = &mut self.drag {
                drag.position = event.position;
            }
            self.scroll_selection(lines, cx);
        }
    }
}

impl TerminalView {
    pub(crate) fn show_batch_output(
        &mut self,
        output: Entity<crate::group_task::TerminalOutput>,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.observe(&output, |_, _, cx| cx.notify());
        self.batch_output = Some((output, subscription));
        self.batch_output_expanded = true;
        cx.notify();
    }

    fn render_batch_output(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (output, _) = self.batch_output.as_ref()?;
        let output = output.read(cx);
        let visible = self
            .proxy_shell
            .as_ref()
            .map_or(self, |shell| shell.view.read(cx));
        let alt_screen = visible.mode(cx).contains(TermMode::ALT_SCREEN);
        let expanded = self.batch_output_expanded && !alt_screen;
        let command = &output.command;
        let result = output
            .result
            .clone()
            .unwrap_or_else(|| t!("Batch command in progress").into_owned());
        let body = expanded.then(|| {
            let text = String::from_utf8_lossy(&output.bytes);
            let tail = text
                .match_indices('\n')
                .rev()
                .nth(7)
                .map_or(0, |(index, _)| index + 1);
            text[tail..]
                .chars()
                .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
                .collect::<String>()
        });
        Some(
            v_flex()
                .id("terminal-batch-output")
                .test_support()
                .absolute()
                .top(px(8.))
                .right(px(8.))
                .left(px(8.))
                .rounded_md()
                .shadow_md()
                .px_3()
                .py_1()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .text_xs()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(format!("{result} · {command}")),
                        )
                        .when(!alt_screen, |row| {
                            row.child(
                                Button::new("toggle-terminal-batch-output")
                                    .ghost()
                                    .xsmall()
                                    .label(if expanded {
                                        t!("Collapse output")
                                    } else {
                                        t!("Expand output")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.batch_output_expanded = !this.batch_output_expanded;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new("dismiss-terminal-batch-output")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .tooltip(t!("Close"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.batch_output = None;
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(body.filter(|text| !text.is_empty()), |pane, text| {
                    pane.child(
                        div()
                            .id("terminal-batch-output-text")
                            .test_support()
                            .max_h(px(112.))
                            .overflow_y_scroll()
                            .whitespace_nowrap()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .children(text.split('\n').map(|line| div().child(line.to_owned()))),
                    )
                }),
        )
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.integrate_on_open && !self.proxy_pending && self.terminal.read(cx).is_connected() {
            self.integrate_on_open = false;
            self.start_temporary(None, window, cx);
        }
        if let Some(shell) = &self.proxy_shell {
            let integrated = self.integration_active();
            return v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    h_flex()
                        .px_2()
                        .justify_between()
                        .bg(cx.theme().secondary)
                        .child(div().text_sm().child(if integrated {
                            t!("Temporary shell integration")
                        } else {
                            t!("Local proxy · Temporary shell")
                        }))
                        .when_some(self.command_status(cx), |row, status| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(status.color(cx))
                                    .child(status.label()),
                            )
                        })
                        .child(
                            Button::new("stop-terminal-proxy")
                                .small()
                                .tool()
                                .label(if integrated {
                                    t!("Exit temporary shell")
                                } else {
                                    t!("Exit proxy shell")
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.integration_active() {
                                        this.request_integration(window, cx);
                                    } else {
                                        this.request_proxy(None, window, cx);
                                    }
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(shell.view.clone())
                        .children(self.render_batch_output(cx)),
                )
                .into_any_element();
        }
        let palette = self.terminal.read(cx).palette();
        let terminal_background = palette.adjusted_fill(
            self.visuals.background_brightness,
            self.background_image.is_some(),
        );
        let status = self.terminal.read(cx).status.clone();
        let mut terminal_font = font(self.font_family.clone());
        terminal_font.weight = FontWeight::NORMAL;
        let emulator = v_flex()
            .id("terminal-view")
            .relative()
            .flex_1()
            .test_support()
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .bg(terminal_background)
            .text_color(to_hsla(palette.foreground))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(
                cx.listener(|this, _: &crate::shortcuts::TerminalTab, _, cx| {
                    this.send_key_input(vec![b'\t'], cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::shortcuts::TerminalBackTab, _, cx| {
                    this.send_key_input(b"\x1b[Z".to_vec(), cx);
                }),
            )
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_move(cx.listener(|_, e: &MouseMoveEvent, _, cx| {
                if link_modifier(e.modifiers) {
                    cx.notify()
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .context_menu({
                let view = cx.entity();
                move |mut menu, window, cx| {
                    let v = view.read(cx);
                    let target = v
                        .grid_point(window.mouse_position(), cx)
                        .and_then(|point| v.fold_target(point, cx));

                    if let Some(point) = v.grid_point(window.mouse_position(), cx)
                        && v.find.is_none()
                    {
                        let terminal = v.terminal.read(cx);
                        let term = terminal.term().lock();
                        if !term.mode().contains(TermMode::ALT_SCREEN)
                            && let Some((id, cmd, out)) = terminal
                                .folds
                                .context(point.line.0 + term.history_size() as i32)
                        {
                            for (label, enabled, command, favorite) in [
                                (t!("Copy command"), cmd, true, false),
                                (t!("Copy command output"), out, false, false),
                                (t!("Save as favorite command"), cmd, true, true),
                            ] {
                                if !enabled {
                                    continue;
                                }
                                let terminal = v.terminal.clone();
                                let handler = v.action_handler.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, w, cx| {
                                        let t = terminal.read(cx);
                                        let text = t.folds.text(id, command, &t.term().lock());
                                        if let Some(value) = text {
                                            if favorite {
                                                if let Some(f) = handler.clone() {
                                                    w.defer(cx, move |w, cx| {
                                                        f(TerminalAction::Favorite(value), w, cx)
                                                    });
                                                }
                                            } else {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    value,
                                                ))
                                            }
                                        }
                                    },
                                ));
                            }
                        }
                    }
                    let any = v.terminal.read(cx).folds.any();
                    if let Some((id, folded)) = target {
                        let handle = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(if folded {
                                t!("Expand command output")
                            } else {
                                t!("Fold command output")
                            })
                            .on_click(move |_, _, cx| {
                                handle.update(cx, |v, cx| v.toggle_fold(Some(id), cx));
                            }),
                        );
                    }
                    let (selected_text, has_clipboard, alt_screen) = view.update(cx, |view, cx| {
                        let has_clipboard = cx
                            .read_from_clipboard()
                            .and_then(|item| item.text())
                            .is_some_and(|text| !text.is_empty());
                        let selected_text = view.selected_text(cx);
                        let term = view.terminal.read(cx).term().lock();
                        (
                            selected_text,
                            has_clipboard,
                            term.mode().contains(TermMode::ALT_SCREEN),
                        )
                    });
                    if any && !alt_screen {
                        let handle = view.clone();
                        menu = menu.item(PopupMenuItem::new(t!("Expand all outputs")).on_click(
                            move |_, _, cx| {
                                handle.update(cx, |v, cx| v.toggle_fold(None, cx));
                            },
                        ));
                    }
                    let copy_view = view.clone();
                    let paste_view = view.clone();
                    let select_view = view.clone();
                    let clear_view = view.clone();
                    let find_view = view.clone();
                    let history_view = view.clone();
                    menu.item(
                        PopupMenuItem::new(t!("Copy"))
                            .icon(Icon::new(gpui_kit::assets::IconName::Copy))
                            .disabled(selected_text.is_none())
                            .on_click(move |_, window, cx| {
                                copy_view.update(cx, |view, cx| view.copy(window, cx));
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Paste"))
                            .icon(Icon::new(gpui_kit::assets::IconName::ClipboardPaste))
                            .disabled(!has_clipboard)
                            .on_click(move |_, window, cx| {
                                if let Some(item) = cx.read_from_clipboard() {
                                    paste_view.update(cx, |view, cx| view.paste(item, window, cx));
                                }
                                paste_view.update(cx, |view, cx| view.focus(window, cx));
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Select all"))
                            .icon(Icon::new(gpui_kit::assets::IconName::ListChecks))
                            .on_click(move |_, window, cx| {
                                select_view.update(cx, |view, cx| view.select_all(window, cx));
                            }),
                    )
                    .item(PopupMenuItem::new(t!("Find")).on_click(move |_, w, cx| {
                        find_view.update(cx, |v, cx| v.open_find(w, cx));
                    }))
                    .item(
                        PopupMenuItem::new(t!("Command history"))
                            .disabled(alt_screen || !view.read(cx).terminal.read(cx).is_connected())
                            .on_click(move |_, w, cx| {
                                history_view.update(cx, |v, cx| v.focus(w, cx));
                                w.dispatch_action(Box::new(crate::shortcuts::CommandHistory), cx);
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Clear screen"))
                            .disabled(alt_screen)
                            .icon(Icon::new(gpui_kit::assets::IconName::Eraser))
                            .on_click(move |_, window, cx| {
                                clear_view.update(cx, |view, cx| view.clear_screen(window, cx));
                            }),
                    )
                }
            })
            .when_some(
                self.background_image
                    .clone()
                    .filter(|_| self.visuals.opacity > 0),
                |view, image| view.child(background::layer(image, &self.visuals)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .font(terminal_font)
                    .text_size(px(self.font_size as f32))
                    .line_height(px(self.font_size as f32 * self.line_height as f32 / 100.))
                    .child(TermElement {
                        view: cx.entity(),
                        terminal: self.terminal.clone(),
                        line_height: self.line_height as f32 / 100.,
                    }),
            )
            .when_some(self.selection_toolbar, |this, anchor| {
                this.child(
                    h_flex()
                        .absolute()
                        .left(anchor.x)
                        .top(anchor.y)
                        .gap_1()
                        .p_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().popover)
                        .shadow_md()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new("terminal-selection-copy")
                                .tool()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip(t!("Copy"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.selection_toolbar = None;
                                    this.copy(window, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("terminal-selection-search")
                                .tool()
                                .xsmall()
                                .icon(IconName::Search)
                                .tooltip(t!("Search terminal"))
                                .on_click(cx.listener(|this, _, w, cx| this.find_selection(w, cx))),
                        )
                        .when_some(
                            self.selected_text(cx)
                                .and_then(|s| selection_target(s.trim())),
                            |el, target| {
                                let (icon, hint) = match target {
                                    SelectionTarget::Url(_) => (
                                        IconName::ExternalLink,
                                        crate::monitor::detail::tr("打开链接", "Open URL"),
                                    ),
                                    SelectionTarget::Path(_) => (
                                        IconName::Folder,
                                        crate::monitor::detail::tr(
                                            "在文件中定位",
                                            "Reveal in files",
                                        ),
                                    ),
                                    SelectionTarget::Ip(_) => (
                                        IconName::Route,
                                        crate::monitor::detail::tr("路由追踪", "Route trace"),
                                    ),
                                };
                                el.child(
                                    Button::new("terminal-selection-target")
                                        .tool()
                                        .xsmall()
                                        .icon(icon)
                                        .tooltip(hint)
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            this.selection_toolbar = None;
                                            cx.notify();
                                            let action = match &target {
                                                SelectionTarget::Url(u) => return cx.open_url(u),
                                                SelectionTarget::Path(p) => {
                                                    TerminalAction::Path(p.clone())
                                                }
                                                SelectionTarget::Ip(ip) => {
                                                    TerminalAction::Trace(*ip)
                                                }
                                            };
                                            if let Some(handler) = this.action_handler.clone() {
                                                w.defer(cx, move |w, cx| handler(action, w, cx));
                                            }
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new("terminal-selection-paste")
                                .tool()
                                .xsmall()
                                .icon(IconName::ClipboardPaste)
                                .tooltip(t!("Paste into terminal"))
                                .disabled(!self.terminal.read(cx).is_connected())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(text) = this.selected_text(cx) {
                                        this.paste_current_command(&text, cx);
                                    }
                                    this.selection = None;
                                    this.selection_toolbar = None;
                                    this.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(!matches!(status, TerminalStatus::Connected), |this| {
                let (message, color) = match &status {
                    TerminalStatus::Reconnecting => (t!("Reconnecting…"), cx.theme().warning),
                    TerminalStatus::Disconnected { reason } => (
                        match reason {
                            Some(reason) => t!("Disconnected: {reason}", reason = reason),
                            None => t!("Disconnected"),
                        },
                        cx.theme().danger,
                    ),
                    TerminalStatus::Connected => unreachable!(),
                };
                this.child(
                    h_flex()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .bg(color.opacity(0.15))
                        .text_xs()
                        .child(div().flex_1().min_w_0().text_color(color).child(message))
                        .when(
                            self.reconnect.is_some()
                                && matches!(status, TerminalStatus::Reconnecting),
                            |row| {
                                let generation = self.terminal.read(cx).session_generation();
                                row.child(
                                    Button::new("cancel-terminal-reconnect")
                                        .outline()
                                        .xsmall()
                                        .label(t!("Cancel"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(reconnect) = this.reconnect.clone() {
                                                cx.defer(move |cx| {
                                                    reconnect(
                                                        ReconnectAction::Cancel(generation),
                                                        cx,
                                                    )
                                                });
                                            }
                                        })),
                                )
                            },
                        )
                        .when(
                            self.reconnect.is_some()
                                && matches!(status, TerminalStatus::Disconnected { .. }),
                            |row| {
                                row.child(t!("Press Enter to reconnect")).child(
                                    Button::new("terminal-reconnect")
                                        .outline()
                                        .xsmall()
                                        .label(t!("Reconnect"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.focus(window, cx);
                                            this.request_reconnect(cx);
                                        })),
                                )
                            },
                        ),
                )
            });
        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .child(emulator)
            .when(
                !self.mode(cx).contains(TermMode::ALT_SCREEN)
                    && self.drag.is_none()
                    && self.selection_toolbar.is_none()
                    && self.find.is_none(),
                |el| {
                    let t = self.terminal.read(cx);
                    let n = t.unread_rows;
                    el.when(n > 0 && t.term().lock().grid().display_offset() > 0, |el| {
                        let n = if n > 999 {
                            "999+".to_string()
                        } else {
                            n.to_string()
                        };
                        el.child(
                            h_flex()
                                .absolute()
                                .bottom(px(12.))
                                .w_full()
                                .justify_center()
                                .child(
                                    Button::new("terminal-unread")
                                        .small()
                                        .label(format!(
                                            "↓ {n} {}",
                                            crate::monitor::detail::tr("行新输出", "new lines")
                                        ))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.terminal.update(cx, |term, cx| {
                                                term.scroll(-1000000);
                                                cx.notify()
                                            });
                                            this.focus(w, cx);
                                        })),
                                ),
                        )
                    })
                },
            )
            .children(self.find_bar(cx))
            .children(self.render_batch_output(cx))
            .into_any_element()
    }
}

fn reconnect_on_enter(event: &KeyDownEvent, status: &TerminalStatus) -> bool {
    matches!(status, TerminalStatus::Disconnected { .. })
        && event.keystroke.key == "enter"
        && event.keystroke.modifiers == Modifiers::default()
        && !event.is_held
        && !event.prefer_character_input
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let length = self.marked_text.encode_utf16().count();
        adjusted_range.replace(0..length);
        Some(self.marked_text.clone())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.marked_selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked_text.is_empty()).then(|| 0..self.marked_text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_text.clear();
        self.marked_selection = 0..0;
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.stop_drag();
            self.selection = None;
            if (self.preview_paste || !self.mode(cx).contains(TermMode::BRACKETED_PASTE))
                && text.contains(['\n', '\r'])
                && !self.mode(cx).contains(TermMode::ALT_SCREEN)
            {
                self.preview_multiline(text, window, cx);
            } else {
                self.send_paste(text, cx);
            }
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text.clear();
        self.marked_selection = 0..0;
        self.send_text(text, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = new_text.to_owned();
        let length = new_text.encode_utf16().count();
        self.marked_selection = new_selected_range.unwrap_or(length..length);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.ime_bounds
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

struct TermElement {
    view: Entity<TerminalView>,
    terminal: Entity<Terminal>,
    line_height: f32,
}

struct PaintState {
    backgrounds: Vec<gpui_kit::PaintQuad>,
    lines: Vec<Rc<background::TerminalTextLine>>,
    cursor: Option<gpui_kit::PaintQuad>,
    selection: Vec<gpui_kit::PaintQuad>,
    preedit: Option<(ShapedLine, Point<Pixels>)>,
    keyword_notification: Option<String>,
    row_height: Pixels,
    cell_width: Pixels,
    ime_bounds: Option<Bounds<Pixels>>,
}

impl Element for TermElement {
    type RequestLayoutState = ();
    type PrepaintState = PaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> PaintState {
        let bounds = terminal_content_bounds(window.pixel_snap_bounds(bounds));
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let base_font = text_style.font();
        let cell_width = measure_cell_width(base_font.clone(), font_size, window);
        let row_height = window.pixel_snap(font_size * self.line_height).max(px(1.));
        let columns = ((bounds.size.width / cell_width).floor() as usize).max(2);
        let rows = ((bounds.size.height / row_height).floor() as usize).max(1);

        let current_size = self.terminal.read(cx).size();
        if current_size.columns != columns || current_size.rows != rows {
            let terminal = self.terminal.clone();
            cx.defer(move |cx| {
                terminal.update(cx, |terminal, _| terminal.resize(columns, rows));
            });
        }

        let view = self.view.read(cx);
        let hovered = if link_modifier(window.modifiers()) {
            view.link_at(window.mouse_position(), cx)
        } else {
            None
        };
        let focused = view.focus_handle.is_focused(window);
        let marked_text = view.marked_text.clone();
        let highlights = view.highlights.clone();
        let selection = view.selection;
        let cursor_style = view.cursor_style;
        let cursor_visible = view.cursor_visible;
        let brightness = view.visuals.brightness;
        let chinese_font_family = view.chinese_font_family.clone();

        let terminal = self.terminal.read(cx);
        let term = terminal.term().lock();
        let link_top = term.grid().topmost_line().0;
        let link_columns = term.columns();
        let content = term.renderable_content();
        let display_offset = content.display_offset;
        let palette = terminal.palette();
        let text_outline = background::outline_strength(&palette);

        let mut grid: Vec<Vec<RenderCell>> = (0..rows)
            .map(|_| {
                vec![
                    RenderCell {
                        paste_echo: false,
                        text: " ".to_string(),
                        fg: palette.foreground,
                        bg: palette.background,
                        flags: Flags::empty(),
                    };
                    columns
                ]
            })
            .collect();
        let projected = terminal.folds.viewport(&term);
        for (row, &(line, count)) in projected.iter().take(rows).enumerate() {
            if count > 0 {
                let label = t!("Folded lines", count = count);
                for (cell, ch) in grid[row].iter_mut().zip(label.chars()) {
                    cell.text = ch.to_string();
                    cell.flags = Flags::DIM;
                }
                continue;
            }
            let source = &term.grid()[alacritty_terminal::index::Line(line)];
            for column in 0..columns.min(term.columns()) {
                let cell = &source[Column(column)];
                let mut fg = resolve_color(cell.fg, content.colors, &palette);
                let mut bg = resolve_color(cell.bg, content.colors, &palette);
                if cell.flags.contains(Flags::INVERSE) {
                    (fg, bg) = (bg, fg);
                }
                let mut text = if cell.flags.intersects(
                    Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
                ) {
                    " ".to_string()
                } else {
                    cell.c.to_string()
                };
                if let Some(zerowidth) = cell.zerowidth() {
                    for c in zerowidth {
                        text.push(*c);
                    }
                }
                grid[row][column] = RenderCell {
                    paste_echo: false,
                    text,
                    fg,
                    bg,
                    flags: cell.flags,
                };
            }
        }
        let cursor_row = projected
            .iter()
            .position(|&(line, _)| line == content.cursor.point.line.0)
            .map_or(-1, |row| row as i32);
        let cursor_column = content.cursor.point.column.0;
        let alt_screen = term.mode().contains(TermMode::ALT_SCREEN);
        // A keypress reaches the server later. Keep tinting until the shell redraws.
        if alt_screen {
            view.pasted_command.borrow_mut().take();
        } else if display_offset == 0 {
            let mut pending = view.pasted_command.borrow_mut();
            if let Some(echo) = pending.as_mut() {
                let foreground = resolve_color(
                    Color::Named(NamedColor::Foreground),
                    content.colors,
                    &palette,
                );
                let background = resolve_color(
                    Color::Named(NamedColor::Background),
                    content.colors,
                    &palette,
                );
                let shift = (content.cursor.point.line.0 - cursor_row).max(0) as usize;
                if !echo.paint(
                    &mut grid,
                    term.history_size() + shift,
                    foreground,
                    background,
                ) {
                    *pending = None;
                }
            }
        }
        let mut selection_ranges = Vec::new();
        selection_ranges.extend(view.find_hit(cx));
        if let Some((start, end)) =
            selection.and_then(|(start, end)| normalize_selection(start, end))
        {
            selection_ranges.push((start, end));
        }
        let selection_tint = palette.selection_tint();
        let paste_tint = palette.paste_tint();
        let mut selection = Vec::new();
        for (start, end) in selection_ranges {
            for row in 0..rows {
                let Some(&(line, 0)) = projected.get(row) else {
                    continue;
                };
                if line < start.line.0 || line > end.line.0 {
                    continue;
                }
                let first = if line == start.line.0 {
                    start.column.0
                } else {
                    0
                };
                let last = if line == end.line.0 {
                    end.column.0.min(columns)
                } else {
                    columns
                };
                if first < last {
                    selection.push(fill(
                        cell_bounds(bounds, first, row, last - first, cell_width, row_height),
                        selection_tint,
                    ));
                }
            }
        }
        drop(term);
        let (highlight_colors, keyword_notification) = if alt_screen || highlights.is_empty() {
            (Default::default(), None)
        } else {
            let logical_lines = grid
                .iter()
                .map(|row| {
                    let mut line = String::with_capacity(columns);
                    for cell in row {
                        line.push_str(&cell.text);
                    }
                    line.truncate(line.trim_end().len());
                    line
                })
                .collect();
            self.view.update(cx, |view, _| {
                let (colors, notification) =
                    view.highlight_cache
                        .render(&highlights, logical_lines, &palette);
                (
                    colors,
                    notification
                        .filter(|message| view.notification_history.should_notify(message.clone())),
                )
            })
        };

        let mut backgrounds = Vec::new();
        let mut lines = Vec::with_capacity(rows);
        let mut cache = self.view.read(cx).layout_cache.borrow_mut();
        cache.begin(layout::Metrics {
            font_size,
            width: cell_width,
            outline: text_outline,
            scale: window.scale_factor(),
        });
        let mut runs = Vec::new();
        let default_bg = to_hsla(palette.background);
        for (row_index, row) in grid.iter().enumerate() {
            let mut text = String::with_capacity(columns);
            runs.clear();
            let mut background_start = 0;
            let mut background_color: Option<Hsla> = None;
            for (column, cell) in row.iter().enumerate() {
                let mut fg = to_hsla(cell.fg);
                if let Some(Some(color)) = highlight_colors
                    .get(row_index)
                    .and_then(|columns| columns.get(column))
                {
                    fg = to_hsla(*color);
                }
                let fg = background::adjust_text(fg, brightness);
                let fg = if cell.flags.contains(Flags::DIM) {
                    fg.opacity(0.66)
                } else {
                    fg
                };
                let bg = to_hsla(cell.bg);
                let cell_bg = if cell.paste_echo {
                    // Tint the actual terminal backdrop, including wallpaper.
                    Some(paste_tint.unwrap_or_else(|| to_hsla(cell.fg).opacity(0.12)))
                } else {
                    (bg != default_bg).then_some(bg)
                };
                if cell_bg != background_color {
                    if let Some(color) = background_color {
                        backgrounds.push(fill(
                            cell_bounds(
                                bounds,
                                background_start,
                                row_index,
                                column - background_start,
                                cell_width,
                                row_height,
                            ),
                            color,
                        ));
                    }
                    background_start = column;
                    background_color = cell_bg;
                }
                let mut cell_font = base_font.clone();
                if let Some(family) = &chinese_font_family
                    && cell.text.chars().next().is_some_and(uses_chinese_font)
                {
                    cell_font.family = family.clone();
                }
                if cell.flags.contains(Flags::BOLD) {
                    cell_font.weight = FontWeight::BOLD;
                }
                if cell.flags.contains(Flags::ITALIC) {
                    cell_font.style = FontStyle::Italic;
                }
                let len = cell.text.len();
                text.push_str(&cell.text);
                layout::append(
                    &mut runs,
                    TextRun {
                        len,
                        font: cell_font,
                        color: fg,
                        background_color: None,
                        underline: (cell.flags.intersects(Flags::ALL_UNDERLINES)
                            || hovered.as_ref().is_some_and(|(range, _)| {
                                projected.get(row_index).is_some_and(|p| {
                                    range.contains(
                                        &((p.0 - link_top) as usize * link_columns + column),
                                    )
                                })
                            }))
                        .then_some(UnderlineStyle {
                            thickness: px(1.),
                            color: Some(fg),
                            wavy: cell.flags.contains(Flags::UNDERCURL),
                        }),
                        strikethrough: cell.flags.contains(Flags::STRIKEOUT).then_some(
                            StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(fg),
                            },
                        ),
                    },
                );
            }
            if let Some(color) = background_color {
                backgrounds.push(fill(
                    cell_bounds(
                        bounds,
                        background_start,
                        row_index,
                        columns - background_start,
                        cell_width,
                        row_height,
                    ),
                    color,
                ));
            }
            // force_width is one cell's width, which pins every glyph to the
            // grid even for proportional fallback fonts.
            lines.push(cache.line(window, text, &runs));
        }
        cache.finish();
        drop(cache);
        let cursor_bounds = (cursor_row >= 0 && (cursor_row as usize) < rows).then(|| {
            cell_bounds(
                bounds,
                cursor_column.min(columns.saturating_sub(1)),
                cursor_row as usize,
                1,
                cell_width,
                row_height,
            )
        });
        let cursor = cursor_bounds
            .filter(|_| {
                focused
                    && display_offset == 0
                    && marked_text.is_empty()
                    && (!self.view.read(cx).cursor_blinking || cursor_visible)
            })
            .and_then(|bounds| {
                cursor_quad(
                    bounds,
                    match cursor_style {
                        CursorStyle::Block => CursorShape::Block,
                        CursorStyle::Underline => CursorShape::Underline,
                        CursorStyle::Beam => CursorShape::Beam,
                    },
                    &palette,
                )
            });
        let ime_bounds = cursor_bounds;

        let preedit = if marked_text.is_empty() {
            None
        } else {
            cursor_bounds.map(|bounds| {
                let run = TextRun {
                    len: marked_text.len(),
                    font: base_font.clone(),
                    color: background::adjust_text(to_hsla(palette.foreground), brightness),
                    background_color: Some(to_hsla(palette.background)),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(to_hsla(palette.foreground)),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                let line =
                    window
                        .text_system()
                        .shape_line(marked_text.into(), font_size, &[run], None);
                (line, bounds.origin)
            })
        };

        PaintState {
            backgrounds,
            lines,
            cursor,
            selection,
            preedit,
            keyword_notification,
            row_height,
            cell_width,
            ime_bounds,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        state: &mut PaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.view.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            RepeatingKeys(gpui_kit::ElementInputHandler::new(
                bounds,
                self.view.clone(),
            )),
            cx,
        );
        let view = self.view.clone();
        // Track the originating pane even when dragging beyond its hitbox.
        let target = view.downgrade();
        window.on_mouse_event::<MouseMoveEvent>(move |event, phase, _, cx| {
            if phase.capture()
                && let Some(view) = target.upgrade()
                && view.read(cx).drag.is_some()
            {
                view.update(cx, |view, cx| view.on_mouse_move(event, cx));
            }
        });
        let ime_bounds = state.ime_bounds;
        let bounds = terminal_content_bounds(window.pixel_snap_bounds(bounds));
        view.update(cx, |view, _| {
            view.ime_bounds = ime_bounds;
            view.paint_metrics = Some((bounds, state.cell_width, state.row_height));
        });

        let row_height = state.row_height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(message) = state.keyword_notification.take() {
                window.push_notification(message, cx);
            }
            for background in state.backgrounds.drain(..) {
                window.paint_quad(background);
            }
            for selection in state.selection.drain(..) {
                window.paint_quad(selection);
            }
            for (row, line) in state.lines.iter().enumerate() {
                line.paint(
                    point(bounds.left(), bounds.top() + row_height * row as f32),
                    row_height,
                    window,
                    cx,
                );
            }
            if let Some((line, origin)) = &state.preedit {
                let _ = line.paint(*origin, row_height, TextAlign::Left, None, window, cx);
            }
            if let Some(cursor) = state.cursor.take() {
                window.paint_quad(cursor);
            }
        });
    }
}

#[derive(Clone)]
struct RenderCell {
    paste_echo: bool,
    text: String,
    fg: Rgb,
    bg: Rgb,
    flags: Flags,
}

struct PasteEcho {
    start: GridPoint,
    history: usize,
    text: String,
    sent: std::time::Instant,
    seen: bool,
}

impl PasteEcho {
    fn new(start: GridPoint, history: usize, text: String) -> Self {
        Self {
            start,
            history,
            text: text.replace("\r\n", "\n").replace('\r', "\n"),
            sent: std::time::Instant::now(),
            seen: false,
        }
    }

    fn paint(&mut self, grid: &mut [Vec<RenderCell>], history: usize, fg: Rgb, bg: Rgb) -> bool {
        let Some(scrolled) = history.checked_sub(self.history) else {
            return false;
        };
        let found = if let Some(row) = (self.start.line.0 as usize).checked_sub(scrolled) {
            grid.get_mut(row..).is_some_and(|rows| {
                restore_paste_colors(rows, self.start.column.0, &self.text, fg, bg)
            })
        } else {
            // The start scrolled off screen. Only accept a continuous inverse
            // run from the top edge that occurs verbatim in this paste.
            let visible: String = grid
                .iter()
                .flatten()
                .take_while(|c| inverse_echo(c, fg, bg))
                .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|c| c.text.as_str())
                .collect();
            !visible.is_empty()
                && self.text.contains(&visible)
                && restore_paste_colors(grid, 0, &visible, fg, bg)
        };
        self.seen |= found;
        // Bound stale state if the remote program never echoes in reverse video.
        found || (!self.seen && self.sent.elapsed() < Duration::from_secs(10))
    }
}

fn inverse_echo(cell: &RenderCell, fg: Rgb, bg: Rgb) -> bool {
    cell.flags.contains(Flags::INVERSE) && cell.fg == bg && cell.bg == fg
}

fn restore_paste_colors(
    lines: &mut [Vec<RenderCell>],
    column: usize,
    text: &str,
    fg: Rgb,
    bg: Rgb,
) -> bool {
    let mut remaining = text;
    let mut ranges = Vec::new();
    let mut spaces = 0;
    for (row, line) in lines.iter().enumerate() {
        let start = if row == 0 { column } else { 0 };
        let mut end = start;
        for (col, cell) in line.iter().enumerate().skip(start) {
            let spacer = cell.flags.contains(Flags::WIDE_CHAR_SPACER);
            if !inverse_echo(cell, fg, bg)
                || (!spacer && (remaining.is_empty() || remaining.starts_with('\n')) && spaces == 0)
            {
                break;
            }
            if !spacer {
                if spaces == 0 && remaining.starts_with('\t') {
                    spaces = 8 - col % 8;
                    remaining = &remaining[1..];
                }
                if spaces > 0 {
                    if cell.text != " " {
                        return false;
                    }
                    spaces -= 1;
                } else if let Some(rest) = remaining.strip_prefix(&cell.text) {
                    remaining = rest;
                } else {
                    return false;
                }
            }
            end += 1;
        }
        if end > start {
            ranges.push((row, start..end));
        }
        if let Some(rest) = remaining.strip_prefix('\n') {
            remaining = rest;
        } else if end < line.len() || (remaining.is_empty() && spaces == 0) {
            break;
        }
    }
    // A partial SSH frame is valid if every echoed character matched.
    if ranges.is_empty() {
        return false;
    }
    for (row, range) in ranges {
        for cell in &mut lines[row][range] {
            cell.fg = fg;
            cell.bg = bg;
            cell.flags.remove(Flags::INVERSE);
            cell.paste_echo = true;
        }
    }
    true
}

pub(crate) fn uses_chinese_font(character: char) -> bool {
    character.script() == Script::Han
}

pub(crate) fn measure_cell_width(font: Font, font_size: Pixels, window: &Window) -> Pixels {
    let run = TextRun {
        len: 1,
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let width = window
        .text_system()
        .shape_line("M".into(), font_size, &[run], None)
        .width();
    window.pixel_snap(width).max(px(1.))
}

fn resolve_color(color: Color, overrides: &Colors, palette: &theme::Palette) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => {
            overrides[index as usize].unwrap_or_else(|| palette.indexed_color(index as usize))
        }
        Color::Named(named) => overrides[named].unwrap_or_else(|| match named {
            NamedColor::Foreground => palette.foreground,
            NamedColor::Background => palette.background,
            NamedColor::Cursor => palette.cursor,
            NamedColor::BrightForeground => palette.ansi[15],
            NamedColor::DimForeground => Rgb {
                r: 0x8a,
                g: 0x8a,
                b: 0x8a,
            },
            NamedColor::DimBlack
            | NamedColor::DimRed
            | NamedColor::DimGreen
            | NamedColor::DimYellow
            | NamedColor::DimBlue
            | NamedColor::DimMagenta
            | NamedColor::DimCyan
            | NamedColor::DimWhite => palette.ansi[named as usize - NamedColor::DimBlack as usize],
            named => palette.ansi[named as usize],
        }),
    }
}

fn to_hsla(color: Rgb) -> Hsla {
    let rgba = rgb(((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32);
    rgba.into()
}

fn terminal_content_bounds(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            bounds.left() + px(TERMINAL_PADDING_X),
            bounds.top() + px(TERMINAL_PADDING_Y),
        ),
        size(
            (bounds.size.width - px(TERMINAL_PADDING_X * 2.)).max(px(1.)),
            (bounds.size.height - px(TERMINAL_PADDING_Y * 2.)).max(px(1.)),
        ),
    )
}

fn cell_bounds(
    bounds: Bounds<Pixels>,
    column: usize,
    row: usize,
    width_cells: usize,
    cell_width: Pixels,
    row_height: Pixels,
) -> Bounds<Pixels> {
    Bounds::new(
        point(
            bounds.left() + cell_width * column as f32,
            bounds.top() + row_height * row as f32,
        ),
        size(cell_width * width_cells as f32, row_height),
    )
}

fn cursor_quad(
    bounds: Bounds<Pixels>,
    shape: CursorShape,
    palette: &theme::Palette,
) -> Option<gpui_kit::PaintQuad> {
    let color = to_hsla(palette.cursor);
    match shape {
        CursorShape::Hidden => None,
        CursorShape::Block => Some(fill(bounds, color.opacity(0.7))),
        CursorShape::HollowBlock => Some(
            fill(bounds, Hsla::transparent_black())
                .border_widths(px(1.))
                .border_color(color),
        ),
        CursorShape::Beam => Some(fill(
            Bounds::new(bounds.origin, size(px(2.), bounds.size.height)),
            color,
        )),
        CursorShape::Underline => Some(fill(
            Bounds::new(
                point(bounds.left(), bounds.bottom() - px(2.)),
                size(bounds.size.width, px(2.)),
            ),
            color,
        )),
    }
}

/// Disables the macOS press-and-hold accent picker so held keys repeat.
struct RepeatingKeys(gpui_kit::ElementInputHandler<TerminalView>);

impl InputHandler for RepeatingKeys {
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.0.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_text_in_range(replacement_range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.replace_and_mark_text_in_range(
            range_utf16,
            new_text,
            new_selected_range,
            window,
            cx,
        );
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.0.unmark_text(window, cx);
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut App) {
        self.0.paste(item, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.bounds_for_range(range_utf16, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.0.character_index_for_point(point, window, cx)
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.set_selected_text_range(range_utf16, window, cx);
    }

    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.0.element_bounds(window, cx)
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }

    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.accepts_text_input(window, cx)
    }

    fn text_input_editable_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.0.text_input_editable_range(window, cx)
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.0.text_input_configuration(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn double_click_and_drag_to_history(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, InputEvent as _, test::TestWindowExt as _};
        cx.update(gpui_kit::init);
        let terminal = cx.new(|_| Terminal::new(80, 24));
        let handle = cx.open_window(size(px(800.), px(480.)), |_, cx| {
            TerminalView::new(
                Host::new("server", "localhost", "user"),
                terminal.clone(),
                cx,
            )
        });
        let pos = point(px(38.), px(22.));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            terminal.update(cx, |t, cx| {
                for i in 0..100 {
                    t.feed(format!("hello {i}\r\n").as_bytes());
                }
                cx.notify();
            });
            window.render_frame(cx);
            let click = |count, position| {
                MouseDownEvent {
                    button: MouseButton::Left,
                    click_count: count,
                    position,
                    ..Default::default()
                }
                .to_platform_input()
            };
            window.dispatch_event(click(2, pos), cx);
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: pos,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.press("cmd-c", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("hello")
            );
            window.dispatch_event(click(1, point(px(100.), px(400.))), cx);
            window.dispatch_event(
                MouseMoveEvent {
                    pressed_button: Some(MouseButton::Left),
                    position: point(px(24.), px(1.)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(180));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(terminal.read(cx).term().lock().grid().display_offset() > 0);
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: point(px(24.), px(1.)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.press("cmd-c", cx);
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap();
            let offset = terminal.read(cx).term().lock().grid().display_offset();
            assert!(text.starts_with("hello ") && text.lines().count() > 10);
            assert!(text.lines().count() > offset);
        })
        .unwrap();
        let stopped = terminal.read_with(cx, |t, _| t.term().lock().grid().display_offset());
        cx.executor().advance_clock(Duration::from_millis(180));
        cx.run_until_parked();
        assert_eq!(
            terminal.read_with(cx, |t, _| t.term().lock().grid().display_offset()),
            stopped
        );
    }

    #[gpui_kit::test]
    fn batch_output_hides_details_in_alternate_screen(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext as _;

        use gpui_kit::test::TestWindowExt as _;

        cx.update(gpui_kit::init);
        let terminal = cx.new(|_| Terminal::new(80, 24));
        let output = cx.new(|_| crate::group_task::TerminalOutput {
            command: "printf hello".into(),
            bytes: b"hello".to_vec(),
            result: None,
        });
        let handle = cx.open_window(size(px(800.), px(480.)), |_, cx| {
            let mut view = TerminalView::new(
                Host::new("server", "localhost", "user"),
                terminal.clone(),
                cx,
            );
            view.show_batch_output(output, cx);
            view
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("terminal-batch-output-text").is_some());

            terminal.update(cx, |terminal, cx| {
                terminal.feed(b"\x1b[?1049h");
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("terminal-batch-output").is_some());
            assert!(window.try_find("terminal-batch-output-text").is_none());
        })
        .unwrap();
    }

    #[test]
    fn paste_restores_only_matching_inverse_echo_across_wrapped_rows() {
        let palette = theme::TerminalScheme::default().palette();
        let fg = palette.foreground;
        let bg = palette.background;
        let cells = ["$", "i", "p", " ", "a", "!"].map(|text| RenderCell {
            paste_echo: false,
            text: text.into(),
            fg: bg,
            bg: fg,
            flags: Flags::INVERSE,
        });

        let mut lines = [cells[..3].to_vec(), cells[3..].to_vec()];
        restore_paste_colors(&mut lines, 1, "ip x", fg, bg);
        assert!(lines.iter().flatten().all(|cell| cell.bg == fg));
        restore_paste_colors(&mut lines, 1, "ip a", fg, bg);
        assert!(lines.iter().flatten().skip(1).take(4).all(|cell| {
            cell.paste_echo
                && cell.fg == fg
                && cell.bg == bg
                && !cell.flags.contains(Flags::INVERSE)
        }));
        assert_eq!(lines[0][0].bg, fg);
        assert_eq!(lines[1][2].bg, fg);
    }

    #[test]
    fn paste_partial_echo_tracks_scroll_and_remote_redraw() {
        let palette = theme::TerminalScheme::default().palette();
        let (fg, bg) = (palette.foreground, palette.background);
        let row = |text: &str| {
            text.chars()
                .map(|c| RenderCell {
                    paste_echo: false,
                    text: c.to_string(),
                    fg: bg,
                    bg: fg,
                    flags: Flags::INVERSE,
                })
                .collect::<Vec<_>>()
        };
        let mut paste = PasteEcho::new(
            GridPoint::new(alacritty_terminal::index::Line(1), Column(1)),
            10,
            "apt update".into(),
        );
        let mut grid = vec![row("$apt"), row("    ")];
        grid[1][1].flags = Flags::empty();
        assert!(paste.paint(&mut grid, 11, fg, bg));
        assert!(grid[0][1..].iter().all(|c| c.paste_echo));
        assert!(grid[1][0].paste_echo);
        assert!(!grid[0][0].paste_echo);
        let mut grid = vec![row("upda"), row("te  ")];
        grid[1][2].flags = Flags::empty();
        assert!(paste.paint(&mut grid, 13, fg, bg));
        assert!(grid[0].iter().all(|c| c.paste_echo));
        assert!(!grid[1][2].paste_echo);
        for cell in grid.iter_mut().flatten() {
            cell.flags = Flags::empty();
        }
        assert!(!paste.paint(&mut grid, 13, fg, bg));
        let mut grid = vec![row("a       b"), row("cmd      ")];
        restore_paste_colors(&mut grid, 0, "a\tb\ncmd", fg, bg);
        assert!(grid[0].iter().all(|c| c.paste_echo));
        assert!(grid[1][..3].iter().all(|c| c.paste_echo));
        assert!(!grid[1][3].paste_echo);
    }

    #[test]
    fn reconnect_only_accepts_a_fresh_plain_enter_after_disconnect() {
        let disconnected = TerminalStatus::Disconnected { reason: None };
        let event = KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(reconnect_on_enter(&event, &disconnected));
        assert!(!reconnect_on_enter(&event, &TerminalStatus::Connected));
        assert!(!reconnect_on_enter(&event, &TerminalStatus::Reconnecting));
        for key in ["shift-enter", "ctrl-enter", "space"] {
            let other = KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse(key).unwrap(),
                ..event.clone()
            };
            assert!(!reconnect_on_enter(&other, &disconnected));
        }
        assert!(!reconnect_on_enter(
            &KeyDownEvent {
                is_held: true,
                ..event.clone()
            },
            &disconnected
        ));
        assert!(!reconnect_on_enter(
            &KeyDownEvent {
                prefer_character_input: true,
                ..event
            },
            &disconnected
        ));
    }

    #[test]
    fn chinese_font_override_applies_to_han_characters() {
        for han in ['中', '国', '國', '𠀀'] {
            assert!(super::uses_chinese_font(han));
        }
        for other in ['A', '1', 'あ', '한', '🙂', ' '] {
            assert!(!super::uses_chinese_font(other));
        }
    }

    #[test]
    fn context_menu_exposes_all_terminal_actions() {
        let source = include_str!("view.rs");
        for label in ["Copy", "Paste", "Select all", "Clear screen"] {
            assert!(source.contains(&format!("PopupMenuItem::new(t!(\"{label}\"))")));
        }
    }

    #[test]
    fn terminal_content_has_balanced_padding() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(600.), px(300.)));
        let content = terminal_content_bounds(bounds);

        assert_eq!(content.origin, point(px(124.), px(62.)));
        assert_eq!(content.size, size(px(552.), px(276.)));
        assert_eq!(content.left() - bounds.left(), px(24.));
        assert_eq!(bounds.right() - content.right(), px(24.));
        assert_eq!(content.top() - bounds.top(), px(12.));
        assert_eq!(bounds.bottom() - content.bottom(), px(12.));
    }

    #[test]
    fn terminal_uses_regular_weight_for_normal_text() {
        let source = include_str!("view.rs");
        assert!(source.contains("terminal_font.weight = FontWeight::NORMAL;"));
        assert!(source.contains(".font(terminal_font)"));
    }
}

#[test]
fn repeated_network_switches_are_allowed_but_reconnect_loops_are_bounded() {
    let mut recovery = RecoveryWindow::default();
    let now = std::time::Instant::now();
    for _ in 0..3 {
        assert!(recovery.allow(now));
    }
    assert!(!recovery.allow(now + Duration::from_secs(59)));
    assert!(recovery.allow(now + Duration::from_secs(60)));
}

fn link_modifier(m: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}
// Preserve physical cell positions for hit testing and underlines. Only soft
// wraps continue a token. Bound work on very long, unbroken output.
fn grid_link(
    grid: &alacritty_terminal::grid::Grid<alacritty_terminal::term::cell::Cell>,
    point: GridPoint,
) -> Option<(Range<usize>, String)> {
    use alacritty_terminal::index::Line;
    let cols = grid.columns();
    let top = grid.topmost_line().0;
    let wraps = |n| {
        grid[Line(n)][Column(cols - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    };
    let mut first = point.line.0;
    let mut last = first;
    while first > top && wraps(first - 1) {
        first -= 1;
        if (last - first) as usize * cols > 8192 {
            return None;
        }
    }
    while last < grid.bottommost_line().0 && wraps(last) {
        last += 1;
        if (last - first) as usize * cols > 8192 {
            return None;
        }
    }
    let mut chars = Vec::new();
    let mut cells = Vec::new();
    let mut hit = None;
    for n in first..=last {
        let row = &grid[Line(n)];
        for col in 0..cols {
            let cell = &row[Column(col)];
            let spacer = cell.flags.contains(Flags::WIDE_CHAR_SPACER);
            if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if n == point.line.0 && col == point.column.0 {
                hit = Some(chars.len().checked_sub(usize::from(spacer))?);
            }
            if spacer {
                continue;
            }
            let index = (n - top) as usize * cols + col;
            chars.push(cell.c);
            cells.push(index);
            for &c in cell.zerowidth().unwrap_or_default() {
                chars.push(c);
                cells.push(index);
            }
        }
    }
    let (range, value) = token_at(chars, hit?)?;
    Some((
        cells[range.start]
            ..cells
                .get(range.end)
                .copied()
                .unwrap_or((last - top + 1) as usize * cols),
        value,
    ))
}

#[core::prelude::v1::test]
fn wrapped_wide_links() {
    use alacritty_terminal::{grid::Grid, index::Line, term::cell::Cell};
    let mut grid = Grid::<Cell>::new(2, 6, 0);
    for (n, text) in ["/数 据  ", "库 /a x"].iter().enumerate() {
        for (i, c) in text.chars().enumerate() {
            grid[Line(n as i32)][Column(i)].c = c;
        }
    }
    for (n, i) in [(0, 2), (0, 4), (1, 1)] {
        grid[Line(n)][Column(i)]
            .flags
            .insert(Flags::WIDE_CHAR_SPACER);
    }
    grid[Line(0)][Column(5)]
        .flags
        .insert(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE);
    for (n, i) in [(0, 2), (0, 3), (1, 1), (1, 3)] {
        assert_eq!(
            grid_link(&grid, GridPoint::new(Line(n), Column(i))),
            Some((0..10, "/数据库/a".into()))
        );
    }
    grid[Line(0)][Column(5)].flags = Flags::empty();
    assert_eq!(
        grid_link(&grid, GridPoint::new(Line(0), Column(1)))
            .unwrap()
            .1,
        "/数据"
    );
}

enum SelectionTarget {
    Url(String),
    Path(String),
    Ip(std::net::IpAddr),
}
fn selection_target(text: &str) -> Option<SelectionTarget> {
    if text.len() > 4096 {
        return None;
    }
    if let Ok(ip) = text.parse::<std::net::IpAddr>() {
        return (!ip.is_unspecified() && !ip.is_multicast()).then_some(SelectionTarget::Ip(ip));
    }
    let (_, token) = token_at(text.chars().collect(), 0)?;
    if token != text {
        return None;
    }
    Some(
        if token.starts_with("http://") || token.starts_with("https://") {
            SelectionTarget::Url(token)
        } else {
            SelectionTarget::Path(token)
        },
    )
}

#[core::prelude::v1::test]
fn selected_targets_require_a_complete_safe_token() {
    assert!(matches!(
        selection_target("/var/tmp"),
        Some(SelectionTarget::Path(_))
    ));
    assert!(matches!(
        selection_target("::1"),
        Some(SelectionTarget::Ip(_))
    ));
    assert!(matches!(
        selection_target("https://example.org"),
        Some(SelectionTarget::Url(_))
    ));
    for invalid in [
        "",
        "https://user:pw@example.org",
        "0.0.0.0",
        "/tmp/x rm",
        "file:///foo",
    ] {
        assert!(selection_target(invalid).is_none())
    }
}

fn token_at(chars: Vec<char>, col: usize) -> Option<(std::ops::Range<usize>, String)> {
    let sep = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '<' | '>' | '(' | ')' | '|' | '‘' | '’' | '「' | '」' | '`'
            )
    };
    if sep(*chars.get(col)?) {
        return None;
    }
    let start = chars[..col]
        .iter()
        .rposition(|c| sep(*c))
        .map_or(0, |p| p + 1);
    let mut end = col
        + chars[col..]
            .iter()
            .position(|c| sep(*c))
            .unwrap_or(chars.len() - col);
    while end > col && matches!(chars[end - 1], ',' | ';' | ':' | '.' | '。' | '，') {
        end -= 1
    }
    if end <= col {
        return None;
    }
    let value: String = chars[start..end].iter().collect();
    if value.chars().any(char::is_control) {
        return None;
    }
    if value.starts_with("https://") || value.starts_with("http://") {
        let url = url::Url::parse(&value).ok()?;
        if !url.username().is_empty() || url.password().is_some() || url.host().is_none() {
            return None;
        }
    } else if value.contains("://")
        || value.starts_with("//")
        || !value.contains('/')
        || value == "/"
        || value.contains(['=', '\\', '*', '?', '@', ':', '$'])
        || value.ends_with("/..")
    {
        return None;
    }
    Some((start..end, value))
}
#[core::prelude::v1::test]
fn terminal_links() {
    assert_eq!(
        token_at("(https://example.org/a),".chars().collect(), 5)
            .unwrap()
            .1,
        "https://example.org/a"
    );
    assert!(token_at("file:///tmp/a".chars().collect(), 5).is_none());
    assert!(token_at("./src/main.rs".chars().collect(), 2).is_some());
}
