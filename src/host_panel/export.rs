//! Third-party session files use a positive field list, never a serialized Host.
use super::*;
use gpui_kit::component::notification::Notification;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Format {
    FinalShell,
    Xshell,
}

#[derive(Clone)]
struct Session {
    name: String,
    address: String,
    port: u16,
    user: String,
    notes: String,
}

impl From<&Host> for Session {
    fn from(host: &Host) -> Self {
        Self {
            name: host.name.clone(),
            address: host.address.clone(),
            port: host.port,
            user: host.username.clone(),
            notes: host.notes.clone(),
        }
    }
}

impl HostPanel {
    pub(super) fn export_connections(
        &self,
        scope: BackupScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group;
        let hosts = match &scope {
            BackupScope::Group(id) => {
                group = self.hosts_in_group_tree(id);
                group.iter().collect::<Vec<_>>()
            }
            BackupScope::All => self.hosts.iter().collect(),
            BackupScope::Host(id) => self.hosts.iter().filter(|h| h.id == *id).collect(),
            BackupScope::Selected(ids) => {
                self.hosts.iter().filter(|h| ids.contains(&h.id)).collect()
            }
        };
        let jump = hosts.iter().any(|h| h.jump_host_id.is_some());
        let sessions = Rc::new(hosts.into_iter().map(Session::from).collect::<Vec<_>>());
        let owner = cx.entity();
        window.open_dialog(cx,move|dialog,_,_| {
            let dialog = crate::overlay::panel(dialog);
            let sessions=sessions.clone();
            let scope=scope.clone();
            let owner=owner.clone();
            dialog.title(t!("Export connections ({count})",count=sessions.len())).width(px(458.))
                .content(move|body,_,cx|{
                    let owner=owner.clone();
                    let scope=scope.clone();
                    body.child(v_flex().gap_2()
                        .when(!sessions.is_empty(),|list|list.children([
                            ("FinalShell",Format::FinalShell,"*_connect_config.json"),
                            ("Xshell",Format::Xshell,"*.xsh"),
                        ].into_iter().map(|(title,kind,hint)|{
                            let sessions=sessions.clone();
                            import_dialog::format_card("export",title,hint,cx).on_click(move|_,window,cx|{
                                window.close_dialog(cx);
                                choose_folder(kind,sessions.as_ref().clone(),window,cx);
                            })
                        })))
                        .child(import_dialog::format_card("export","WqShell",&format!("{} · TOML",t!("Connection backup")),cx)
                            .on_click(move|_,window,cx|{
                                window.close_dialog(cx);
                                owner.update(cx,|p,cx|p.export_native(scope.clone(),window,cx));
                            }))
                        .when(!sessions.is_empty(),|list|list.child(div().text_xs().text_color(cx.theme().muted_foreground)
                            .child(t!("Third-party files include connection details and notes only. No passwords, keys or groups."))
                            .when(jump,|line|line.child(div().child(t!("Configure jump hosts again after importing.")))))))
                })
        });
    }
}

fn choose_folder(kind: Format, sessions: Vec<Session>, window: &mut Window, cx: &mut App) {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(t!("Export").into()),
    });
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let path = match prompt.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let _ = cx.update(|window, cx| window.push_notification(e.to_string(), cx));
                    return;
                }
                _ => None,
            };
            let Some(path) = path else { return };
            let result = executor
                .spawn(async move { write_sessions(&path, kind, &sessions) })
                .await;
            let _ = cx.update(|window, cx| match result {
                Ok(folder) => window.push_notification(
                    Notification::success(t!("Connections exported. Click to open folder."))
                        .on_click(move |_, _, cx| cx.open_with_system(&folder)),
                    cx,
                ),
                Err(e) => window
                    .push_notification(t!("Could not export connections: {error}", error = e), cx),
            });
        })
        .detach();
}

fn safe_stem(name: &str) -> String {
    let mut stem = String::new();
    for ch in name.trim().chars() {
        if stem.len() + ch.len_utf8() > 188 {
            break;
        }
        stem.push(if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
            '_'
        } else {
            ch
        });
    }
    let stem = stem.trim_end_matches(['.', ' ']);
    let device = stem.split('.').next().unwrap().trim().to_ascii_uppercase();
    if stem.is_empty() {
        return "SSH".into();
    }
    if matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        device
            .strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
    }) {
        return format!("_{stem}");
    }
    stem.into()
}

fn write_sessions(parent: &Path, kind: Format, sessions: &[Session]) -> anyhow::Result<PathBuf> {
    let base = if kind == Format::Xshell {
        "Xshell"
    } else {
        "FinalShell"
    };
    let mut index = 1;
    let folder = loop {
        let path = parent.join(if index == 1 {
            base.to_owned()
        } else {
            format!("{base} ({index})")
        });
        match std::fs::create_dir(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => index += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let mut written = Vec::new();
    let result = (|| -> anyhow::Result<()> {
        let mut used = HashSet::new();
        for h in sessions {
            anyhow::ensure!(
                !h.address.trim().is_empty()
                    && h.port != 0
                    && !h
                        .address
                        .chars()
                        .chain(h.user.chars())
                        .any(char::is_control),
                "Invalid SSH address, port or username"
            );
            let (path, bytes) = match kind {
                Format::FinalShell => {
                    let id = uuid::Uuid::new_v4().simple().to_string();
                    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
                        "id":id, "conection_type":100, "name":h.name, "host":h.address,
                        "port":h.port,"user_name":h.user,"description":h.notes
                    }))?;
                    (folder.join(format!("{id}_connect_config.json")), bytes)
                }
                Format::Xshell => {
                    let stem = safe_stem(&h.name);
                    let mut n = 1;
                    let path = loop {
                        let name = if n == 1 {
                            format!("{stem}.xsh")
                        } else {
                            format!("{stem} ({n}).xsh")
                        };
                        let path = folder.join(&name);
                        if used.insert(name.to_lowercase()) && !path.try_exists()? {
                            break path;
                        }
                        n += 1;
                    };
                    let notes = h.notes.replace(char::is_control, " ");
                    let text = format!(
                        "\u{feff}[CONNECTION]\r\nProtocol=SSH\r\nHost={}\r\nPort={}\r\nDescription={notes}\r\n\r\n[CONNECTION:AUTHENTICATION]\r\nUserName={}\r\n",
                        h.address, h.port, h.user
                    );
                    (
                        path,
                        text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    )
                }
            };
            let mut file = std::fs::File::create_new(&path)?;
            written.push(path);
            file.write_all(&bytes)?;
            file.flush()?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        for path in written {
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir(&folder);
        return Err(e);
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::{Format, Host, Session, import_dialog, safe_stem, write_sessions};
    #[test]
    fn flat_exports_round_trip_without_authentication_or_group_fields() {
        let parent = tempfile::tempdir().unwrap();
        let mut host = Host::new("腾讯云", "example.test", "ops");
        host.port = 2202;
        host.auth = wqshell_hosts::AuthMethod::Key {
            path: "private-path".into(),
        };
        host.group_id = Some("private-group".into());
        host.notes = "备注\n[CONNECTION]\nHost=wrong".into();
        let h = Session::from(&host);
        for kind in [Format::Xshell, Format::FinalShell] {
            let folder = write_sessions(parent.path(), kind, &[h.clone(), h.clone()]).unwrap();
            let entries = import_dialog::read_session_export(&folder, kind == Format::Xshell);
            assert_eq!(entries.len(), 2);
            for entry in entries {
                assert!(entry.alias.starts_with("腾讯云"));
                assert_eq!(entry.user.as_deref(), Some("ops"));
                assert_eq!(entry.hostname.as_deref(), Some("example.test"));
                assert_eq!(entry.port, Some(2202));
                assert!(entry.identity_file.is_none());
            }
            for file in folder.read_dir().unwrap() {
                let bytes = std::fs::read(file.unwrap().path()).unwrap();
                let text = if kind == Format::Xshell {
                    assert_eq!(&bytes[..2], &[255, 254]);
                    String::from_utf16(
                        &bytes
                            .chunks_exact(2)
                            .map(|b| u16::from_le_bytes([b[0], b[1]]))
                            .collect::<Vec<_>>(),
                    )
                    .unwrap()
                } else {
                    String::from_utf8(bytes).unwrap()
                };
                for forbidden in [
                    "password",
                    "private-path",
                    "private-group",
                    "secret_key",
                    "identityfile",
                ] {
                    assert!(!text.to_lowercase().contains(forbidden));
                }
            }
            assert_ne!(
                folder,
                write_sessions(parent.path(), kind, std::slice::from_ref(&h)).unwrap()
            );
        }
    }

    #[test]
    fn invalid_fields_do_not_leave_partial_exports() {
        assert_eq!(safe_stem("CON"), "_CON");
        assert_eq!(safe_stem("../a:b."), ".._a_b");
        let parent = tempfile::tempdir().unwrap();
        let mut bad = Session::from(&Host::new("test", "example.test", "ops"));
        let good = bad.clone();
        bad.user.push_str("\r\nHost=invalid");
        assert!(write_sessions(parent.path(), Format::Xshell, &[good, bad]).is_err());
        assert_eq!(parent.path().read_dir().unwrap().count(), 0);
    }
}
