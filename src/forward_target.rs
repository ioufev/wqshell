//! Shortcuts create editable drafts, never active routes on menu selection.
use crate::i18n::t;
use gpui_kit::{
    App, Window,
    component::menu::{PopupMenu, PopupMenuItem},
};
use std::{net::IpAddr, rc::Rc};

pub(crate) type Open = Rc<dyn Fn(Target, bool, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub name: String,
    pub host: String,
    pub port: u16,
}

impl Target {
    pub fn new(name: &str, host: &str, port: &str) -> Option<Self> {
        let port = port.parse::<u16>().ok().filter(|p| *p > 0)?;
        let host = match host {
            "*" | "0.0.0.0" => "127.0.0.1".to_owned(),
            "::" => "::1".to_owned(),
            _ => {
                let (ip, zone) = host.split_once('%').unwrap_or((host, ""));
                let ip = ip.parse::<IpAddr>().ok()?;
                if zone.is_empty() || ip.is_ipv4() {
                    ip.to_string()
                } else if zone
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                {
                    host.into()
                } else {
                    return None;
                }
            }
        };
        Some(Self {
            name: name.trim().to_owned(),
            host,
            port,
        })
    }

    pub fn service(&self) -> String {
        let base = self
            .name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        if base.is_empty() {
            format!("service-{}", self.port)
        } else {
            base[..base.len().min(63)].trim_end_matches('-').to_owned()
        }
    }
}

pub(crate) fn published(name: &str, ports: &str) -> Vec<Target> {
    let mut targets = Vec::new();
    let mut wildcard = Vec::new();
    for binding in ports.split(',').map(str::trim) {
        let Some((listen, inner)) = binding.split_once("->") else {
            continue;
        };
        let Some(inner) = inner.strip_suffix("/tcp") else {
            continue;
        };
        if !inner.parse::<u16>().is_ok_and(|port| port > 0) {
            continue;
        }
        let Some((host, port)) = listen.rsplit_once(':') else {
            continue;
        };
        let host = host
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(host);
        if let Some(target) = Target::new(name, host, port) {
            if matches!(host, "::" | "0.0.0.0" | "*") {
                if let Some(i) = wildcard.iter().position(|p: &Target| p.port == target.port) {
                    if host != "::" {
                        wildcard[i] = target;
                    }
                } else {
                    wildcard.push(target);
                }
            } else if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    for target in targets {
        if !wildcard.contains(&target) {
            wildcard.push(target);
        }
    }
    wildcard
}

pub(crate) fn menu(mut menu: PopupMenu, targets: &[Target], open: &Open) -> PopupMenu {
    if targets.is_empty() {
        return menu;
    }
    if targets.len() > 4 {
        menu = menu.scrollable(true)
    }
    for target in targets {
        let host = if target.host.contains(':') {
            format!("[{}]", target.host)
        } else {
            target.host.clone()
        };
        for (http, title) in [
            (false, t!("Create TCP forwarding")),
            (true, t!("Create HTTP mapping")),
        ] {
            let target = target.clone();
            let open = open.clone();
            let label = format!("{title} · {host}:{}", target.port);
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let open = open.clone();
                let target = target.clone();
                window.defer(cx, move |window, cx| open(target, http, window, cx));
            }));
        }
    }
    menu.separator()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_host_ports_only() {
        let list = published(
            "Test_API",
            "0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 53/tcp, 0.0.0.0:53->53/udp, [::1]:9900->9000/tcp, 10.2.0.1:5000->3000/tcp",
        );
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].host, "127.0.0.1");
        assert_eq!(list[0].service(), "test-api");
        assert_eq!(list[1].host, "::1");
        assert_eq!(list[2].host, "10.2.0.1");
        assert!(Target::new("", "*", "0").is_none());
        assert_eq!(
            Target::new("", "127.0.0.53%lo", "53").unwrap().host,
            "127.0.0.53"
        );
    }
}

#[gpui_kit::test]
fn forwarding_shortcuts_save_only_on_confirmation(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{AppContext as _, component::Root, px, size, test::TestWindowExt as _};
    use std::{cell::Cell, sync::Arc};
    use wqshell_hosts::{ForwardDirection, Host, MemorySecretStore, Store};
    cx.update(gpui_kit::init);
    let store = Store::open_in_memory().unwrap();
    let mut host = Host::new("demo", "10.0.0.1", "test");
    host.http_alias = Some("dev".into());
    store.save_host(&host).unwrap();
    let window = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            crate::workspace::Workspace::new(
                store.clone(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            )
        });
        Root::new(workspace, window, cx)
    });
    let count = Rc::new(Cell::new(0));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for (http, action, expected) in [
            (true, "cancel-forward-rule", 0),
            (true, "add-rule", 1),
            (false, "add-rule", 2),
            (false, "add-rule", 2),
        ] {
            let added = count.clone();
            crate::forward_dialog::open_target(
                &host,
                store.clone(),
                Target::new("Test_API", "0.0.0.0", "8080").unwrap(),
                http,
                window,
                cx,
                Rc::new(move |id, _, _| {
                    assert!(!id.is_empty());
                    added.set(added.get() + 1);
                }),
            );
            window.render_frame(cx);
            window.click(action, cx);
            window.render_frame(cx);
            assert_eq!(count.get(), expected);
            assert_eq!(store.forward_rules(&host.id).unwrap().len(), expected);
        }
    })
    .unwrap();
    for rule in store.forward_rules(&host.id).unwrap() {
        assert_eq!(rule.target_host, "127.0.0.1");
        assert_eq!(rule.target_port, 8080);
        match rule.direction {
            ForwardDirection::Http => assert_eq!(rule.listen_host, "test-api.dev.localhost"),
            ForwardDirection::Local => assert_eq!(rule.listen_port, 8080),
            _ => panic!("unexpected direction"),
        }
    }
}
