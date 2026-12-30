use super::{RemoteTextEditor, TextEncoding, t};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable, WindowExt,
        button::{Button, ButtonVariants as _},
        dialog::DialogButtonProps,
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const KEEP: usize = 5;
const MAX_BYTES: u64 = 5 * 1024 * 1024;

fn versions(dir: &Path) -> anyhow::Result<Vec<(i64, PathBuf)>> {
    let mut list = Vec::new();
    if !dir.try_exists()? {
        return Ok(list);
    }
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        if !item.file_type()?.is_file() {
            continue;
        }
        let name = item.file_name();
        if let Some(ts) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".bak"))
            .and_then(|s| s.parse::<i64>().ok())
        {
            list.push((ts, item.path()));
        }
    }
    list.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(list)
}

pub(super) fn store_backup(dir: &Path, bytes: &[u8], encoding: TextEncoding) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let history = versions(dir)?;
    let kind = TextEncoding::ALL
        .iter()
        .position(|e| *e == encoding)
        .unwrap() as u8;
    if let Some((_, latest)) = history.first()
        && let Ok((prior, old)) = load(latest)
        && prior == encoding
        && old == bytes
    {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(b"WQB1")?;
    file.write_all(&[kind])?;
    file.write_all(
        &Sha256::new()
            .chain_update([kind])
            .chain_update(bytes)
            .finalize(),
    )?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let time = chrono::Utc::now()
        .timestamp_micros()
        .max(history.first().map_or(0, |v| v.0.saturating_add(1)));
    file.persist_noclobber(dir.join(format!("{time}.bak")))?;
    for (_, path) in history.iter().skip(KEEP - 1) {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn load(path: &Path) -> anyhow::Result<(TextEncoding, Vec<u8>)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut header = [0; 5];
    file.read_exact(&mut header)?;
    anyhow::ensure!(&header[..4] == b"WQB1", t!("Invalid backup").into_owned());
    let encoding = *TextEncoding::ALL
        .get(header[4] as usize)
        .ok_or_else(|| anyhow::anyhow!(t!("Invalid backup").into_owned()))?;
    let mut checksum = [0; 32];
    file.read_exact(&mut checksum)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        t!("Invalid backup").into_owned()
    );
    let actual: [u8; 32] = Sha256::new()
        .chain_update([header[4]])
        .chain_update(&bytes)
        .finalize()
        .into();
    anyhow::ensure!(actual == checksum, t!("Invalid backup").into_owned());
    Ok((encoding, bytes))
}

struct Revision {
    text: String,
    encoding: TextEncoding,
    crlf: bool,
}
impl Revision {
    fn label(&self) -> String {
        format!(
            "{} · {}",
            self.encoding.label(),
            if self.crlf { "CRLF" } else { "LF" }
        )
    }
}

fn differences(before: &str, after: &str) -> Vec<String> {
    if before == after {
        return vec![t!("No text changes.").into_owned()];
    }
    if [before, after]
        .iter()
        .any(|s| s.lines().take(100001).count() > 100000)
    {
        return vec![t!("Too many lines to compare.").into_owned()];
    }
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(350))
        .diff_lines(before, after);
    let mut rows = Vec::new();
    let mut size = 0;
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        for line in hunk.to_string().lines() {
            size += line.len();
            if rows.len() >= 500 || size > 128 * 1024 || line.len() > 8192 {
                rows.push(t!("Partial preview. More changes are not shown.").into_owned());
                return rows;
            }
            rows.push(line.to_owned());
        }
    }
    rows
}

impl RemoteTextEditor {
    pub(super) fn backup_dir(&self) -> Option<PathBuf> {
        let path = self.draft_path.as_ref()?;
        Some(
            path.parent()?
                .parent()?
                .join("editor-backups")
                .join(path.file_name()?),
        )
    }

    pub(super) fn backup_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editor = cx.entity().clone();
        let enabled = self.backup_on_save;
        let dir = self.backup_dir();
        Button::new("editor-backups")
            .small()
            .ghost()
            .label(if enabled {
                t!("Backup on save")
            } else {
                t!("Backups")
            })
            .disabled(self.busy || dir.is_none())
            .dropdown_menu(move |menu, _, _| {
                let Some(dir) = &dir else { return menu };
                let toggle = editor.clone();
                let manual = editor.clone();
                let mut menu = menu
                    .item(
                        PopupMenuItem::new(t!("Back up locally before saving this tab"))
                            .checked(enabled)
                            .on_click(move |_, _, cx| {
                                toggle.update(cx, |this, cx| {
                                    this.backup_on_save = !enabled;
                                    cx.notify();
                                })
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Back up last saved version")).on_click(
                            move |_, window, cx| {
                                manual.update(cx, |this, cx| this.backup_now(window, cx))
                            },
                        ),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Local · Unencrypted · Last 5 versions"))
                            .disabled(true),
                    );
                let history = match versions(dir) {
                    Ok(list) => list,
                    Err(err) => {
                        return menu.item(PopupMenuItem::new(err.to_string()).disabled(true));
                    }
                };
                for (ts, path) in &history {
                    let Some(date) = chrono::DateTime::from_timestamp_micros(*ts) else {
                        continue;
                    };
                    let label = date
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string();
                    let path = path.clone();
                    let view = editor.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.preview_revision(Some(path.clone()), window, cx)
                        });
                    }));
                }
                if history.is_empty() {
                    return menu;
                }
                let clear = Arc::new(history);
                menu.separator()
                    .item(PopupMenuItem::new(t!("Delete local backups")).on_click(
                        move |_, window, cx| {
                            let files = clear.clone();
                            window.open_alert_dialog(cx, move |alert, _, _| {
                                let alert = crate::overlay::alert(alert);
                                let files = files.clone();
                                alert
                                    .title(t!("Delete local backups for this file?"))
                                    .button_props(
                                        DialogButtonProps::default()
                                            .show_cancel(true)
                                            .ok_text(t!("Delete"))
                                            .on_ok(move |_, window, cx| {
                                                for (_, file) in files.iter() {
                                                    if let Err(err) = std::fs::remove_file(file) {
                                                        window
                                                            .push_notification(err.to_string(), cx);
                                                        return true;
                                                    }
                                                }
                                                true
                                            }),
                                    )
                            });
                        },
                    ))
            })
    }

    fn backup_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.backup_dir() else { return };
        let data = self.original.clone();
        let encoding = self.saved_encoding;
        self.busy = true;
        cx.notify();
        self.spawn(
            async move {
                tokio::task::spawn_blocking(move || store_backup(&dir, &data, encoding)).await?
            },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => window.push_notification(t!("Local backup saved."), cx),
                    Err(err) => window.push_notification(err.to_string(), cx),
                }
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(super) fn compare_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_revision(None, window, cx);
    }

    fn preview_revision(
        &mut self,
        backup: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.preview {
            return;
        }
        let restore = backup.is_some();
        let current = Revision {
            text: self.input.read(cx).value().to_string(),
            encoding: self.encoding,
            crlf: self.crlf,
        };
        let path = self.path.clone();
        let sftp = self.sftp.clone();
        let baseline = self.original.clone();
        self.busy = true;
        cx.notify();
        let operation = async move {
            let (before, after, changed) = if let Some(path) = backup {
                let revision = tokio::task::spawn_blocking(move || {
                    let (encoding, bytes) = load(&path)?;
                    let (text, crlf) = wqshell_sftp::decode_with_encoding(&bytes, encoding)?;
                    anyhow::Ok(Revision {
                        text,
                        encoding,
                        crlf,
                    })
                })
                .await??;
                (current, revision, false)
            } else {
                let file = sftp.open_editor_text(&path, false).await?;
                let source = Revision {
                    text: file.text,
                    encoding: file.encoding,
                    crlf: file.crlf,
                };
                (source, current, file.original != baseline)
            };
            tokio::task::spawn_blocking(move || {
                let labels = format!("{}  →  {}", before.label(), after.label());
                let rows = differences(&before.text, &after.text);
                (labels, rows, changed, restore.then_some(after))
            })
            .await
            .map_err(anyhow::Error::from)
        };
        self.spawn(
            operation,
            |this, result, window, cx| {
                this.busy = false;
                cx.notify();
                match result {
                    Ok((labels, rows, changed, backup)) => {
                        this.show_comparison(labels, rows, changed, backup, window, cx)
                    }
                    Err(err) => window.push_notification(super::editor_error(&err), cx),
                }
            },
            window,
            cx,
        );
    }

    fn show_comparison(
        &self,
        labels: String,
        rows: Vec<String>,
        changed: bool,
        backup: Option<Revision>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.entity().clone();
        let blocked = self.dirty(cx) || self.stamp.is_none();
        let backup = backup.map(Arc::new);
        let name = self.name.clone();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let alert = crate::overlay::alert(alert);
            let editor = editor.clone();
            let restore = backup.is_some();
            let backup = backup.clone();
            let can_restore = restore && !blocked;
            let width = (window.viewport_size().width - px(40.)).min(px(960.));
            let height = (window.viewport_size().height - px(240.)).clamp(px(80.), px(520.));
            let lines = v_flex()
                .id("revision-lines")
                .max_h(height)
                .overflow_y_scroll()
                .font_family("monospace")
                .text_sm()
                .children(rows.iter().map(|line| {
                    let color = match line.as_bytes().first() {
                        Some(b'+') => cx.theme().success,
                        Some(b'-') => cx.theme().danger,
                        Some(b'@') => cx.theme().primary,
                        _ => cx.theme().foreground,
                    };
                    div().flex_none().text_color(color).child(line.clone())
                }));
            let source = if restore {
                t!("Editor → Local backup")
            } else {
                t!("Remote file → Editor")
            };
            let hint = if blocked {
                t!("Save or discard edits before restoring.")
            } else {
                t!("Restoring only changes the editor. Save to update the remote file.")
            };
            let description = v_flex()
                .gap_2()
                .child(labels.clone())
                .when(changed, |el| {
                    let warning = t!("Remote content changed. Copy your edits before reloading.");
                    el.child(div().text_color(cx.theme().warning).child(warning))
                })
                .when(restore, |el| el.child(hint))
                .child(lines);
            let buttons = DialogButtonProps::default()
                .show_cancel(can_restore)
                .ok_text(if can_restore {
                    t!("Restore")
                } else {
                    t!("Close")
                })
                .on_ok(move |_, window, cx| {
                    if can_restore && let Some(version) = &backup {
                        editor.update(cx, |this, cx| {
                            if this.busy || this.preview || this.dirty(cx) || this.stamp.is_none() {
                                return;
                            }
                            this.encoding = version.encoding;
                            this.crlf = version.crlf;
                            this.input.update(cx, |input, cx| {
                                input.set_value(version.text.clone(), window, cx)
                            });
                            this.schedule_draft(cx);
                            cx.notify();
                        });
                    }
                    true
                });
            alert
                .width(width)
                .title(format!("{source} · {name}"))
                .description(description)
                .button_props(buttons)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{TextEncoding, differences, load, store_backup, versions};

    #[test]
    fn backup_rotation_deduplicates_and_preserves_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for i in 0..7 {
            let bytes = [0xff, 0xfe, b'0' + i, 0, 13, 0, 10, 0];
            for _ in 0..2 {
                store_backup(path, &bytes, TextEncoding::Utf16Le).unwrap();
            }
        }
        let files = versions(path).unwrap();
        assert_eq!(files.len(), 5);
        for (i, (_, file)) in files.iter().enumerate() {
            let (enc, bytes) = load(file).unwrap();
            assert_eq!(enc, TextEncoding::Utf16Le);
            let (text, crlf) = wqshell_sftp::decode_with_encoding(&bytes, enc).unwrap();
            assert_eq!(text, format!("{}\n", 6 - i));
            assert!(crlf);
        }
        let latest = &files[0].1;
        let mut bytes = std::fs::read(latest).unwrap();
        bytes.pop();
        std::fs::write(latest, bytes).unwrap();
        assert!(load(latest).is_err());
    }

    #[test]
    fn unified_diff_is_directional_and_bounded() {
        let rows = differences("原文\n结尾\n", "修改\n结尾\n");
        assert!(rows.iter().any(|r| r == "-原文"));
        assert!(rows.iter().any(|r| r == "+修改"));
        assert!(rows.iter().any(|r| r.starts_with("@@")));
        assert!(differences("", "新增\n".repeat(2000).as_str()).len() <= 501);
        assert!(differences("a\n", "a").iter().any(|l| l.starts_with('-')));
    }
}
