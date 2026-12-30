mod revisions;
use crate::visual::ToolbarButton as _;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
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
use wqshell_sftp::{FileStamp, Sftp, TextEncoding, TextFile};

use crate::{dialog_input::form_input, i18n::t, logging, visual};

pub type RefreshFiles = Arc<dyn Fn(&mut App)>;
const CONTEXT: &str = "RemoteEditor";

pub struct TextFileTarget {
    pub name: String,
    pub path: String,
    pub session: String,
    pub host_identity: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct EditorDraft {
    baseline: String,
    text: String,
    encoding: usize,
    #[serde(default)]
    crlf: Option<bool>,
}

fn draft_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn draft_path(host: &str, remote: &str) -> Option<PathBuf> {
    let id = draft_hash(&format!("{host}\0{remote}"));
    Some(
        dirs::data_dir()?
            .join("wqshell")
            .join("editor-drafts")
            .join(id),
    )
}

fn write_draft(path: &Path, draft: &EditorDraft) -> anyhow::Result<()> {
    let parent = path.parent().expect("draft directory");
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), draft)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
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
    draft_path: Option<PathBuf>,
    draft_task: Option<Task<()>>,
    saved_text: String,
    original: Arc<[u8]>,
    saved_crlf: bool,
    backup_on_save: bool,
    stamp: Option<FileStamp>,
    encoding: TextEncoding,
    saved_encoding: TextEncoding,
    crlf: bool,
    preview: bool,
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
            host_identity,
        } = target;
        let draft_path = draft_path(&host_identity, &path);
        let draft = (!file.preview)
            .then(|| {
                draft_path
                    .as_ref()
                    .and_then(|path| std::fs::read(path).ok())
            })
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<EditorDraft>(&bytes).ok());
        let conflict = draft
            .as_ref()
            .is_some_and(|draft| draft.baseline != draft_hash(&file.text));
        let recovered = draft.is_some();
        let encoding = draft
            .as_ref()
            .and_then(|draft| TextEncoding::ALL.get(draft.encoding).copied())
            .unwrap_or(file.encoding);
        let crlf = draft
            .as_ref()
            .and_then(|draft| draft.crlf)
            .unwrap_or(file.crlf);
        let initial_text = draft.map_or_else(|| file.text.clone(), |draft| draft.text);
        let language = language_for_name(&path);
        let input = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .soft_wrap(true)
                .default_value(initial_text);
            if language == "log" {
                editor = editor
                    .tab_size(gpui_kit::component::input::TabSize {
                        tab_size: 4,
                        hard_tabs: true,
                    })
                    .wrapping_indent(gpui_kit::component::input::WrappingIndent::Same)
                    .indent_guides(true)
                    .folding(true);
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
            draft_path,
            draft_task: None,
            saved_text: file.text,
            stamp: (!conflict).then_some(file.stamp),
            encoding,
            saved_encoding: file.encoding,
            crlf,
            original: file.original,
            saved_crlf: file.crlf,
            backup_on_save: false,
            preview: file.preview,
            soft_wrap: true,
            busy: false,
            status: recovered.then(|| t!("Unsaved draft restored.").into_owned()),
            error: conflict.then(|| t!("The remote file changed since this draft was created. Copy the draft before reloading.").into_owned()),
        });
        let subscription_editor = editor.downgrade();
        let subscription = cx.subscribe(&input, move |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                let _ = subscription_editor.update(cx, |this, cx| {
                    this.status = None;
                    this.error = None;
                    this.schedule_draft(cx);
                    cx.notify();
                });
            }
        });
        editor.update(cx, |this, _| this._subscription = Some(subscription));
        editor
    }

    fn dirty(&self, cx: &App) -> bool {
        self.crlf != self.saved_crlf
            || self.encoding != self.saved_encoding
            || self.input.read(cx).value().as_ref() != self.saved_text
    }

    fn schedule_draft(&mut self, cx: &mut Context<Self>) {
        if self.preview || self.stamp.is_none() {
            return;
        }
        self.draft_task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = editor.update(cx, |editor, cx| editor.persist_draft(cx));
        }));
    }

    fn persist_draft(&self, cx: &App) {
        let Some(path) = &self.draft_path else {
            return;
        };
        if !self.dirty(cx) {
            self.remove_draft();
            return;
        }
        let draft = EditorDraft {
            baseline: draft_hash(&self.saved_text),
            crlf: Some(self.crlf),
            text: self.input.read(cx).value().to_string(),
            encoding: TextEncoding::ALL
                .iter()
                .position(|encoding| *encoding == self.encoding)
                .unwrap_or(0),
        };
        if let Err(error) = write_draft(path, &draft) {
            logging::warn("editor", format!("cannot write local draft: {error}"));
        }
    }

    fn remove_draft(&self) {
        if let Some(path) = &self.draft_path {
            let _ = std::fs::remove_file(path);
        }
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
            let dialog = crate::overlay::panel(dialog);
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
        self.save_then(window, cx, |_, _| {});
    }

    fn save_then(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_saved: impl FnOnce(&mut Window, &mut App) + Send + 'static,
    ) {
        if self.busy || self.preview {
            return;
        }
        let Some(stamp) = self.stamp.clone() else {
            self.error = Some(t!("Reload the file before saving.").into_owned());
            cx.notify();
            return;
        };
        let text = self.input.read(cx).value().to_string();
        if !self.dirty(cx) {
            return;
        }
        let sftp = self.sftp.clone();
        let operation_path = self.path.clone();
        let log_path = self.path.clone();
        let encoding = self.encoding;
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
        let original = self.original.clone();
        let backup = self.backup_on_save.then(|| self.backup_dir()).flatten();
        let old_encoding = self.saved_encoding;
        self.spawn(
            async move {
                if let Some(dir) = backup {
                    let bytes = original.clone();
                    tokio::task::spawn_blocking(move || {
                        revisions::store_backup(&dir, &bytes, old_encoding)
                    })
                    .await?
                    .map_err(|err| {
                        anyhow::anyhow!("{} {err}", t!("Local backup failed. Save cancelled."))
                    })?;
                }
                sftp.write_checked_edit(
                    &operation_path,
                    &transfer_text,
                    &stamp,
                    encoding,
                    crlf,
                    Some(&original),
                )
                .await
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok((stamp, original)) => {
                        this.original = original;
                        this.saved_crlf = crlf;
                        this.saved_text = text;
                        this.saved_encoding = encoding;
                        this.remove_draft();
                        this.stamp = Some(stamp);
                        this.status = Some(t!("Saved.").into_owned());
                        (this.refresh)(cx);
                        on_saved(window, cx);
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
            async move {
                sftp.open_editor_text(&operation_path, language_for_name(&operation_path) == "log")
                    .await
            },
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
        self.remove_draft();
        let cursor_line = self.input.read(cx).cursor_position().line;
        self.saved_text = file.text.clone();
        self.stamp = Some(file.stamp);
        self.encoding = file.encoding;
        self.saved_encoding = file.encoding;
        self.crlf = file.crlf;
        self.saved_crlf = file.crlf;
        self.original = file.original;
        self.preview = file.preview;
        self.input.update(cx, |input, cx| {
            input.set_value(file.text, window, cx);
            input.set_cursor_position(Position::new(cursor_line, 0), window, cx);
        });
        self.status = Some(t!("Reloaded.").into_owned());
    }

    fn confirm_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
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
    pub(crate) fn is_open(&self, cx: &mut App) -> bool {
        self.handle.update(cx, |_, _, _| ()).is_ok()
    }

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
        let handle = cx.open_window_sync(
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
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            let save_tabs = tabs.clone();
            let save_editor = editor.clone();
            let discard_tabs = tabs.clone();
            let discard_editor = editor.clone();
            dialog
                .title(t!("Unsaved changes"))
                .content(|content, _, _| content.child(t!("Save your changes before closing?")))
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label(t!("Cancel")).outline()),
                        )
                        .child(
                            Button::new("discard")
                                .label(t!("Discard"))
                                .outline()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = discard_tabs.update(cx, |tabs, cx| {
                                        tabs.finish_close(discard_editor.as_ref(), window, cx)
                                    });
                                }),
                        )
                        .child(
                            Button::new("save-close")
                                .label(t!("Save and close"))
                                .primary()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = save_tabs.update(cx, |tabs, cx| {
                                        tabs.save_before_close(save_editor.clone(), window, cx)
                                    });
                                }),
                        ),
                )
        });
        false
    }

    fn finish_close(
        &mut self,
        editor: Option<&Entity<RemoteTextEditor>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = editor {
            if let Some(index) = self.editors.iter().position(|item| item == editor) {
                editor.read(cx).remove_draft();
                self.close_editor(index, window, cx);
            }
        } else {
            for editor in &self.editors {
                editor.read(cx).remove_draft();
            }
            window.remove_window();
        }
    }

    fn save_before_close(
        &mut self,
        editor: Option<Entity<RemoteTextEditor>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = editor
            .as_ref()
            .map(std::slice::from_ref)
            .unwrap_or(&self.editors)
            .iter()
            .find(|item| item.read(cx).dirty(cx))
            .cloned();
        let Some(next) = next else {
            self.finish_close(editor.as_ref(), window, cx);
            return;
        };
        if let Some(index) = self.editors.iter().position(|item| item == &next) {
            self.activate(index, window, cx);
        }
        let tabs = cx.entity().downgrade();
        next.update(cx, |this, cx| {
            this.save_then(window, cx, move |window, cx| {
                window.defer(cx, move |window, cx| {
                    let _ = tabs.update(cx, |tabs, cx| tabs.save_before_close(editor, window, cx));
                });
            });
        });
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
                            .child(div().min_w_0().truncate().child(document.name.clone()))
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
    let button = Button::new(id);
    let button = if active || matches!(icon, IconName::Save) {
        button.frequent_tool(cx)
    } else {
        button.tool()
    };
    button
        .w(px(28.))
        .h(px(28.))
        .p_0()
        .tooltip(label)
        .icon(Icon::new(icon).small())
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
        let encoding = self.encoding;
        let encoding_editor = cx.entity().clone();
        let language = language_label(language_for_name(&self.path));
        let line_ending = if self.crlf { "CRLF" } else { "LF" };
        let status_color = if self.error.is_some() {
            cx.theme().danger
        } else if self.status.is_some() {
            cx.theme().success
        } else {
            cx.theme().muted_foreground
        };
        let save_enabled = !busy && dirty && !self.preview;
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
                    .when(!self.preview, |bar| {
                        bar.child(
                            Button::new("editor-diff")
                                .small()
                                .ghost()
                                .label(t!("Compare"))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.compare_remote(window, cx)
                                })),
                        )
                        .child(self.backup_menu(cx))
                    })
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
                    .text_size(cx.theme().font_size * 0.875)
                    .appearance(false)
                    .bordered(false)
                    .readonly(busy || self.preview)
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
                                    .or_else(|| {
                                        self.preview.then(|| t!("Read-only log tail").into_owned())
                                    })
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
                    .child(
                        Button::new("editor-encoding")
                            .small()
                            .ghost()
                            .disabled(busy || self.preview)
                            .label(encoding.label())
                            .accessibility_label(t!("File encoding"))
                            .dropdown_menu(move |menu, _, _| {
                                TextEncoding::ALL.into_iter().fold(menu, |menu, choice| {
                                    let editor = encoding_editor.clone();
                                    menu.item(
                                        PopupMenuItem::new(choice.label())
                                            .checked(choice == encoding)
                                            .on_click(move |_, _, cx| {
                                                editor.update(cx, |editor, cx| {
                                                    editor.encoding = choice;
                                                    editor.status = None;
                                                    editor.schedule_draft(cx);
                                                    cx.notify();
                                                })
                                            }),
                                    )
                                })
                            }),
                    )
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
    } else if message.contains("does not support atomic replacement") {
        t!("This server does not support atomic saves. The remote file was kept unchanged.")
            .into_owned()
    } else if message.contains("valid UTF-8") || message.contains("valid GB18030") {
        t!("The file could not be decoded as text.").into_owned()
    } else if message.contains("5 MiB") {
        t!("Text files up to 5 MiB can be edited.").into_owned()
    } else {
        message
    }
}

pub(crate) fn register_syntax() {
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

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        // Only offer folds for contiguous indented continuations. A new record
        // or blank line ends the block and must remain visible when folded.
        let mut ranges = Vec::new();
        let mut header = None;
        let mut end = 0;
        for (index, line) in text.iter_lines().enumerate() {
            let mut chars = line.chars();
            let first = chars.find(|c| !matches!(c, ' ' | '\t'));
            let blank = matches!(first, None | Some('\n' | '\r'));
            if !blank && matches!(line.chars().next(), Some(' ' | '\t')) {
                end = index;
                continue;
            }
            if let Some(start) = header.take()
                && end > start
            {
                ranges.push(FoldRange::new(start, end));
            }
            if !blank {
                header = Some(index);
            }
        }
        if let Some(start) = header
            && end > start
        {
            ranges.push(FoldRange::new(start, end));
        }
        ranges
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
    fn drafts_replace_atomically_and_keep_baseline() {
        use super::{EditorDraft, draft_hash, write_draft};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("draft");
        let baseline = draft_hash("original");
        for text in ["first edit", "newer edit"] {
            write_draft(
                &path,
                &EditorDraft {
                    baseline: baseline.clone(),
                    text: text.into(),
                    encoding: 2,
                    crlf: None,
                },
            )
            .unwrap();
        }
        let draft: EditorDraft = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(draft.baseline, baseline);
        assert_eq!(draft.text, "newer edit");
        assert_eq!(draft.encoding, 2);
    }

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
    fn log_fold_ranges_preserve_indented_frames_and_separate_entries() {
        use super::{FoldRange, InputHighlighter, LogHighlighter, Rope};
        let text =
            Rope::from_str("ERROR 错误\n\tat main\n    at run\nINFO next\n\nWARN end\n\tlast");
        let ranges = LogHighlighter::default().fold_ranges(&text);
        assert_eq!(ranges, vec![FoldRange::new(0, 2), FoldRange::new(5, 6)]);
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
        assert!(source.contains("TextEncoding::ALL"));
        assert!(source.contains("border_color(cx.theme().primary.opacity(0.35))"));
        assert!(source.contains("border_color(cx.theme().border.opacity(0.25))"));
    }
}
