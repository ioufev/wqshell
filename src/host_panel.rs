use std::collections::HashSet;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::DialogButtonProps,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::{Group, Host, SecretStore, Store, host_key_passphrase_key, host_password_key};

use crate::{credential_dialog, group_dialog, host_dialog, i18n::t, import_dialog, visual};

pub enum HostPanelEvent {
    Activate(Host),
    Connect(Host),
    Files(Host),
    Settings,
    Changed,
}

impl EventEmitter<HostPanelEvent> for HostPanel {}

pub struct HostPanel {
    pub(crate) store: Store,
    pub(crate) secrets: Arc<dyn SecretStore>,
    groups: Vec<Group>,
    hosts: Vec<Host>,
    expanded: HashSet<String>,
    selected_id: Option<String>,
    search: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl HostPanel {
    pub fn new(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search hosts…")));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(&search, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        }));

        let groups = store.groups().unwrap_or_default();
        let hosts = store.hosts().unwrap_or_default();
        let expanded = groups.iter().map(|g| g.id.clone()).collect();
        Self {
            store,
            secrets,
            groups,
            hosts,
            expanded,
            selected_id: None,
            search,
            _subscriptions: subscriptions,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.groups = self.store.groups().unwrap_or_default();
        self.hosts = self.store.hosts().unwrap_or_default();
        for group in &self.groups {
            self.expanded.insert(group.id.clone());
        }
        if let Some(id) = &self.selected_id
            && !self.hosts.iter().any(|h| &h.id == id)
        {
            self.selected_id = None;
        }
        cx.emit(HostPanelEvent::Changed);
        cx.notify();
    }

    fn query<'a>(&self, cx: &'a App) -> std::borrow::Cow<'a, str> {
        self.search.read(cx).value().to_lowercase().into()
    }

    fn child_groups(&self, parent_id: Option<&str>) -> Vec<&Group> {
        self.groups
            .iter()
            .filter(|g| g.parent_id.as_deref() == parent_id)
            .collect()
    }

    fn hosts_in(&self, group_id: Option<&str>) -> Vec<&Host> {
        self.hosts
            .iter()
            .filter(|h| h.group_id.as_deref() == group_id)
            .collect()
    }

    fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        cx.notify();
    }

    fn delete_host(&mut self, host: &Host, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let secrets = Arc::clone(&self.secrets);
        let panel = cx.entity().clone();
        let id = host.id.clone();
        let name = host.name.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let store = store.clone();
            let secrets = Arc::clone(&secrets);
            let panel = panel.clone();
            let id = id.clone();
            alert
                .title(t!("Delete host {name}?", name = name))
                .description(t!(
                    "The saved password or key passphrase is removed from encrypted vault."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            if let Err(err) = store.delete_host(&id) {
                                log_error(err, cx);
                                return false;
                            }
                            let _ = secrets.delete(&host_password_key(&id));
                            let _ = secrets.delete(&host_key_passphrase_key(&id));
                            panel.update(cx, |panel, cx| panel.reload(cx));
                            true
                        }),
                )
        });
    }

    fn delete_group(&mut self, group: &Group, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let panel = cx.entity().clone();
        let id = group.id.clone();
        let name = group.name.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let store = store.clone();
            let panel = panel.clone();
            let id = id.clone();
            alert
                .title(t!("Delete group {name}?", name = name))
                .description(t!(
                    "Subgroups are deleted too; hosts inside move to the top level."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            if let Err(err) = store.delete_group(&id) {
                                log_error(err, cx);
                                return false;
                            }
                            panel.update(cx, |panel, cx| panel.reload(cx));
                            true
                        }),
                )
        });
    }

    fn render_host_row(&self, host: &Host, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected_id.as_deref() == Some(&host.id);
        let host_row = host.clone();
        let host_menu = host.clone();
        let host_files = host.clone();
        let host_edit = host.clone();
        let host_delete = host.clone();
        let panel = cx.entity().clone();
        let panel_files = cx.entity().clone();
        let panel_edit = cx.entity().clone();
        let panel_delete = cx.entity().clone();

        h_flex()
            .id(ElementId::Name(format!("host-{}", host.id).into()))
            .test_support()
            .w_full()
            .gap_2()
            .px_2()
            .py_1()
            .pl(px(8. + depth as f32 * 16.))
            .rounded_md()
            .cursor_pointer()
            .when(selected, |this| this.bg(visual::selected(cx)))
            .hover(|this| this.bg(visual::hover(cx)))
            .child(
                Icon::new(IconName::Server)
                    .small()
                    .text_color(visual::icon(cx)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().text_sm().child(host.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(host.address.clone()),
                    ),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.selected_id = Some(host_row.id.clone());
                if event.click_count() >= 2 {
                    cx.emit(HostPanelEvent::Activate(host_row.clone()));
                }
                cx.notify();
            }))
            .context_menu(move |menu, _, _| {
                let activate = host_menu.clone();
                let files = host_files.clone();
                let edit = host_edit.clone();
                let delete = host_delete.clone();
                let panel_activate = panel.clone();
                let panel_files = panel_files.clone();
                let panel_edit = panel_edit.clone();
                let panel_delete = panel_delete.clone();
                menu.item(
                    PopupMenuItem::new(t!("Connect"))
                        .icon(Icon::new(IconName::Play))
                        .on_click(move |_, _, cx| {
                            panel_activate.update(cx, |_, cx| {
                                cx.emit(HostPanelEvent::Connect(activate.clone()))
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Browse files"))
                        .icon(Icon::new(IconName::Folder))
                        .on_click(move |_, _, cx| {
                            panel_files
                                .update(cx, |_, cx| cx.emit(HostPanelEvent::Files(files.clone())));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Edit…"))
                        .icon(Icon::new(IconName::Pencil))
                        .on_click(move |_, window, cx| {
                            host_dialog::open_for_edit(&edit, window, cx, panel_edit.clone());
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("Delete…"))
                        .icon(Icon::new(IconName::Trash))
                        .on_click(move |_, window, cx| {
                            panel_delete
                                .update(cx, |panel, cx| panel.delete_host(&delete, window, cx));
                        }),
                )
            })
            .into_any_element()
    }

    fn render_group(&self, group: &Group, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let expanded = self.expanded.contains(&group.id);
        let child_groups = self.child_groups(Some(&group.id));
        let hosts = self.hosts_in(Some(&group.id));
        let count = hosts.len();

        let group_toggle = group.clone();
        let group_rename = group.clone();
        let group_delete = group.clone();
        let group_subgroup = group.clone();
        let panel_rename = cx.entity().clone();
        let panel_delete = cx.entity().clone();
        let panel_subgroup = cx.entity().clone();

        let mut children = Vec::new();
        if expanded {
            for child in child_groups {
                children.push(self.render_group(child, depth + 1, cx));
            }
            for host in hosts {
                children.push(self.render_host_row(host, depth + 1, cx));
            }
        }

        v_flex()
            .w_full()
            .child(
                h_flex()
                    .id(ElementId::Name(format!("group-{}", group.id).into()))
                    .test_support()
                    .w_full()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .pl(px(8. + depth as f32 * 16.))
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|this| this.bg(visual::hover(cx)))
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child(
                        Icon::new(IconName::Folder)
                            .small()
                            .text_color(visual::folder_icon(cx)),
                    )
                    .child(div().flex_1().text_sm().child(group.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_group(&group_toggle.id, cx);
                    }))
                    .context_menu(move |menu, _, _| {
                        let subgroup = group_subgroup.clone();
                        let rename = group_rename.clone();
                        let delete = group_delete.clone();
                        let panel_subgroup = panel_subgroup.clone();
                        let panel_rename = panel_rename.clone();
                        let panel_delete = panel_delete.clone();
                        menu.item(
                            PopupMenuItem::new(t!("New subgroup…"))
                                .icon(Icon::new(IconName::FolderPlus))
                                .on_click(move |_, window, cx| {
                                    group_dialog::open_new(
                                        Some(&subgroup.id),
                                        window,
                                        cx,
                                        panel_subgroup.clone(),
                                    );
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("Rename…"))
                                .icon(Icon::new(IconName::Pencil))
                                .on_click(move |_, window, cx| {
                                    group_dialog::open_rename(
                                        &rename,
                                        window,
                                        cx,
                                        panel_rename.clone(),
                                    );
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(t!("Delete…"))
                                .icon(Icon::new(IconName::Trash))
                                .on_click(move |_, window, cx| {
                                    panel_delete.update(cx, |panel, cx| {
                                        panel.delete_group(&delete, window, cx)
                                    });
                                }),
                        )
                    }),
            )
            .children(children)
            .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.query(cx).to_string();
        if !query.is_empty() {
            let matches: Vec<_> = self
                .hosts
                .iter()
                .filter(|h| {
                    h.name.to_lowercase().contains(&query)
                        || h.address.to_lowercase().contains(&query)
                        || h.username.to_lowercase().contains(&query)
                })
                .collect();
            if matches.is_empty() {
                return div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("No matching hosts."))
                    .into_any_element();
            }
            return v_flex()
                .w_full()
                .children(matches.into_iter().map(|h| self.render_host_row(h, 0, cx)))
                .into_any_element();
        }

        let mut rows = Vec::new();
        for group in self.child_groups(None) {
            rows.push(self.render_group(group, 0, cx));
        }
        for host in self.hosts_in(None) {
            rows.push(self.render_host_row(host, 0, cx));
        }
        if rows.is_empty() {
            return div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("No hosts yet. Click “New host” to add one."))
                .into_any_element();
        }
        v_flex().w_full().children(rows).into_any_element()
    }
}

fn host_management_menu(
    menu: PopupMenu,
    store: Store,
    secrets: Arc<dyn SecretStore>,
    panel: Entity<HostPanel>,
) -> PopupMenu {
    let import_panel = panel.clone();
    let group_panel = panel;
    menu.item(
        PopupMenuItem::new(t!("New host"))
            .icon(Icon::new(IconName::Plus))
            .on_click({
                let panel = group_panel.clone();
                move |_, window, cx| host_dialog::open_new(window, cx, panel.clone())
            }),
    )
    .item(
        PopupMenuItem::new(t!("New group"))
            .icon(Icon::new(IconName::FolderPlus))
            .on_click({
                let panel = group_panel.clone();
                move |_, window, cx| group_dialog::open_new(None, window, cx, panel.clone())
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(t!("Import ~/.ssh/config"))
            .icon(Icon::new(IconName::FileInput))
            .on_click({
                let store = store.clone();
                let panel = import_panel.clone();
                move |_, window, cx| import_dialog::open(store.clone(), panel.clone(), window, cx)
            }),
    )
    .item(
        PopupMenuItem::new(t!("Shared credentials"))
            .icon(Icon::new(IconName::KeyRound))
            .on_click({
                let store = store.clone();
                let secrets = secrets.clone();
                move |_, window, cx| {
                    credential_dialog::open(store.clone(), secrets.clone(), window, cx)
                }
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(t!("Settings"))
            .icon(Icon::new(IconName::Settings))
            .on_click({
                let panel = import_panel.clone();
                move |_, _, cx| panel.update(cx, |_, cx| cx.emit(HostPanelEvent::Settings))
            }),
    )
}

fn log_error(err: anyhow::Error, _cx: &mut App) {
    eprintln!("rssh: {err:#}");
}

impl Render for HostPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel_new_host = cx.entity().clone();
        let panel_management = cx.entity().clone();
        let management_store = self.store.clone();
        let management_secrets = Arc::clone(&self.secrets);

        v_flex()
            .size_full()
            .gap_3()
            .p_2()
            .bg(visual::sidebar(cx))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("host-management-menu")
                            .test_support()
                            .cursor_pointer()
                            .text_sm()
                            .child(t!("Hosts"))
                            .context_menu({
                                let store = management_store.clone();
                                let secrets = management_secrets.clone();
                                let panel = panel_management.clone();
                                move |menu, _, _| {
                                    host_management_menu(
                                        menu,
                                        store.clone(),
                                        secrets.clone(),
                                        panel.clone(),
                                    )
                                }
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("settings")
                                    .ghost()
                                    .xsmall()
                                    .icon(
                                        Icon::new(IconName::Settings).text_color(visual::icon(cx)),
                                    )
                                    .tooltip(t!("Settings"))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(HostPanelEvent::Settings);
                                    })),
                            )
                            .child(
                                Button::new("new-host")
                                    .primary()
                                    .xsmall()
                                    .icon(
                                        Icon::new(IconName::Plus)
                                            .text_color(cx.theme().button_primary_foreground),
                                    )
                                    .tooltip(t!("New host"))
                                    .on_click(move |_, window, cx| {
                                        host_dialog::open_new(window, cx, panel_new_host.clone());
                                    }),
                            ),
                    ),
            )
            .child(
                Input::new(&self.search)
                    .id("host-search")
                    .small()
                    .cleanable(true)
                    .prefix(
                        Icon::new(IconName::Search)
                            .small()
                            .text_color(visual::icon(cx)),
                    ),
            )
            .child(
                div()
                    .id("host-tree")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(self.render_tree(cx)),
            )
    }
}
