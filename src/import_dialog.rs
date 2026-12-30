mod sources;
use sources::Source;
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

use crate::host_dialog::{Destination, jump_chain_reaches};
use crate::host_panel::HostPanel;
use crate::i18n::t;
use gpui_kit::component::input::{Input, InputEvent, InputState};

struct ImportModel {
    _search: Subscription,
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
    show_preview(
        Source::OpenSSH,
        path,
        result,
        store,
        panel,
        None,
        window,
        cx,
    );
}

pub(crate) fn format_card(
    action: &str,
    title: &'static str,
    hint: &str,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    use gpui_kit::component::Icon;
    let (mark, color) = match title {
        "FinalShell" => ("F", 0x3386da),
        "Xshell" => ("X", 0xe25454),
        "SecureCRT" => ("S", 0x129981),
        "MobaXterm" => ("M", 0xd68825),
        "OpenSSH" => (">_", 0x63728a),
        _ => ("WQ", 0x8661df),
    };
    let accent = rgb(color);
    h_flex()
        .id(ElementId::Name(format!("{action}-{title}").into()))
        .test_support()
        .aria_label(title)
        .w_full()
        .min_w_0()
        .items_center()
        .gap_3()
        .p_3()
        .cursor_pointer()
        .rounded_lg()
        .border_1()
        .border_color(crate::visual::divider(cx))
        .bg(crate::visual::surface(cx))
        .hover(|card| {
            card.bg(crate::visual::hover(cx))
                .border_color(cx.theme().primary.opacity(0.5))
        })
        .child(
            div()
                .flex()
                .flex_none()
                .size(px(36.))
                .items_center()
                .justify_center()
                .rounded_lg()
                .bg(accent.opacity(0.14))
                .text_color(accent)
                .font_weight(FontWeight::BOLD)
                .child(mark),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint.to_owned()),
                ),
        )
        .child(
            Icon::new(IconName::ChevronRight)
                .small()
                .text_color(cx.theme().muted_foreground),
        )
}

pub(crate) fn choose_source(
    panel: Entity<HostPanel>,
    destination: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let store = panel.read(cx).store.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::panel(dialog);
        let panel = panel.clone();
        let destination = destination.clone();
        let store = store.clone();
        dialog
            .title(t!("Import connections"))
            .width(px(560.))
            .content(move |body, _, cx| {
                body.child(
                    div().grid().grid_cols(2).gap_2().w_full().children(
                        [
                            Some(Source::FinalShell),
                            Some(Source::Xshell),
                            Some(Source::SecureCRT),
                            Some(Source::MobaXterm),
                            Some(Source::OpenSSH),
                            None,
                        ]
                        .into_iter()
                        .map(|kind| {
                            let title = kind.map(Source::label).unwrap_or("WqShell");
                            let panel = panel.clone();
                            let destination = destination.clone();
                            let store = store.clone();
                            let hint = match kind {
                                Some(Source::FinalShell) => "conn · JSON",
                                Some(Source::Xshell) => "Sessions · .xsh",
                                Some(Source::SecureCRT) => "Sessions · .ini",
                                Some(Source::MobaXterm) => ".ini · .mxtsessions · .moba",
                                Some(Source::OpenSSH) => "~/.ssh/config",
                                None => "WqShell · TOML",
                            };
                            format_card("import", title, hint, cx).on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                if let Some(source) = kind {
                                    choose_into(
                                        source,
                                        store.clone(),
                                        panel.clone(),
                                        destination.clone(),
                                        window,
                                        cx,
                                    );
                                } else {
                                    panel.update(cx, |p, cx| {
                                        p.import_connections(destination.clone(), window, cx)
                                    });
                                }
                            })
                        }),
                    ),
                )
            })
    });
}

pub(crate) fn restore(
    backup: wqshell_hosts::ConnectionBackup,
    destination: Option<String>,
    store: Store,
    panel: Entity<HostPanel>,
    window: &mut Window,
    cx: &mut App,
) {
    let groups = match store.groups() {
        Ok(g) => g,
        Err(e) => return window.push_notification(e.to_string(), cx),
    };
    let picker = Destination::new(groups, destination.as_deref(), window, cx);
    let backup = std::rc::Rc::new(backup);
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::panel(dialog);
        let form = picker.clone();
        let target = picker.clone();
        let store = store.clone();
        let panel = panel.clone();
        let backup = backup.clone();
        let folders = backup.group_count() > 0;
        dialog
            .title(t!(
                "Restore {count} hosts from backup",
                count = backup.host_count()
            ))
            .width(px(480.))
            .content(move |body, _, cx| {
                body.child(form.render(folders, cx)).child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Restore all entries, including duplicates.")),
                )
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
                            .child(Button::new("restore-backup").label(t!("Import")).primary()),
                    ),
            )
            .button_props(DialogButtonProps::default().ok_text(t!("Import")).on_ok(
                move |_, window, cx| {
                    let result = target.read(cx).and_then(|(parent, name)| {
                        store
                            .restore_into(
                                (*backup).clone(),
                                parent.as_deref(),
                                name.as_deref(),
                                target.preserve.get(),
                            )
                            .map_err(|e| e.to_string())
                    });
                    match result {
                        Ok(count) => {
                            panel.update(cx, |p, cx| p.reload(cx));
                            window.push_notification(
                                t!("Imported {count} host(s).", count = count),
                                cx,
                            );
                            true
                        }
                        Err(e) => {
                            window.push_notification(e, cx);
                            false
                        }
                    }
                },
            ))
    });
}

pub(crate) fn choose_into(
    source: Source,
    store: Store,
    panel: Entity<HostPanel>,
    destination: Option<String>,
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
            let _ = cx.update(|window, cx| {
                show_preview(source, path, result, store, panel, destination, window, cx)
            });
        })
        .detach();
}

fn show_preview(
    kind: Source,
    path: PathBuf,
    result: anyhow::Result<sources::Preview>,
    store: Store,
    panel: Entity<HostPanel>,
    destination: Option<String>,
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
    let groups = match store.groups() {
        Ok(g) => g,
        Err(e) => return window.push_notification(e.to_string(), cx),
    };
    let picker = Destination::new(groups, destination.as_deref(), window, cx);
    let folders = data.folders.iter().any(|path| !path.is_empty());
    let search = cx
        .new(|cx| InputState::new(window, cx).placeholder(t!("Search name, address or username")));
    let model = cx.new(|cx| ImportModel {
        _search: cx.subscribe_in(&search, window, |_, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                window.refresh();
                cx.notify();
            }
        }),
        candidates,
        checked,
        folders: data.folders,
    });
    let source = path.display().to_string();

    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = crate::overlay::panel(dialog);
        let list_height=(window.viewport_size().height-px(425.)).clamp(px(80.),px(300.));
        let model = model.clone();
        let store = store.clone();
        let panel = panel.clone();
        let source = source.clone();

        let form=picker.clone();
        let destination=picker.clone();
        let search=search.clone();
        let content_model = model.clone();
        let ok_model = model.clone();
        let ok_store = store.clone();
        let ok_panel = panel.clone();

        let count=model.read(cx).checked.iter().filter(|v|**v).count();
        dialog
            .title(format!("{} · {}", t!("Import connections"), kind.label()))
            .width(px(600.))
            .content(move |content, _, cx| {
                let state = content_model.read(cx);
                let chosen = state.checked.iter().filter(|v| **v).count();
                let total = state.candidates.len();
                let query=search.read(cx).value().trim().to_lowercase();
                let matches=|h:&wqshell_hosts::Host|query.is_empty()||[&h.name,&h.address,&h.username].iter().any(|v|v.to_lowercase().contains(&query));
                let visible=state.candidates.iter().enumerate().filter_map(|(i,c)|(!c.duplicate && matches(&c.host)).then_some(i)).collect::<Vec<_>>();
                let all=visible.iter().all(|&i|state.checked[i]);
                let select = content_model.clone();
                let mut list = v_flex().id("import-list").test_support().gap_1();
                if !state.candidates.iter().any(|c|matches(&c.host)) {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No importable hosts found in this config.")),
                    );
                }
                for (index, candidate) in state.candidates.iter().enumerate() {
                    if !matches(&candidate.host){continue;}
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
                    .child(form.render(folders,cx))
                    .child(crate::dialog_input::field_input(&search,cx,Input::new(&search).id("import-search").cleanable(true)))
                    .child(h_flex().items_center().justify_between()
                        .child(div().text_sm().child(t!("Selected {chosen} / {total} · Skipped {skipped}", chosen=chosen, total=total, skipped=skipped)))
                        .child(Button::new("import-select-all").small().outline()
                            .label(if all { t!("Deselect all") } else { t!("Select all") })
                            .disabled(visible.is_empty())
                            .on_click(move |_, window, cx| {
                                select.update(cx, |state, cx| {
                                    for &i in &visible {state.checked[i] = !all;}
                                    cx.notify();
                                });
                                window.refresh();
                            })))
                    .child(
                    div()
                        .id("import-form")
                        .max_h(list_height)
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
                            Button::new("import").disabled(count==0)
                                .label(t!("Import {count} hosts",count=count))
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
                    let (parent,name)=match destination.read(cx){Ok(pair)=>pair,Err(e)=>{window.push_notification(e,cx);return false;}};
                    let result = (|| -> anyhow::Result<usize> {
                        let mut all=ok_store.hosts()?;
                        all.extend(selected.iter().cloned());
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
                            if let Some(slot) = all.iter_mut().find(|h| h.id == host.id) {
                                *slot = host.clone();
                            }
                        }
                        let state=ok_model.read(cx);
                        let rows=selected.into_iter().zip(state.folders.iter().zip(&state.checked)
                            .filter(|(_,checked)|**checked).map(|(path,_)|if destination.preserve.get(){path.clone()}else{vec![]})).collect::<Vec<_>>();
                        ok_store.import_sessions_into(&rows,parent.as_deref(),name.as_deref())
                    })();
                    match result {
                        Ok(count) => {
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
                    None,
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

#[cfg(test)]
pub(crate) fn read_session_export(
    path: &std::path::Path,
    xshell: bool,
) -> Vec<ssh_config::SshConfigEntry> {
    let source = if xshell {
        Source::Xshell
    } else {
        Source::FinalShell
    };
    let data = source.read(path).unwrap();
    assert!(data.folders.iter().all(Vec::is_empty));
    data.entries
}
