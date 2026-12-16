mod sources;
pub(crate) use sources::Source;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _, WindowExt,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    h_flex, v_flex,
};
use gpui_kit::*;
use wqshell_hosts::{Store, ssh_config};

use crate::host_dialog::jump_chain_reaches;
use crate::host_panel::HostPanel;
use crate::i18n::t;

struct ImportModel {
    candidates: Vec<ssh_config::ImportCandidate>,
    checked: Vec<bool>,
    folders: Vec<Vec<String>>,
}

/// Import hosts from the user's ~/.ssh/config.
pub fn open(store: Store, panel: Entity<HostPanel>, window: &mut Window, cx: &mut App) {
    match dirs::home_dir() {
        Some(home) => open_path(home.join(".ssh").join("config"), store, panel, window, cx),
        None => window.push_notification(t!("Cannot locate the home directory."), cx),
    }
}

/// Import from an explicit config path; public so tests can use a temp file.
pub fn open_path(
    path: PathBuf,
    store: Store,
    panel: Entity<HostPanel>,
    window: &mut Window,
    cx: &mut App,
) {
    let result = Source::OpenSSH.read(&path);
    show_preview(Source::OpenSSH, path, result, store, panel, window, cx);
}

pub(crate) fn choose(
    source: Source,
    store: Store,
    panel: Entity<HostPanel>,
    window: &mut Window,
    cx: &mut App,
) {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: !source.directory(),
        directories: source.directory(),
        multiple: false,
        prompt: Some(t!("Import").into()),
    });
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let path = match prompt.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => None,
                Ok(Err(error)) => {
                    let _ = cx.update(|window, cx| window.push_notification(error.to_string(), cx));
                    return;
                }
                Err(_) => None,
            };
            let Some(path) = path else { return };
            let input = path.clone();
            let result = executor.spawn(async move { source.read(&input) }).await;
            let _ = cx
                .update(|window, cx| show_preview(source, path, result, store, panel, window, cx));
        })
        .detach();
}

fn show_preview(
    kind: Source,
    path: PathBuf,
    result: anyhow::Result<sources::Preview>,
    store: Store,
    panel: Entity<HostPanel>,
    window: &mut Window,
    cx: &mut App,
) {
    let data = match result {
        Ok(data) => data,
        Err(err) => {
            window.push_notification(
                t!(
                    "Cannot read {path}: {err:#}",
                    path = path.display(),
                    err = err
                ),
                cx,
            );
            return;
        }
    };
    let existing = match store.hosts() {
        Ok(hosts) => hosts,
        Err(err) => {
            window.push_notification(err.to_string(), cx);
            return;
        }
    };
    let skipped = data.skipped;
    let candidates = ssh_config::plan_import(&data.entries, &existing);
    let skipped = skipped + candidates.iter().filter(|c| c.duplicate).count();
    let checked = candidates.iter().map(|c| !c.duplicate).collect();
    let model = cx.new(|_| ImportModel {
        candidates,
        checked,
        folders: data.folders,
    });
    let source = path.display().to_string();

    window.open_dialog(cx, move |dialog, _, _| {
        let model = model.clone();
        let store = store.clone();
        let panel = panel.clone();
        let source = source.clone();

        let content_model = model.clone();
        let ok_model = model.clone();
        let ok_store = store.clone();
        let ok_panel = panel.clone();

        dialog
            .title(format!("{} · {}", t!("Import connections"), kind.label()))
            .width(px(600.))
            .content(move |content, _, cx| {
                let state = content_model.read(cx);
                let chosen = state.checked.iter().filter(|v| **v).count();
                let total = state.candidates.len();
                let all = state.candidates.iter().zip(&state.checked).all(|(c,v)| c.duplicate || *v);
                let select = content_model.clone();
                let mut list = v_flex().id("import-list").test_support().gap_1();
                if state.candidates.is_empty() {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No importable hosts found in this config.")),
                    );
                }
                for (index, candidate) in state.candidates.iter().enumerate() {
                    let check_model = content_model.clone();
                    let mut detail = if candidate.host.username.is_empty() {
                        format!("{}:{}", candidate.host.address, candidate.host.port)
                    } else {
                        format!(
                            "{}@{}:{}",
                            candidate.host.username, candidate.host.address, candidate.host.port
                        )
                    };
                    if !state.folders[index].is_empty() {
                        detail.push_str(&format!(" · {}", state.folders[index].join(" / ")));
                    }
                    if let Some(jump) = &candidate.proxy_jump {
                        detail.push_str(&format!(" · {}", t!("via {jump}", jump = jump)));
                    }
                    if candidate.duplicate {
                        detail.push_str(&format!(" · {}", t!("already exists")));
                    }
                    list = list.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Checkbox::new(ElementId::Name(
                                    format!("import-check-{index}").into(),
                                ))
                                .checked(state.checked[index])
                                .disabled(candidate.duplicate)
                                .on_click(move |checked, window, cx| { window.refresh();
                                    let checked = *checked;
                                    check_model.update(cx, |m, cx| {
                                        m.checked[index] = checked;
                                        cx.notify();
                                    });
                                }),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .overflow_hidden()
                                    .child(div().text_sm().child(candidate.host.name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(detail),
                                    ),
                            ),
                    );
                }
                content
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).truncate().child(source.clone()))
                    .child(h_flex().items_center().justify_between()
                        .child(div().text_sm().child(t!("Selected {chosen} / {total} · Skipped {skipped}", chosen=chosen, total=total, skipped=skipped)))
                        .child(Button::new("import-select-all").small().outline()
                            .label(if all { t!("Deselect all") } else { t!("Select all") })
                            .disabled(total == 0)
                            .on_click(move |_, window, cx| {
                                select.update(cx, |state, cx| {
                                    state.checked = state.candidates.iter().map(|c| !all && !c.duplicate).collect();
                                    cx.notify();
                                });
                                window.refresh();
                            })))
                    .child(
                    div()
                        .id("import-form")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .child(list)
                    )
                    .child(div().text_xs().text_color(cx.theme().muted_foreground)
                        .child(if kind == Source::OpenSSH {
                            t!("Passwords are not part of SSH config; set them after importing. ProxyJump is mapped to a saved host when one matches.")
                        } else {
                            t!("Only connection details and folders are imported. Set up authentication after importing.")
                        })
                )
            })
            .footer(
                DialogFooter::new()
                    .gap_2()
                    .child(
                        DialogClose::new().child(Button::new("cancel").label(t!("Cancel")).outline()),
                    )
                    .child(
                        DialogAction::new().child(
                            Button::new("import")
                                .label(t!("Import"))
                                .primary()
                                .icon(IconName::FileInput),
                        ),
                    ),
            )
            .button_props(DialogButtonProps::default().ok_text(t!("Import")).on_ok(
                move |_, window, cx| {
                    let (mut selected, jumps): (Vec<_>, Vec<_>) = {
                        let state = ok_model.read(cx);
                        state
                            .candidates
                            .iter()
                            .zip(&state.checked)
                            .filter(|(_, checked)| **checked)
                            .map(|(c, _)| (c.host.clone(), c.proxy_jump.clone()))
                            .unzip()
                    };
                    if selected.is_empty() {
                        window.push_notification(t!("Select at least one host to import."), cx);
                        return false;
                    }
                    if kind != Source::OpenSSH {
                        let state = ok_model.read(cx);
                        let rows = selected.into_iter().zip(state.folders.iter().zip(&state.checked)
                            .filter(|(_, checked)| **checked).map(|(path, _)| path.clone())).collect::<Vec<_>>();
                        return match ok_store.import_sessions(&rows) {
                            Ok(count) => {
                                ok_panel.update(cx, |panel, cx| panel.reload(cx));
                                window.push_notification(t!("Imported {count} host(s).", count=count), cx);
                                true
                            }
                            Err(err) => { window.push_notification(err.to_string(), cx); false }
                        };
                    }
                    let result = (|| -> anyhow::Result<()> {
                        let mut all = ok_store.hosts()?;
                        for host in &mut selected {
                            host.sort_order = ok_store.next_host_sort_order(None)?;
                            ok_store.save_host(host)?;
                            all.push(host.clone());
                        }
                        // Resolve ProxyJump after saving so imported hosts can
                        // point at each other; skip self references and cycles.
                        for (host, alias) in selected.iter_mut().zip(&jumps) {
                            let Some(alias) = alias else { continue };
                            let Some(jump_id) = ssh_config::resolve_jump(alias, &all) else {
                                continue;
                            };
                            if jump_id == host.id {
                                continue;
                            }
                            let Some(jump) = all.iter().find(|h| h.id == jump_id).cloned()
                            else {
                                continue;
                            };
                            if jump_chain_reaches(&jump, Some(&host.id), &all) {
                                continue;
                            }
                            host.jump_host_id = Some(jump_id);
                            ok_store.save_host(host)?;
                            if let Some(slot) = all.iter_mut().find(|h| h.id == host.id) {
                                *slot = host.clone();
                            }
                        }
                        Ok(())
                    })();
                    match result {
                        Ok(()) => {
                            let count = selected.len();
                            ok_panel.update(cx, |panel, cx| panel.reload(cx));
                            window.push_notification(t!("Imported {count} host(s).", count = count), cx);
                            true
                        }
                        Err(err) => {
                            window.push_notification(format!("{err:#}"), cx);
                            false
                        }
                    }
                },
            ))
    });
}

#[cfg(test)]
mod preview_tests {
    use super::{Source, Store, show_preview};
    use gpui_kit::{AppContext as _, px, size};
    #[gpui_kit::test]
    fn cancel_preview_leaves_no_groups(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{component::Root, test::TestWindowExt as _};
        use wqshell_hosts::MemorySecretStore;
        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("conn/prod");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("1_connect_config.json"),
            r#"{"host":"example.org","user_name":"ops","conection_type":100}"#,
        )
        .unwrap();
        let mut panel = None;
        let handle = cx.open_window(size(px(900.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                crate::workspace::Workspace::new(
                    store.clone(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            panel = Some(view.read(cx).host_panel());
            Root::new(view, window, cx)
        });
        for (button, count) in [("cancel", 0), ("import", 1)] {
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let source = Source::FinalShell;
                show_preview(
                    source,
                    temp.path().into(),
                    source.read(temp.path()),
                    store.clone(),
                    panel.clone().unwrap(),
                    window,
                    cx,
                );
                window.render_frame(cx);
                for _ in 0..2 {
                    window.click("import-select-all", cx);
                    window.render_frame(cx);
                }
                window.click(button, cx);
            })
            .unwrap();
            assert_eq!(store.groups().unwrap().len(), count);
            assert_eq!(store.hosts().unwrap().len(), count);
        }
    }
}
