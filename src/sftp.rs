use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use crate::i18n::t;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::Host;

#[derive(Clone)]
struct FileEntry {
    name: String,
    is_dir: bool,
    size: u64,
}

struct Pane {
    path: String,
    entries: Vec<FileEntry>,
    selected: Option<usize>,
    loading: bool,
    error: Option<String>,
}

impl Pane {
    fn new(path: String) -> Self {
        Self {
            path,
            entries: Vec::new(),
            selected: None,
            loading: true,
            error: None,
        }
    }
}

struct Transfer {
    name: String,
    upload: bool,
    transferred: u64,
    total: u64,
}

pub struct SftpView {
    host: Host,
    sftp: Arc<rssh_sftp::Sftp>,
    runtime: Arc<tokio::runtime::Runtime>,
    local: Pane,
    remote: Pane,
    transfer: Option<Transfer>,
    status: Option<String>,
}

impl SftpView {
    pub fn new(
        host: Host,
        sftp: rssh_sftp::Sftp,
        runtime: Arc<tokio::runtime::Runtime>,
        cx: &mut Context<Self>,
    ) -> Self {
        let sftp = Arc::new(sftp);
        let home = dirs::home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        let view = Self {
            host,
            sftp,
            runtime,
            local: Pane::new(home.clone()),
            remote: Pane::new(String::new()),
            transfer: None,
            status: None,
        };
        view.load_local(home, cx);
        let sftp = view.sftp.clone();
        view.spawn(
            async move {
                let home = sftp.canonicalize(".").await?;
                let entries = list_remote(&sftp, &home).await?;
                Ok((home, entries))
            },
            Self::set_remote_listing,
            cx,
        );
        view
    }

    /// Gracefully close the SFTP connection in the background.
    pub fn close(&self, cx: &mut App) {
        let sftp = self.sftp.clone();
        cx.spawn(async move |_| {
            sftp.close().await;
        })
        .detach();
    }

    fn spawn<T, F, A>(&self, op: F, apply: A, cx: &mut Context<Self>)
    where
        T: Send + 'static,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        A: FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(op.await);
        });
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| apply(this, result, cx));
        })
        .detach();
    }

    fn load_local(&self, path: String, cx: &mut Context<Self>) {
        cx.notify();
        self.spawn(
            async move {
                let mut entries = Vec::new();
                let mut dir = tokio::fs::read_dir(&path).await?;
                while let Some(entry) = dir.next_entry().await? {
                    let metadata = entry.metadata().await?;
                    entries.push(FileEntry {
                        name: entry.file_name().to_string_lossy().into_owned(),
                        is_dir: metadata.is_dir(),
                        size: metadata.len(),
                    });
                }
                sort_entries(&mut entries);
                Ok((path, entries))
            },
            |this, result, cx| {
                this.local.loading = false;
                match result {
                    Ok((path, entries)) => {
                        this.local.path = path;
                        this.local.entries = entries;
                        this.local.selected = None;
                        this.local.error = None;
                    }
                    Err(err) => this.local.error = Some(format!("{err:#}")),
                }
                cx.notify();
            },
            cx,
        );
    }

    fn load_remote(&self, path: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        self.spawn(
            async move {
                let entries = list_remote(&sftp, &path).await?;
                Ok((path, entries))
            },
            Self::set_remote_listing,
            cx,
        );
    }

    fn set_remote_listing(
        &mut self,
        result: anyhow::Result<(String, Vec<FileEntry>)>,
        cx: &mut Context<Self>,
    ) {
        self.remote.loading = false;
        match result {
            Ok((path, entries)) => {
                self.remote.path = path;
                self.remote.entries = entries;
                self.remote.selected = None;
                self.remote.error = None;
            }
            Err(err) => self.remote.error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.local.loading = true;
        self.remote.loading = true;
        self.load_local(self.local.path.clone(), cx);
        self.load_remote(self.remote.path.clone(), cx);
    }

    fn enter_row(&mut self, remote: bool, index: usize, cx: &mut Context<Self>) {
        let pane = if remote { &self.remote } else { &self.local };
        let Some(entry) = pane.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            let path = if remote {
                join_posix(&pane.path, &entry.name)
            } else {
                PathBuf::from(&pane.path)
                    .join(&entry.name)
                    .to_string_lossy()
                    .into_owned()
            };
            if remote {
                self.remote.loading = true;
                self.load_remote(path, cx);
            } else {
                self.local.loading = true;
                self.load_local(path, cx);
            }
        } else if remote {
            self.start_download(cx);
        } else {
            self.start_upload(cx);
        }
    }

    fn go_up(&mut self, remote: bool, cx: &mut Context<Self>) {
        if remote {
            let path = self.remote.path.trim_end_matches('/');
            let Some((parent, _)) = path.rsplit_once('/') else {
                return;
            };
            let parent = if parent.is_empty() { "/" } else { parent };
            if parent == self.remote.path {
                return;
            }
            self.remote.loading = true;
            self.load_remote(parent.to_string(), cx);
        } else {
            let Some(parent) = std::path::Path::new(&self.local.path).parent() else {
                return;
            };
            let parent = parent.to_string_lossy().into_owned();
            if parent == self.local.path {
                return;
            }
            self.local.loading = true;
            self.load_local(parent, cx);
        }
    }

    fn start_upload(&mut self, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            return;
        }
        let Some(index) = self.local.selected else {
            return;
        };
        let Some(entry) = self.local.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.status =
                Some(t!("Only files can be transferred; open the folder first.").into_owned());
            cx.notify();
            return;
        }
        let local = PathBuf::from(&self.local.path).join(&entry.name);
        let remote = join_posix(&self.remote.path, &entry.name);
        self.begin_transfer(entry.name, true, entry.size, local, remote, cx);
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            return;
        }
        let Some(index) = self.remote.selected else {
            return;
        };
        let Some(entry) = self.remote.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.status =
                Some(t!("Only files can be transferred; open the folder first.").into_owned());
            cx.notify();
            return;
        }
        let remote = join_posix(&self.remote.path, &entry.name);
        let local = PathBuf::from(&self.local.path).join(&entry.name);
        self.begin_transfer(entry.name, false, entry.size, local, remote, cx);
    }

    fn begin_transfer(
        &mut self,
        name: String,
        upload: bool,
        total: u64,
        local: PathBuf,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        self.transfer = Some(Transfer {
            name,
            upload,
            transferred: 0,
            total,
        });
        self.status = None;
        let sftp = self.sftp.clone();
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = if upload {
                sftp.upload(&local, &remote, |bytes| {
                    let _ = progress_tx.send(bytes);
                })
                .await
            } else {
                sftp.download(&remote, &local, |bytes| {
                    let _ = progress_tx.send(bytes);
                })
                .await
            };
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            while let Some(bytes) = progress_rx.recv().await {
                let updated = this.update(cx, |this, cx| {
                    if let Some(transfer) = &mut this.transfer {
                        transfer.transferred = bytes;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        let refresh_path = if upload {
            self.remote.path.clone()
        } else {
            self.local.path.clone()
        };
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the transfer was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.finish_transfer(result, upload, refresh_path, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_transfer(
        &mut self,
        result: anyhow::Result<u64>,
        upload: bool,
        refresh_path: String,
        cx: &mut Context<Self>,
    ) {
        let name = self.transfer.take().map(|t| t.name);
        match result {
            Ok(bytes) => {
                if let Some(name) = name {
                    self.status = Some(if upload {
                        t!(
                            "Uploaded {name} ({size}).",
                            name = name,
                            size = format_size(bytes)
                        )
                        .into_owned()
                    } else {
                        t!(
                            "Downloaded {name} ({size}).",
                            name = name,
                            size = format_size(bytes)
                        )
                        .into_owned()
                    });
                }
                if upload {
                    self.remote.loading = true;
                    self.load_remote(refresh_path, cx);
                } else {
                    self.local.loading = true;
                    self.load_local(refresh_path, cx);
                }
            }
            Err(err) => {
                self.status = Some(format!("{err:#}"));
                cx.notify();
            }
        }
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Folder name")));
        let view = cx.entity().clone();
        let base = self.remote.path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let view = view.clone();
            let base = base.clone();
            let input_for_content = input.clone();
            dialog
                .title(t!("New folder"))
                .width(px(360.))
                .content(move |content, _, _| {
                    content.child(Input::new(&input_for_content).id("folder-name"))
                })
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label(t!("Cancel")).outline()),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("ok").label(t!("Create")).primary()),
                        ),
                )
                .button_props(DialogButtonProps::default().ok_text(t!("Create")).on_ok(
                    move |_, window, cx| {
                        let value = input.read(cx).value().trim().to_string();
                        if value.is_empty() || value.contains('/') {
                            window.push_notification(t!("Enter a folder name without “/”."), cx);
                            return false;
                        }
                        let path = join_posix(&base, &value);
                        view.update(cx, |view, cx| view.create_folder(path, cx));
                        true
                    },
                ))
        });
    }

    fn create_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let refresh = self.remote.path.clone();
        self.spawn(
            async move { sftp.create_dir(&path).await },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Folder created.").into_owned());
                    this.remote.loading = true;
                    this.load_remote(refresh, cx);
                }
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.remote.selected else {
            return;
        };
        let Some(entry) = self.remote.entries.get(index).cloned() else {
            return;
        };
        let path = join_posix(&self.remote.path, &entry.name);
        let view = cx.entity().clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let path = path.clone();
            let name = entry.name.clone();
            let is_dir = entry.is_dir;
            alert
                .title(t!("Delete {name}?", name = name))
                .description(if is_dir {
                    t!("Only empty folders can be deleted.")
                } else {
                    t!("This cannot be undone.")
                })
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            let path = path.clone();
                            view.update(cx, |view, cx| view.delete_remote(path, is_dir, cx));
                            true
                        }),
                )
        });
    }

    fn delete_remote(&mut self, path: String, is_dir: bool, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let refresh = self.remote.path.clone();
        self.spawn(
            async move {
                if is_dir {
                    sftp.remove_dir(&path).await
                } else {
                    sftp.remove_file(&path).await
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Deleted.").into_owned());
                    this.remote.loading = true;
                    this.load_remote(refresh, cx);
                }
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let transferring = self.transfer.is_some();
        let can_upload = !transferring
            && self
                .local
                .selected
                .and_then(|i| self.local.entries.get(i))
                .is_some_and(|e| !e.is_dir);
        let can_download = !transferring
            && self
                .remote
                .selected
                .and_then(|i| self.remote.entries.get(i))
                .is_some_and(|e| !e.is_dir);
        let can_delete = !transferring && self.remote.selected.is_some();

        h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Icon::new(IconName::HardDrive)
                    .small()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .child(t!("Files · {name}", name = &self.host.name)),
            )
            .child(div().flex_1())
            .child(
                Button::new("sftp-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip(t!("Refresh"))
                    .disabled(transferring)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("sftp-new-folder")
                    .outline()
                    .small()
                    .icon(IconName::FolderPlus)
                    .label(t!("New folder"))
                    .disabled(transferring || self.remote.loading)
                    .on_click(cx.listener(|this, _, window, cx| this.new_folder(window, cx))),
            )
            .child(
                Button::new("sftp-delete")
                    .outline()
                    .small()
                    .icon(IconName::Trash)
                    .label(t!("Delete"))
                    .disabled(!can_delete)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx))),
            )
            .child(
                Button::new("sftp-download")
                    .outline()
                    .small()
                    .icon(IconName::Download)
                    .label(t!("Download"))
                    .disabled(!can_download)
                    .on_click(cx.listener(|this, _, _, cx| this.start_download(cx))),
            )
            .child(
                Button::new("sftp-upload")
                    .primary()
                    .small()
                    .icon(IconName::Upload)
                    .label(t!("Upload"))
                    .disabled(!can_upload)
                    .on_click(cx.listener(|this, _, _, cx| this.start_upload(cx))),
            )
            .into_any_element()
    }

    fn render_pane(&self, remote: bool, cx: &mut Context<Self>) -> AnyElement {
        let pane = if remote { &self.remote } else { &self.local };
        let side = if remote { "remote" } else { "local" };

        let rows: Vec<AnyElement> = if pane.loading {
            vec![
                h_flex()
                    .justify_center()
                    .py_6()
                    .child(
                        Icon::new(IconName::LoaderCircle).text_color(cx.theme().muted_foreground),
                    )
                    .into_any_element(),
            ]
        } else if let Some(error) = &pane.error {
            vec![
                div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error.clone())
                    .into_any_element(),
            ]
        } else if pane.entries.is_empty() {
            vec![
                div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("(empty)"))
                    .into_any_element(),
            ]
        } else {
            pane.entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let selected = pane.selected == Some(index);
                    h_flex()
                        .id(ElementId::Name(format!("{side}-row-{index}").into()))
                        .test_support()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .when(selected, |this| this.bg(cx.theme().secondary))
                        .hover(|this| this.bg(cx.theme().secondary))
                        .child(
                            Icon::new(if entry.is_dir {
                                IconName::Folder
                            } else {
                                IconName::File
                            })
                            .small()
                            .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .text_sm()
                                .child(entry.name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(if entry.is_dir {
                                    String::new()
                                } else {
                                    format_size(entry.size)
                                }),
                        )
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            let pane = if remote {
                                &mut this.remote
                            } else {
                                &mut this.local
                            };
                            pane.selected = Some(index);
                            if event.click_count() >= 2 {
                                this.enter_row(remote, index, cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect()
        };

        v_flex()
            .flex_1()
            .overflow_hidden()
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(if remote { t!("Remote") } else { t!("Local") }),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("sftp-up-{side}").into()))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowUp)
                            .tooltip(t!("Parent directory"))
                            .disabled(pane.loading)
                            .on_click(cx.listener(move |this, _, _, cx| this.go_up(remote, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(pane.path.clone()),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("{side}-files").into()))
                    .test_support()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(v_flex().children(rows)),
            )
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = match &self.transfer {
            Some(transfer) => {
                let transferred = format_size(transfer.transferred);
                let total = format_size(transfer.total);
                if transfer.upload {
                    t!(
                        "Uploading {name} — {transferred} / {total}",
                        name = &transfer.name,
                        transferred = transferred,
                        total = total,
                    )
                    .into_owned()
                } else {
                    t!(
                        "Downloading {name} — {transferred} / {total}",
                        name = &transfer.name,
                        transferred = transferred,
                        total = total,
                    )
                    .into_owned()
                }
            }
            None => self.status.clone().unwrap_or_default(),
        };
        h_flex()
            .id("sftp-status")
            .test_support()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            )
            .into_any_element()
    }
}

impl Render for SftpView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(self.render_toolbar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_pane(false, cx))
                    .child(div().w(px(1.)).h_full().bg(cx.theme().border))
                    .child(self.render_pane(true, cx)),
            )
            .child(self.render_status(cx))
    }
}

async fn list_remote(sftp: &rssh_sftp::Sftp, path: &str) -> anyhow::Result<Vec<FileEntry>> {
    let entries = sftp.list_dir(path).await?;
    Ok(entries
        .into_iter()
        .map(|entry| FileEntry {
            name: entry.name,
            is_dir: entry.is_dir,
            size: entry.size,
        })
        .collect())
}

fn join_posix(base: &str, name: &str) -> String {
    if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
