use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, WindowExt,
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
    let entries = match ssh_config::load(&path) {
        Ok(entries) => entries,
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
    let candidates = ssh_config::plan_import(&entries, &store.hosts().unwrap_or_default());
    let checked = candidates.iter().map(|c| !c.duplicate).collect();
    let model = cx.new(|_| ImportModel {
        candidates,
        checked,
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
            .title(t!("Import SSH config"))
            .width(px(560.))
            .content(move |content, _, cx| {
                let state = content_model.read(cx);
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
                                .on_click(move |checked, _, cx| {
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
                content.child(
                    div()
                        .id("import-form")
                        .flex_1()
                        .overflow_y_scroll()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(source.clone()),
                        )
                        .child(list)
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!(
                                    "Passwords are not part of SSH config; set them after importing. ProxyJump is mapped to a saved host when one matches."
                                )),
                        ),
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
