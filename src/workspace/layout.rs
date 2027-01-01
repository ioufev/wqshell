//! Main window session snapshot. Never serialize Host, terminal contents or shell input.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub(super) struct SessionHistory {
    path: Option<std::path::PathBuf>,
    previous: Option<Layout>,
    pub(super) opened: bool,
    expanded: bool,
}

fn remove_snapshot(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Layout {
    tabs: Vec<(String, Option<String>)>,
    splits: Vec<[usize; 2]>,
    active: Option<usize>,
    #[serde(default)]
    split_ratios: Vec<f32>,
    #[serde(default)]
    tools_hidden: Vec<bool>,
}

fn location() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|p| p.join("wqshell/workspace.json"))
}

impl Layout {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.tabs.is_empty() && self.tabs.len() <= 512,
            "Invalid workspace size"
        );
        anyhow::ensure!(
            self.active.is_none_or(|i| i < self.tabs.len()),
            "Invalid active tab"
        );
        anyhow::ensure!(
            self.tools_hidden.is_empty() || self.tools_hidden.len() == self.tabs.len(),
            "Invalid tool states"
        );
        anyhow::ensure!(
            self.split_ratios.is_empty()
                || (self.split_ratios.len() == self.splits.len()
                    && self.split_ratios.iter().all(|&r| r > 0. && r < 1.)),
            "Invalid split ratios"
        );
        let mut used = BTreeSet::new();
        for pair in &self.splits {
            for &i in pair {
                anyhow::ensure!(i < self.tabs.len() && used.insert(i), "Invalid split");
            }
        }
        for (_, dir) in &self.tabs {
            if let Some(path) = dir {
                anyhow::ensure!(
                    path.starts_with('/') && !path.contains('\0'),
                    "Invalid directory"
                );
            }
        }
        Ok(())
    }
}

impl Workspace {
    pub fn enable_session_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = location() else { return };
        self.session.previous = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Layout>(&data).ok())
            .filter(|layout| layout.validate().is_ok());
        self.session.path = Some(path);
        self._subscriptions
            .push(cx.on_release(|this, cx| this.finish_session(cx)));
        self._subscriptions.push(cx.on_app_quit(|this, cx| {
            this.finish_session(cx);
            async {}
        }));
        if self.restore_last_session && self.session.previous.is_some() {
            let owner = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = owner.update(cx, |this, cx| this.resume_session(window, cx));
            });
        }
    }

    fn finish_session(&mut self, cx: &App) {
        let Some(path) = self.session.path.take() else {
            return;
        };
        if let Err(e) = self.save_layout(&path, cx) {
            eprintln!("Failed to save last session: {e}");
        }
    }

    fn save_layout(&self, path: &std::path::Path, cx: &App) -> anyhow::Result<()> {
        let tabs = self
            .tabs
            .iter()
            .filter(|tab| tab.kind == TabKind::Terminal)
            .collect::<Vec<_>>();
        if tabs.is_empty() {
            if self.session.opened {
                remove_snapshot(path)?;
            }
            return Ok(());
        }
        let index = |id| tabs.iter().position(|t| t.id == id);
        let (splits, split_ratios) = self
            .terminal_splits
            .iter()
            .filter_map(|s| {
                let pair = [index(s.tabs[0])?, index(s.tabs[1])?];
                let sizes = s.divider.read(cx).sizes();
                let ratio = match &sizes[..] {
                    [a, b] if *a > px(0.) && *b > px(0.) => a.as_f32() / (a.as_f32() + b.as_f32()),
                    _ => s.initial_ratio,
                };
                Some((pair, ratio))
            })
            .unzip();
        let layout = Layout {
            splits,
            split_ratios,
            tools_hidden: tabs
                .iter()
                .map(|t| self.tool_states.get(&t.id).is_some_and(|s| s.tools_hidden))
                .collect(),
            tabs: tabs
                .iter()
                .map(|t| {
                    let dir = self
                        .files_tab_index(t.id)
                        .and_then(|i| match &self.tabs[i].state {
                            TabState::Sftp(view) => {
                                view.read(cx).current_directory().map(str::to_owned)
                            }
                            _ => None,
                        });
                    (t.host.id.clone(), dir)
                })
                .collect(),
            active: self
                .active_terminal_id()
                .or(self.home_return)
                .and_then(index),
        };
        layout.validate()?;
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &layout)?;
        tmp.persist(path)?;
        Ok(())
    }
    fn restore_layout(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let Some(layout) = self.session.previous.clone() else {
            return Ok(());
        };
        layout.validate()?;
        let hosts = self.store.hosts()?;
        let mut ids = Vec::new();
        for (id, dir) in layout.tabs {
            let Some(host) = hosts.iter().find(|h| h.id == id) else {
                ids.push(None);
                continue;
            };
            let tab = self.push_connecting_tab(host.clone(), TabKind::Terminal);
            let state = self.tool_states.entry(tab).or_default();
            state.tools_hidden = layout
                .tools_hidden
                .get(ids.len())
                .copied()
                .unwrap_or_default();
            state.reconnect_files_path = dir;
            ids.push(Some(tab));
        }
        let first = ids
            .iter()
            .flatten()
            .next()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("{}", t!("Saved hosts are unavailable.")))?;
        for (i, [a, b]) in layout.splits.into_iter().enumerate() {
            if let (Some(left), Some(right)) = (ids[a], ids[b]) {
                self.terminal_splits.push(TerminalSplit {
                    initial_ratio: layout.split_ratios.get(i).copied().unwrap_or(0.5),
                    tabs: [left, right],
                    divider: cx.new(|_| ResizableState::default()),
                    right_offset: Rc::new(Cell::new(None)),
                });
            }
        }
        let active = layout
            .active
            .and_then(|i| ids.get(i).copied().flatten())
            .unwrap_or(first);
        if let Some(i) = self.terminal_index_by_id(active) {
            self.activate_tab(i, cx);
        }
        for id in ids.into_iter().flatten() {
            self.start_connect(id, cx);
        }
        cx.notify();
        Ok(())
    }

    fn resume_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.restore_layout(cx) {
            Ok(()) => self.session.previous = None,
            Err(e) => window.push_notification(e.to_string(), cx),
        }
    }

    pub(super) fn previous_session_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let layout = self.session.previous.as_ref()?;
        let panel = self.host_panel.read(cx);
        let hosts = layout
            .tabs
            .iter()
            .filter_map(|(id, _)| panel.saved_host(id))
            .collect::<Vec<_>>();
        if hosts.is_empty() {
            return None;
        }
        let mut preview = hosts
            .iter()
            .take(3)
            .map(|h| h.name.as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        if hosts.len() > 3 {
            preview.push_str(" …");
        }
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(visual::surface(cx))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("last-session-targets")
                                .small()
                                .ghost()
                                .icon(if self.session.expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .label(format!("{} ({})", t!("Last session"), hosts.len()))
                                .tooltip(t!("Session targets"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.session.expanded = !this.session.expanded;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(preview),
                        )
                        .child(
                            Button::new("restore-last-session")
                                .small()
                                .outline()
                                .label(t!("Restore"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.resume_session(window, cx)
                                })),
                        )
                        .child(
                            Button::new("clear-last-session")
                                .small()
                                .ghost()
                                .icon(IconName::Trash)
                                .tooltip(t!("Clear last session"))
                                .accessibility_label(t!("Clear last session"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(path) = &this.session.path {
                                        if let Err(e) = remove_snapshot(path) {
                                            window.push_notification(e.to_string(), cx);
                                            return;
                                        }
                                    }
                                    this.session.previous = None;
                                    cx.notify();
                                })),
                        ),
                )
                .when(self.session.expanded, |card| {
                    card.child(
                        v_flex()
                            .id("session-hosts")
                            .max_h(px(168.))
                            .overflow_y_scroll()
                            .gap_1()
                            .children(hosts.iter().enumerate().map(|(i, h)| {
                                div().flex_shrink_0().text_sm().child(format!(
                                    "{}. {} · {}@{}:{}",
                                    i + 1,
                                    h.name,
                                    h.username,
                                    h.address,
                                    h.port
                                ))
                            })),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;
    #[test]
    fn duplicate_sessions_are_distinct_and_invalid_splits_rejected() {
        let mut layout = Layout {
            tabs: vec![("h".into(), Some("/tmp/test".into())), ("h".into(), None)],
            splits: vec![[0, 1]],
            active: Some(1),
            tools_hidden: vec![true, false],
            split_ratios: vec![0.37],
        };
        layout.validate().unwrap();
        let saved: Layout = serde_json::from_slice(&serde_json::to_vec(&layout).unwrap()).unwrap();
        assert_eq!(saved.split_ratios, vec![0.37]);
        assert_eq!(saved.tools_hidden, vec![true, false]);
        layout.split_ratios = vec![1.];
        assert!(layout.validate().is_err());
        layout.split_ratios.clear();
        layout.splits.push([1, 0]);
        assert!(layout.validate().is_err());
        layout.splits = vec![[0, 2]];
        assert!(layout.validate().is_err());
    }

    #[gpui_kit::test]
    fn home_only_exit_preserves_snapshot_and_closed_tabs_clear_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext as _, component::Root, px, size};
        use wqshell_hosts::{Host, MemorySecretStore, Store};
        assert!(!crate::settings::Settings::default().restore_last_session);
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        std::fs::write(&path, b"prior").unwrap();
        let _handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let store = Store::open_in_memory().unwrap();
                let host = Host::new("demo", "localhost", "user");
                store.save_host(&host).unwrap();
                let mut w = super::Workspace::new(
                    store,
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                w.save_layout(&path, cx).unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), b"prior");
                assert!(w.previous_session_card(cx).is_none());
                w.push_connecting_tab(host.clone(), super::TabKind::Terminal);
                w.push_connecting_tab(host.clone(), super::TabKind::Terminal);
                assert_eq!(w.tabs[0].label(), "demo");
                assert_eq!(w.tabs[1].label(), "demo · 2");
                w.active_tab = Some(1);
                w.save_layout(&path, cx).unwrap();
                let saved: Layout = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(saved.active, Some(1));
                assert_eq!(saved.tabs, vec![(host.id, None); 2]);
                w.session.previous = Some(saved);
                assert!(w.previous_session_card(cx).is_some());
                w.tabs.clear();
                w.active_tab = None;
                w.session.path = Some(path.clone());
                w.finish_session(cx);
                assert!(!path.exists());
                w
            });
            Root::new(workspace, window, cx)
        });
    }
}
