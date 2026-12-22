//! Explicit local snapshot. Never serialize Host, terminal contents or shell input.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Layout {
    tabs: Vec<(String, Option<String>)>,
    splits: Vec<[usize; 2]>,
    active: Option<usize>,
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
    fn save_layout(&self, cx: &App) -> anyhow::Result<()> {
        let tabs = self
            .tabs
            .iter()
            .filter(|tab| tab.kind == TabKind::Terminal)
            .collect::<Vec<_>>();
        let index = |id| tabs.iter().position(|t| t.id == id);
        let layout = Layout {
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
            splits: self
                .terminal_splits
                .iter()
                .filter_map(|s| Some([index(s.tabs[0])?, index(s.tabs[1])?]))
                .collect(),
            active: self
                .active_terminal_id()
                .or(self.home_return)
                .and_then(index),
        };
        layout.validate()?;
        let path = location().ok_or_else(|| anyhow::anyhow!("No data directory"))?;
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &layout)?;
        tmp.persist(path)?;
        Ok(())
    }
    fn restore_layout(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let path = location().ok_or_else(|| anyhow::anyhow!("No data directory"))?;
        let layout: Layout = serde_json::from_slice(&std::fs::read(path)?)?;
        layout.validate()?;
        let hosts = self.store.hosts()?;
        let mut ids = Vec::new();
        for (id, dir) in layout.tabs {
            let Some(host) = hosts.iter().find(|h| h.id == id) else {
                ids.push(None);
                continue;
            };
            let tab = self.push_connecting_tab(host.clone(), TabKind::Terminal);
            self.tool_states
                .entry(tab)
                .or_default()
                .reconnect_files_path = dir;
            ids.push(Some(tab));
        }
        let first = ids
            .iter()
            .flatten()
            .next()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("{}", t!("Saved hosts are unavailable.")))?;
        for [a, b] in layout.splits {
            if let (Some(left), Some(right)) = (ids[a], ids[b]) {
                self.terminal_splits.push(TerminalSplit {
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

    pub(super) fn layout_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let save = self.tabs.iter().any(|t| t.kind == TabKind::Terminal);
        Button::new("home-layout")
            .small()
            .ghost()
            .label(if save {
                t!("Save workspace")
            } else {
                t!("Restore workspace")
            })
            .disabled(!save && !location().is_some_and(|p| p.is_file()))
            .on_click(cx.listener(move |this, _, window, cx| {
                let result = if save {
                    this.save_layout(cx)
                } else {
                    this.restore_layout(cx)
                };
                match result {
                    Ok(()) if save => window.push_notification(t!("Workspace saved."), cx),
                    Err(e) => window.push_notification(e.to_string(), cx),
                    _ => {}
                }
            }))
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
        };
        layout.validate().unwrap();
        layout.splits.push([1, 0]);
        assert!(layout.validate().is_err());
        layout.splits = vec![[0, 2]];
        assert!(layout.validate().is_err());
    }
}
