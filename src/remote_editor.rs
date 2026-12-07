use std::future::Future;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Root, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    h_flex,
    input::{
        Editor, EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputEvent,
        InputHighlighter, InputState, Position, Redo, Rope, RopeExt, Undo,
    },
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_sftp::{FileStamp, Sftp, TextFile};

use crate::{dialog_input::form_input, i18n::t, logging, visual};

pub type RefreshFiles = Arc<dyn Fn(&mut App)>;
const CONTEXT: &str = "RemoteEditor";

pub struct TextFileTarget {
    pub name: String,
    pub path: String,
    pub session: String,
}

actions!(remote_editor, [SaveTextFile]);

pub struct RemoteTextEditor {
    name: String,
    path: String,
    session: String,
    sftp: Arc<Sftp>,
    runtime: Arc<tokio::runtime::Runtime>,
    refresh: RefreshFiles,
    input: Entity<EditorState>,
    _subscription: Option<Subscription>,
    saved_text: String,
    stamp: Option<FileStamp>,
    bom: bool,
    crlf: bool,
    soft_wrap: bool,
    busy: bool,
    status: Option<String>,
    error: Option<String>,
}

impl RemoteTextEditor {
    fn create(
        window: &mut Window,
        cx: &mut App,
        target: TextFileTarget,
        file: TextFile,
        sftp: Arc<Sftp>,
        runtime: Arc<tokio::runtime::Runtime>,
        refresh: RefreshFiles,
    ) -> Entity<Self> {
        register_syntax();
        let TextFileTarget {
            name,
            path,
            session,
        } = target;
        let language = language_for_name(&path);
        let input = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .soft_wrap(true)
                .default_value(file.text.clone());
            if language == "log" {
                editor.set_highlighter_factory(
                    Rc::new(|_| Some(Box::new(LogHighlighter::default()))),
                    cx,
                );
            }
            editor
        });
        let editor = cx.new(|_| Self {
            name,
            path,
            session,
            sftp,
            runtime,
            refresh,
            input: input.clone(),
            _subscription: None,
            saved_text: file.text,
            stamp: Some(file.stamp),
            bom: file.bom,
            crlf: file.crlf,
            soft_wrap: true,
            busy: false,
            status: None,
            error: None,
        });
        let subscription_editor = editor.downgrade();
        let subscription = cx.subscribe(&input, move |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                let _ = subscription_editor.update(cx, |this, cx| {
                    this.status = None;
                    this.error = None;
                    cx.notify();
                });
            }
        });
        editor.update(cx, |this, _| this._subscription = Some(subscription));
        editor
    }

    fn dirty(&self, cx: &App) -> bool {
        self.input.read(cx).value().as_ref() != self.saved_text
    }

    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_input(window, cx);
        window.dispatch_action(Box::new(Undo), cx);
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_input(window, cx);
        window.dispatch_action(Box::new(Redo), cx);
    }

    fn search(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.open_search(replace, cx);
            input.focus(window, cx);
        });
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.soft_wrap = !self.soft_wrap;
        let soft_wrap = self.soft_wrap;
        self.input
            .update(cx, |input, cx| input.set_soft_wrap(soft_wrap, window, cx));
        self.focus_input(window, cx);
        cx.notify();
    }

    fn go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_line = self.input.read(cx).cursor_position().line + 1;
        let line_count = self.input.read(cx).value().lines().count().max(1);
        let line_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(current_line.to_string())
                .placeholder(t!("Line number"))
        });
        let input = line_input.clone();
        let content_input = line_input.clone();
        let editor = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let content_input = content_input.clone();
            let editor = editor.clone();
            dialog
                .title(t!("Go to line"))
                .width(px(360.))
                .content(move |content, window, cx| {
                    content.child(form_input(&content_input, window, cx, |input| {
                        input.id("editor-line-number")
                    }))
                })
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label(t!("Cancel")).outline()),
                        )
                        .child(
                            DialogAction::new().child(Button::new("go").label(t!("Go")).primary()),
                        ),
                )
                .button_props(DialogButtonProps::default().ok_text(t!("Go")).on_ok(
                    move |_, window, cx| {
                        let Ok(line) = input.read(cx).value().trim().parse::<usize>() else {
                            window.push_notification(t!("Enter a valid line number."), cx);
                            return false;
                        };
                        if line == 0 || line > line_count {
                            window.push_notification(
                                t!(
                                    "Line number must be between 1 and {count}.",
                                    count = line_count
                                ),
                                cx,
                            );
                            return false;
                        }
                        window.close_dialog(cx);
                        editor.update(cx, |editor, cx| {
                            editor.input.update(cx, |input, cx| {
                                input.set_cursor_position(
                                    Position::new((line - 1) as u32, 0),
                                    window,
                                    cx,
                                );
                            });
                        });
                        true
                    },
                ))
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(stamp) = self.stamp.clone() else {
            self.error = Some(t!("Reload the file before saving.").into_owned());
            cx.notify();
            return;
        };
        let text = self.input.read(cx).value().to_string();
        if text == self.saved_text {
            return;
        }
        let sftp = self.sftp.clone();
        let operation_path = self.path.clone();
        let log_path = self.path.clone();
        let bom = self.bom;
        let crlf = self.crlf;
        self.busy = true;
        self.status = None;
        self.error = None;
        logging::debug(
            "editor",
            format!("saving remote text file {log_path:?}; bytes={}", text.len()),
        );
        cx.notify();
        let transfer_text = text.clone();
        self.spawn(
            async move {
                sftp.write_text(&operation_path, &transfer_text, &stamp, bom, crlf)
                    .await
            },
            move |this, result, _, cx| {
                this.busy = false;
                match result {
                    Ok(stamp) => {
                        this.saved_text = text;
                        this.stamp = Some(stamp);
                        this.status = Some(t!("Saved.").into_owned());
                        (this.refresh)(cx);
                    }
                    Err(err) => {
                        logging::warn("editor", format!("save {log_path:?} failed: {err:#}"));
                        this.error = Some(editor_error(&err));
                    }
                }
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.dirty(cx) {
            self.confirm_reload(window, cx);
            return;
        }
        self.start_reload(window, cx);
    }

    fn start_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let operation_path = self.path.clone();
        let log_path = self.path.clone();
        self.busy = true;
        self.status = None;
        self.error = None;
        logging::debug("editor", format!("reloading remote text file {log_path:?}"));
        cx.notify();
        self.spawn(
            async move { sftp.read_text(&operation_path).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(file) => this.apply_file(file, window, cx),
                    Err(err) => {
                        logging::warn("editor", format!("reload {log_path:?} failed: {err:#}"));
                        this.error = Some(editor_error(&err));
                    }
                }
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn apply_file(&mut self, file: TextFile, window: &mut Window, cx: &mut Context<Self>) {
        let cursor_line = self.input.read(cx).cursor_position().line;
        self.saved_text = file.text.clone();
        self.stamp = Some(file.stamp);
        self.bom = file.bom;
        self.crlf = file.crlf;
        self.input.update(cx, |input, cx| {
            input.set_value(file.text, window, cx);
            input.set_cursor_position(Position::new(cursor_line, 0), window, cx);
        });
        self.status = Some(t!("Reloaded.").into_owned());
    }

    fn confirm_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let editor = editor.clone();
            alert
                .title(t!("Discard unsaved changes?"))
                .description(t!(
                    "Reloading will replace your unsaved edits with the remote file."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Reload"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, window, cx| {
                            window.close_dialog(cx);
                            editor.update(cx, |this, cx| this.start_reload(window, cx));
                            false
                        }),
                )
        });
    }

    fn spawn<T, F, A>(&self, operation: F, apply: A, window: &Window, cx: &mut Context<Self>)
    where
        T: Send + 'static,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        A: FnOnce(&mut Self, anyhow::Result<T>, &mut Window, &mut Context<Self>) + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(operation.await);
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("The operation was cancelled.").into_owned()))
                .and_then(|result| result);
            let _ = this.update_in(cx, |this, window, cx| apply(this, result, window, cx));
        })
        .detach();
    }
}

pub(crate) struct RemoteEditorWindow {
    handle: WindowHandle<Root>,
    tabs: WeakEntity<RemoteEditorTabs>,
}

impl RemoteEditorWindow {
    pub(crate) fn activate_path(&self, path: &str, cx: &mut App) -> bool {
        self.handle
            .update(cx, |_, window, cx| {
                self.tabs
                    .update(cx, |tabs, cx| {
                        let Some(index) = tabs
                            .editors
                            .iter()
                            .position(|editor| editor.read(cx).path == path)
                        else {
                            return false;
                        };
                        window.activate_window();
                        tabs.activate(index, window, cx);
                        true
                    })
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    pub(crate) fn open_file(
        destination: &mut Option<Self>,
        cx: &mut App,
        target: TextFileTarget,
        file: TextFile,
        sftp: Arc<Sftp>,
        runtime: Arc<tokio::runtime::Runtime>,
        refresh: RefreshFiles,
    ) -> anyhow::Result<()> {
        if destination
            .as_ref()
            .is_some_and(|editor| editor.activate_path(&target.path, cx))
        {
            return Ok(());
        }
        // Leave the document available for a new window if the previous one closed.
        let mut document = Some((target, file, sftp, runtime, refresh));
        if let Some(editor) = destination.as_ref() {
            let _ = editor.handle.update(cx, |_, window, cx| {
                let _ = editor.tabs.update(cx, |tabs, cx| {
                    let (target, file, sftp, runtime, refresh) = document.take().unwrap();
                    let editor =
                        RemoteTextEditor::create(window, cx, target, file, sftp, runtime, refresh);
                    tabs.editors.push(editor);
                    window.activate_window();
                    tabs.activate(tabs.editors.len() - 1, window, cx);
                });
            });
        }
        let Some((target, file, sftp, runtime, refresh)) = document else {
            return Ok(());
        };
        let title = format!("{}:{}", target.session, target.path);
        let mut tabs_handle = None;
        let handle = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(640.)),
                    cx,
                ))),
                window_min_size: Some(size(px(480.), px(320.))),
                ..Default::default()
            },
            |window, cx| {
                let editor =
                    RemoteTextEditor::create(window, cx, target, file, sftp, runtime, refresh);
                editor.update(cx, |editor, cx| editor.focus_input(window, cx));
                let tabs = cx.new(|_| RemoteEditorTabs {
                    editors: vec![editor],
                    active: 0,
                });
                let close = tabs.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    close
                        .update(cx, |tabs, cx| tabs.request_close(None, window, cx))
                        .unwrap_or(true)
                });
                tabs_handle = Some(tabs.downgrade());
                cx.new(|cx| Root::new(tabs, window, cx))
            },
        )?;
        *destination = Some(Self {
            handle,
            tabs: tabs_handle.expect("editor window created its tab view"),
        });
        Ok(())
    }
}

struct RemoteEditorTabs {
    editors: Vec<Entity<RemoteTextEditor>>,
    active: usize,
}

impl RemoteEditorTabs {
    fn current(&self) -> &Entity<RemoteTextEditor> {
        &self.editors[self.active]
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        let document = self.current().read(cx);
        window.set_window_title(&format!("{}:{}", document.session, document.path));
        let input = document.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn close_editor(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.editors.len() == 1 {
            window.remove_window();
            return;
        }
        self.editors.remove(index);
        if index < self.active || self.active == self.editors.len() {
            self.active -= 1;
        }
        self.activate(self.active, window, cx);
    }

    // None closes the editor window and checks every document.
    fn request_close(
        &mut self,
        editor: Option<Entity<RemoteTextEditor>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let editors = editor
            .as_ref()
            .map(std::slice::from_ref)
            .unwrap_or(&self.editors);
        if editors.iter().any(|editor| editor.read(cx).busy) {
            window.push_notification(t!("Wait for the current operation to finish."), cx);
            return false;
        }
        if !editors.iter().any(|editor| editor.read(cx).dirty(cx)) {
            return true;
        }
        let tabs = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let tabs = tabs.clone();
            let editor = editor.clone();
            alert
                .title(t!("Discard unsaved changes?"))
                .description(t!("Your unsaved edits will be lost."))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Discard"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, window, cx| {
                            window.close_dialog(cx);
                            if let Some(editor) = &editor {
                                let _ = tabs.update(cx, |tabs, cx| {
                                    if let Some(index) =
                                        tabs.editors.iter().position(|item| item == editor)
                                    {
                                        tabs.close_editor(index, window, cx);
                                    }
                                });
                            } else {
                                window.remove_window();
                            }
                            false
                        }),
                )
        });
        false
    }
}

impl Render for RemoteEditorTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current().clone();
        v_flex()
            .id("remote-text-editor")
            .test_support()
            .size_full()
            .min_h_0()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SaveTextFile, window, cx| {
                this.current()
                    .update(cx, |editor, cx| editor.save(window, cx));
            }))
            .child(
                h_flex()
                    .id("remote-editor-tabs")
                    .w_full()
                    .flex_none()
                    .h(px(40.))
                    .items_end()
                    .px_2()
                    .pt_1p5()
                    .bg(visual::canvas(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .overflow_x_scroll()
                    .children(self.editors.iter().enumerate().map(|(index, editor)| {
                        let document = editor.read(cx);
                        let path = document.path.clone();
                        let close = editor.clone();
                        visual::work_tab(index == self.active, cx)
                            .id(("remote-editor-tab", index))
                            .test_support()
                            .aria_label(document.name.clone())
                            .max_w(px(240.))
                            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(path.clone())).into())
                            .on_click(cx.listener(move |tabs, _, window, cx| {
                                tabs.activate(index, window, cx)
                            }))
                            .child(
                                Icon::new(IconName::FileText)
                                    .small()
                                    .text_color(visual::icon(cx)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(document.name.clone()),
                            )
                            .when(document.dirty(cx), |tab| {
                                tab.child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(cx.theme().muted_foreground),
                                )
                            })
                            .child(
                                Button::new(("close-file-tab", index))
                                    .ghost()
                                    .flex_none()
                                    .size(px(22.))
                                    .p_0()
                                    .tooltip(t!("Close"))
                                    .icon(Icon::new(IconName::X).small())
                                    .disabled(document.busy)
                                    .on_click(cx.listener(move |tabs, _, window, cx| {
                                        cx.stop_propagation();
                                        if tabs.request_close(Some(close.clone()), window, cx) {
                                            tabs.close_editor(index, window, cx);
                                        }
                                    })),
                            )
                    })),
            )
            .child(div().flex_1().min_h_0().child(current))
    }
}

fn toolbar_button(
    id: &'static str,
    icon: IconName,
    label: std::borrow::Cow<'static, str>,
    enabled: bool,
    active: bool,
    cx: &App,
) -> Button {
    let color = if active {
        cx.theme().primary
    } else {
        visual::icon(cx)
    };
    Button::new(id)
        .ghost()
        .w(px(28.))
        .h(px(28.))
        .p_0()
        .tooltip(label)
        .icon(Icon::new(icon).small().text_color(color))
        .when(active, |button| button.bg(visual::selected(cx)))
        .disabled(!enabled)
}

impl Render for RemoteTextEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let dirty = self.dirty(cx);
        let save_editor = cx.entity().clone();
        let undo_editor = cx.entity().clone();
        let redo_editor = cx.entity().clone();
        let find_editor = cx.entity().clone();
        let replace_editor = cx.entity().clone();
        let line_editor = cx.entity().clone();
        let wrap_editor = cx.entity().clone();
        let reload_editor = cx.entity().clone();
        let cursor = self.input.read(cx).cursor_position();
        let format = match (self.bom, self.crlf) {
            (true, true) => "UTF-8 BOM · CRLF",
            (true, false) => "UTF-8 BOM",
            (false, true) => "UTF-8 · CRLF",
            (false, false) => "UTF-8",
        };
        let language = language_label(language_for_name(&self.path));
        let line_ending = if self.crlf { "CRLF" } else { "LF" };
        let status_color = if self.error.is_some() {
            cx.theme().danger
        } else if self.status.is_some() {
            cx.theme().success
        } else {
            cx.theme().muted_foreground
        };
        let save_enabled = !busy && dirty;
        v_flex()
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .h(px(38.))
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted)
                    .child(
                        toolbar_button(
                            "save-file",
                            IconName::Save,
                            t!("Save"),
                            save_enabled,
                            false,
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            save_editor.update(cx, |this, cx| this.save(window, cx));
                        }),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(cx.theme().border))
                    .child(
                        toolbar_button("undo", IconName::Undo2, t!("Undo"), !busy, false, cx)
                            .on_click(move |_, window, cx| {
                                undo_editor.update(cx, |this, cx| this.undo(window, cx));
                            }),
                    )
                    .child(
                        toolbar_button("redo", IconName::Redo2, t!("Redo"), !busy, false, cx)
                            .on_click(move |_, window, cx| {
                                redo_editor.update(cx, |this, cx| this.redo(window, cx));
                            }),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(cx.theme().border))
                    .child(
                        toolbar_button("find", IconName::Search, t!("Find"), !busy, false, cx)
                            .on_click(move |_, window, cx| {
                                find_editor.update(cx, |this, cx| this.search(false, window, cx));
                            }),
                    )
                    .child(
                        toolbar_button(
                            "replace",
                            IconName::Replace,
                            t!("Replace"),
                            !busy,
                            false,
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            replace_editor.update(cx, |this, cx| this.search(true, window, cx));
                        }),
                    )
                    .child(
                        toolbar_button(
                            "go-to-line",
                            IconName::Hash,
                            t!("Go to line"),
                            !busy,
                            false,
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            line_editor.update(cx, |this, cx| this.go_to_line(window, cx));
                        }),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(cx.theme().border))
                    .child(
                        toolbar_button(
                            "word-wrap",
                            IconName::TextWrap,
                            t!("Word wrap"),
                            !busy,
                            self.soft_wrap,
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            wrap_editor.update(cx, |this, cx| this.toggle_wrap(window, cx));
                        }),
                    )
                    .child(
                        toolbar_button(
                            "reload-file",
                            IconName::RefreshCw,
                            t!("Reload"),
                            !busy,
                            false,
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            reload_editor.update(cx, |this, cx| this.reload(window, cx));
                        }),
                    )
                    .child(div().flex_1())
                    .when(busy, |this| {
                        this.child(
                            Icon::new(IconName::LoaderCircle)
                                .small()
                                .text_color(visual::icon(cx)),
                        )
                    }),
            )
            .child(
                Editor::new(&self.input)
                    .text_size(px(14.))
                    .appearance(false)
                    .bordered(false)
                    .readonly(busy)
                    .h_full()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .bg(cx.theme().background),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .h(px(26.))
                    .items_center()
                    .px_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(status_color)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(
                                self.error
                                    .clone()
                                    .or_else(|| self.status.clone())
                                    .unwrap_or_default(),
                            ),
                    )
                    .child(status_item(language, cx))
                    .child(status_item(
                        t!(
                            "Ln {line}, Col {column}",
                            line = cursor.line + 1,
                            column = cursor.character + 1
                        ),
                        cx,
                    ))
                    .child(status_item(t!("UTF-8"), cx))
                    .child(status_item(format, cx))
                    .child(status_item(line_ending, cx)),
            )
    }
}

fn status_item(label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .px_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
}

fn language_label(language: &str) -> std::borrow::Cow<'static, str> {
    match language {
        "rust" => t!("Rust"),
        "python" => t!("Python"),
        "javascript" => t!("JavaScript"),
        "typescript" => t!("TypeScript"),
        "json" => t!("JSON"),
        "toml" => t!("TOML"),
        "yaml" => t!("YAML"),
        "html" => t!("HTML"),
        "css" => t!("CSS"),
        "bash" => t!("Shell"),
        "ini" => "INI".into(),
        "dockerfile" => "Dockerfile".into(),
        "nginx" => "Nginx".into(),
        "log" => t!("Log"),
        "markdown" => t!("Markdown"),
        "sql" => t!("SQL"),
        "xml" => t!("XML"),
        "go" => std::borrow::Cow::Borrowed("Go"),
        "java" => t!("Java"),
        "c" => t!("C"),
        "cpp" => t!("C++"),
        _ => t!("Plain text"),
    }
}

pub(crate) fn editor_error(error: &anyhow::Error) -> String {
    let message = format!("{error:#}");
    if message.contains("remote file changed; reload before saving") {
        t!("The remote file changed. Reload it before saving again.").into_owned()
    } else if message.contains("NUL bytes") {
        t!("This looks like a binary file and cannot be edited as text.").into_owned()
    } else if message.contains("valid UTF-8") {
        t!("Only UTF-8 text files are supported.").into_owned()
    } else if message.contains("5 MiB") {
        t!("Text files up to 5 MiB can be edited.").into_owned()
    } else {
        message
    }
}

fn register_syntax() {
    use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for (name, language, highlights, injections) in [
            (
                "xml",
                tree_sitter_xml::LANGUAGE_XML,
                tree_sitter_xml::XML_HIGHLIGHT_QUERY,
                "",
            ),
            (
                "ini",
                tree_sitter_ini::LANGUAGE,
                tree_sitter_ini::HIGHLIGHTS_QUERY,
                "",
            ),
            (
                "nginx",
                tree_sitter_nginx::LANGUAGE,
                r#"
                    (comment) @comment
                    [(keyword) "location" "if" "map"] @keyword
                    [(var) (variable)] @variable
                    [(quoted_string_literal) (file) (location_route)] @string
                    [(numeric_literal) (time) (size)] @number
                    (boolean) @boolean
                    ["{" "}"] @punctuation.bracket
                    ";" @punctuation.delimiter
                "#,
                "",
            ),
            (
                "dockerfile",
                tree_sitter_containerfile::LANGUAGE,
                tree_sitter_containerfile::HIGHLIGHTS_QUERY,
                tree_sitter_containerfile::INJECTIONS_QUERY,
            ),
        ] {
            registry.register(
                name,
                &LanguageConfig::new(
                    name,
                    language.into(),
                    Vec::new(),
                    highlights,
                    injections,
                    "",
                ),
            );
        }
    });
}

pub(crate) fn language_for_name(path: &str) -> &'static str {
    let mut components = path.rsplit(['/', '\\']);
    let name = components.next().unwrap_or_default().to_ascii_lowercase();
    if name.ends_with(".log")
        || name.rsplit_once(".log.").is_some_and(|(_, suffix)| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        || matches!(name.as_str(), "syslog" | "messages")
    {
        return "log";
    }
    let mut server_configs = false;
    let mut nginx_path = false;
    for component in components {
        nginx_path |= component.eq_ignore_ascii_case("nginx");
        server_configs |= ["sites-available", "sites-enabled", "conf.d", "snippets"]
            .iter()
            .any(|directory| component.eq_ignore_ascii_case(directory));
    }
    if name == "nginx.conf"
        || (name.starts_with("nginx.") && name.ends_with(".conf"))
        || name.ends_with(".nginx")
        || (nginx_path
            && (name.ends_with(".conf")
                || matches!(
                    name.as_str(),
                    "mime.types" | "fastcgi_params" | "scgi_params" | "uwsgi_params"
                )
                || (server_configs && !name.contains('.'))))
    {
        return "nginx";
    }
    if name == "dockerfile"
        || name.starts_with("dockerfile.")
        || name.ends_with(".dockerfile")
        || name == "containerfile"
        || name.starts_with("containerfile.")
        || name.ends_with(".containerfile")
    {
        return "dockerfile";
    }
    match name.as_str() {
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zprofile"
        | ".envrc" => return "bash",
        ".gitconfig" | ".editorconfig" => return "ini",
        "cargo.lock" | "pipfile" => return "toml",
        _ => {}
    }
    let Some((_, extension)) = name.rsplit_once('.') else {
        return "plaintext";
    };
    match extension {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" | "tsx" => "typescript",
        "json" | "jsonl" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" => "css",
        "sh" | "bash" | "zsh" | "ksh" => "bash",
        "ini" | "cfg" | "cnf" | "repo" | "desktop" | "service" | "socket" | "timer" => "ini",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        "xml" | "svg" | "xsl" | "xsd" => "xml",
        "go" => "go",
        "java" => "java",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        _ if nginx_path && server_configs => "nginx",
        _ => "plaintext",
    }
}

#[derive(Default)]
struct LogHighlighter {
    text: Rope,
    dark: bool,
}

impl InputHighlighter for LogHighlighter {
    fn language(&self) -> SharedString {
        "log".into()
    }

    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.text = text.clone();
        self.dark = cx.theme().is_dark();
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut runs = Vec::new();
        let mut cursor = range.start;
        let first_line = self
            .text
            .offset_to_point(range.start.min(self.text.len()))
            .row;
        let last_line = self
            .text
            .offset_to_point(range.end.min(self.text.len()))
            .row;
        for line in first_line..=last_line {
            let text = self.text.slice_line(line).to_string();
            let Some(level) = log_level(&text) else {
                continue;
            };
            let offset = self.text.line_start_offset(line);
            let start = (offset + level.start()).max(range.start);
            let end = (offset + level.end()).min(range.end);
            if start >= end {
                continue;
            }
            if cursor < start {
                runs.push((cursor..start, HighlightStyle::default()));
            }
            let (light, dark) = match level.as_str().to_ascii_uppercase().as_str() {
                "FATAL" | "CRITICAL" | "CRIT" | "ALERT" | "EMERG" | "ERROR" => (0xb42318, 0xff938c),
                "WARN" | "WARNING" => (0x8b5200, 0xffc46a),
                "INFO" | "NOTICE" => (0x175ca5, 0x8fc5ff),
                _ => (0x566579, 0xadb9ca),
            };
            runs.push((
                start..end,
                HighlightStyle {
                    color: Some(rgb(if self.dark { dark } else { light }).into()),
                    ..HighlightStyle::default()
                },
            ));
            cursor = end;
        }
        if cursor < range.end {
            runs.push((cursor..range.end, HighlightStyle::default()));
        }
        runs
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

fn log_level(line: &str) -> Option<regex::Match<'_>> {
    use std::sync::LazyLock;
    const LEVEL: &str =
        "TRACE|DEBUG|INFO|NOTICE|WARN(?:ING)?|ERROR|FATAL|CRIT(?:ICAL)?|ALERT|EMERG";
    static TEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s*(?:\[?\d{{4}}[-/]\d{{2}}[-/]\d{{2}}[\x20T]\d{{2}}:\d{{2}}:\d{{2}}(?:[.,]\d+)?(?:Z|[+-]\d{{2}}:?\d{{2}})?\]?\s+)?(?:\[[^\]\r\n]{{1,80}}\]\s+)*?\[?(?P<level>{LEVEL})(?:\]|\b)"
        )).expect("valid text log level pattern")
    });
    static JSON: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(&format!(
            r#"(?i)[{{,]\s*"(?:level|severity|log.level)"\s*:\s*"(?P<level>{LEVEL})""#
        ))
        .expect("valid JSON log level pattern")
    });
    let captures = if line.trim_start().starts_with('{') {
        JSON.captures(line)
    } else {
        TEXT.captures(line)
    };
    captures?.name("level")
}

#[cfg(test)]
mod tests {
    use super::language_for_name;

    #[test]
    fn editor_languages_follow_file_extensions() {
        assert_eq!(language_for_name("main.rs"), "rust");
        assert_eq!(language_for_name("nginx.conf"), "nginx");
        assert_eq!(language_for_name("/etc/nginx/conf.d/proxy.conf"), "nginx");
        assert_eq!(
            language_for_name("/etc/nginx/sites-enabled/default"),
            "nginx"
        );
        assert_eq!(language_for_name("/etc/nginx/mime.types"), "nginx");
        assert_eq!(
            language_for_name("/etc/nginx/sites-enabled/example.com"),
            "nginx"
        );
        assert_eq!(language_for_name("/etc/systemd/journald.conf"), "plaintext");
        assert_eq!(language_for_name("/etc/nginx/conf.d/data.json"), "json");
        assert_eq!(language_for_name("settings.YAML"), "yaml");
        assert_eq!(language_for_name("README"), "plaintext");
    }

    #[test]
    fn log_levels_match_headers_and_json_fields() {
        assert_eq!(language_for_name("backend.log.1"), "log");
        assert_eq!(language_for_name("backend.log.gz"), "plaintext");
        for (line, expected) in [
            ("2026-12-07 10:12:40.123 [main] INFO started", "INFO"),
            ("2026/12/07 10:12:41 [error] upstream unavailable", "error"),
            ("[WARN] WARN in the message", "WARN"),
            (r#"{"message":"started","level":"debug"}"#, "debug"),
        ] {
            assert_eq!(
                super::log_level(line).map(|level| level.as_str()),
                Some(expected),
                "{line}"
            );
        }
        assert!(super::log_level("connection returned ERROR in its message").is_none());
    }

    #[test]
    fn config_grammars_produce_colored_spans() {
        use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
        use gpui_kit::component::input::Rope;

        super::register_syntax();
        let theme = HighlightTheme::default_light();
        for (name, language, sample, token) in [
            (
                "nginx.conf",
                "nginx",
                "server {\n    listen 80;\n    location / {\n        proxy_pass http://backend;\n    }\n}\n",
                "listen",
            ),
            ("settings.yaml", "yaml", "name: demo", "name"),
            ("settings.json", "json", r#"{"name":"demo"}"#, "name"),
            ("Cargo.lock", "toml", r#"name = "demo""#, "name"),
            ("layout.xml", "xml", "<root id=\"demo\"/>", "root"),
            ("app.service", "ini", "[Service]\nExecStart=demo", "Service"),
            (".bashrc", "bash", "# example\necho demo", "# example"),
            (
                "Dockerfile.dev",
                "dockerfile",
                "FROM alpine\nRUN echo hello",
                "FROM",
            ),
        ] {
            assert_eq!(language_for_name(name), language);
            let mut highlighter = SyntaxHighlighter::new(language);
            assert_eq!(highlighter.language().as_ref(), language);
            highlighter.update(None, &Rope::from(sample), None);
            let offset = sample.find(token).unwrap();
            assert!(
                highlighter
                    .styles(&(0..sample.len()), theme.as_ref())
                    .iter()
                    .any(|(range, style)| range.contains(&offset) && style.color.is_some()),
                "{name} did not highlight {token}"
            );
        }
    }

    #[test]
    fn editor_uses_finalshell_editing_controls() {
        let source = include_str!("remote_editor.rs");
        assert!(source.contains(".line_number(true)"));
        assert!(source.contains(".soft_wrap(true)"));
        assert!(source.contains("IconName::Undo2"));
        assert!(source.contains("IconName::Redo2"));
        assert!(source.contains("input.open_search(replace, cx)"));
        assert!(source.contains("input.set_soft_wrap(soft_wrap, window, cx)"));
        assert!(source.contains("input.set_cursor_position("));
        assert!(source.contains("UTF-8 BOM · CRLF"));
        assert!(source.contains("border_color(cx.theme().primary.opacity(0.35))"));
        assert!(source.contains("border_color(cx.theme().border.opacity(0.25))"));
    }
}
