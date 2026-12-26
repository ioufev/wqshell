//! Published ports on the SSH host. Docker permissions are independent of network sudo.
use super::*;
use crate::docker::{self, Engine};
use std::{net::IpAddr, time::Instant};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Binding {
    pub engine: Engine,
    pub instance: String,
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub host: String,
    pub inner: u16,
    pub protocol: String,
    pub ip: Option<String>,
    pub elevated: bool,
}

#[derive(Default)]
pub(super) struct Cache {
    key: Option<(EntityId, u64, u64, bool)>,
    fetched: Option<Instant>,
    pending: bool,
    pub revision: u64,
    pub bindings: Vec<Rc<Binding>>,
}

fn command(elevated: bool) -> String {
    // Only return display fields. Environment variables and other inspect fields
    // (which may contain credentials) never cross the SSH connection.
    let mut template = docker::json_template(&[
        ("id", ".Id"),
        ("name", ".Name"),
        ("state", ".State.Status"),
        ("image", ".Config.Image"),
        ("ports", ".NetworkSettings.Ports"),
    ]);
    template.pop();
    template.push_str(r#","ips":"{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}"}"#);
    let template = shell_quote(&template);
    let mut script = String::from("exec 2>/dev/null\nseen=' '\n");
    for (key, engine) in docker::discovery_engines(elevated) {
        let docker = engine.command();
        let endpoint = engine.endpoint_command();
        script.push_str(&format!(r#"
endpoint=$({endpoint})
case "$endpoint" in
  unix:///*)
    instance=$({docker} info --format '{{{{.ID}}}}') || instance=''
    case "$instance" in
      ''|*[!a-zA-Z0-9:.-]* ) ;;
      *)
        case "$seen" in
          *" $instance "*) ;;
          *)
            seen="$seen$instance "
            printf 'ENGINE %s %s\n' '{key}' "$instance"
            {docker} ps -q --no-trunc | (
              set --
              while IFS= read -r id; do
                case "$id" in ''|*[!a-f0-9]*) continue ;; esac
                set -- "$@" "$id"
                if [ "$#" -ge 64 ]; then {docker} container inspect --format {template} "$@"; set --; fi
              done
              if [ "$#" -gt 0 ]; then {docker} container inspect --format {template} "$@"; fi
            )
            ;;
        esac
        ;;
    esac
    ;;
esac
"#));
    }
    script.push_str("exit 0");
    format!("sh -c {} | head -c 4194305", shell_quote(&script))
}
pub(super) fn parse(output: &str, elevated: bool) -> Vec<Rc<Binding>> {
    let mut result = Vec::new();
    let mut engine = None;
    for line in output.lines() {
        if let Some(head) = line.strip_prefix("ENGINE ") {
            engine = head.split_once(' ').and_then(|(label, id)| {
                docker::discovery_engines(elevated)
                    .iter()
                    .find(|(k, _)| *k == label)
                    .map(|(_, e)| (*e, id))
            });
            continue;
        }
        let Some((engine, instance)) = engine else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(id), Some(name), Some(ports)) =
            (v["id"].as_str(), v["name"].as_str(), v["ports"].as_object())
        else {
            continue;
        };
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = name.trim_start_matches('/');
        let state = v["state"].as_str().unwrap_or_default();
        if name.is_empty() || !matches!(state, "running" | "paused" | "restarting") {
            continue;
        }
        let ip = v["ips"].as_str().and_then(|ips| {
            let mut ips = ips
                .split_whitespace()
                .filter_map(|s| s.parse::<IpAddr>().ok());
            let first = ips.next()?;
            ips.next().is_none().then(|| first.to_string())
        });
        for (inner, bindings) in ports {
            let Some((port, protocol)) = inner.split_once('/') else {
                continue;
            };
            let Ok(inner) = port.parse::<u16>() else {
                continue;
            };
            if inner == 0 || !matches!(protocol, "tcp" | "udp") {
                continue;
            }
            for b in bindings.as_array().into_iter().flatten() {
                let Some(port) = b["HostPort"]
                    .as_str()
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|p| *p != 0)
                else {
                    continue;
                };
                let Some(addr) = b["HostIp"].as_str().and_then(|s| s.parse::<IpAddr>().ok()) else {
                    continue;
                };
                result.push(Rc::new(Binding {
                    engine,
                    instance: instance.into(),
                    id: id.into(),
                    name: name.into(),
                    image: v["image"].as_str().unwrap_or_default().into(),
                    state: state.into(),
                    host: std::net::SocketAddr::new(addr, port).to_string(),
                    inner,
                    protocol: protocol.into(),
                    ip: ip.clone(),
                    elevated,
                }));
            }
        }
    }
    result
}

impl Workspace {
    pub(super) fn refresh_published(&mut self, tab: usize, force: bool, cx: &mut Context<Self>) {
        let Some(state) = self.tool_states.get_mut(&tab) else {
            return;
        };
        let Some(access) = state.docker_access.clone() else {
            return;
        };
        let Some(term) = state.terminal.as_ref() else {
            return;
        };
        let elevated = access.read(cx).elevated();
        let key = (
            term.entity_id(),
            term.read(cx).session_generation(),
            access.read(cx).port_epoch,
            elevated,
        );
        let cache = &mut state.published;
        if cache.key == Some(key)
            && (cache.pending
                || !force
                    && cache
                        .fetched
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(30)))
        {
            return;
        }
        if cache.key != Some(key) {
            cache.bindings.clear();
            cache.revision += 1;
        }
        cache.key = Some(key);
        cache.pending = false;
        cache.fetched = None;
        let Some(receiver) = access.read(cx).exec(command(elevated), elevated, cx) else {
            return;
        };
        cache.pending = true;
        let timer = cx.background_executor().timer(Duration::from_secs(10));
        cx.spawn(async move |owner, cx| {
            let output = await_remote_output(receiver, timer)
                .await
                .unwrap_or_default();
            let _ = owner.update(cx, |ws, cx| {
                let Some(state) = ws.tool_states.get_mut(&tab) else {
                    return;
                };
                let cache = &mut state.published;
                if cache.key != Some(key) {
                    return;
                }
                cache.pending = false;
                if !state.terminal.as_ref().is_some_and(|t| {
                    t.entity_id() == key.0 && t.read(cx).session_generation() == key.1
                }) || access.read(cx).elevated() != elevated
                    || access.read(cx).port_epoch != key.2
                {
                    return;
                }
                cache.bindings = if output.len() <= 4194304 {
                    parse(&output, elevated)
                } else {
                    Vec::new()
                };
                cache.fetched = Some(Instant::now());
                cache.revision += 1;
                cx.notify();
            });
        })
        .detach();
    }
}

impl NetworkGroup {
    pub(super) fn targets(&self) -> Vec<crate::forward_target::Target> {
        self.listeners
            .iter()
            .filter_map(|addr| {
                let mut matches = self.bindings.iter().filter(|b| matches_addr(addr, &b.host));
                let first = matches.next();
                let name = first
                    .filter(|a| matches.all(|b| a.id == b.id && a.instance == b.instance))
                    .map_or(self.process.as_str(), |b| b.name.as_str());
                crate::forward_target::Target::new(name, socket_host(addr), socket_port(addr))
            })
            .collect()
    }
}
fn matches_addr(local: &str, host: &str) -> bool {
    socket_port(local) == socket_port(host)
        && (socket_host(local) == socket_host(host)
            || socket_host(local) == "*" && matches!(socket_host(host), "0.0.0.0" | "::"))
}
pub(super) fn attach(groups: &mut Vec<NetworkGroup>, bindings: &[Rc<Binding>]) {
    let mut by_port = HashMap::<(String, String), Vec<usize>>::new();
    for (i, g) in groups.iter().enumerate().filter(|(_, g)| g.listening) {
        by_port
            .entry((g.protocol.clone(), socket_port(&g.local).to_owned()))
            .or_default()
            .push(i);
    }
    for b in bindings {
        let key = (b.protocol.clone(), socket_port(&b.host).to_owned());
        let mut found = false;
        for &i in by_port.get(&key).into_iter().flatten() {
            let g = &mut groups[i];
            if g.bound.iter().any(|addr| matches_addr(addr, &b.host)) {
                g.bindings.push(b.clone());
                found = true;
            }
        }
        if !found {
            // NAT can publish a port without creating a userspace listening socket.
            let mut g = NetworkGroup {
                published_only: true,
                protocol: b.protocol.clone(),
                local: b.host.clone(),
                bindings: vec![b.clone()],
                ..Default::default()
            };
            if b.protocol == "tcp" {
                g.listeners.insert(b.host.clone());
            }
            groups.push(g);
        }
    }
}

pub(super) fn inspect(
    owner: &WeakEntity<Workspace>,
    tab: usize,
    b: &Binding,
    nested: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(ws) = owner.upgrade() else { return };
    let Some(state) = ws.read(cx).tool_states.get(&tab) else {
        return;
    };
    let Some(access) = state.docker_access.clone() else {
        return;
    };
    if !state
        .published
        .bindings
        .iter()
        .any(|item| item.as_ref() == b)
    {
        return;
    }
    let target = if b.elevated {
        None
    } else {
        ws.read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .zip(state.terminal.clone())
            .map(|(t, terminal)| crate::docker_session::Target {
                host: t.host.clone(),
                terminal,
                engine: b.engine,
                instance: b.instance.clone(),
                container: crate::docker::Container {
                    id: b.id.clone(),
                    names: b.name.clone(),
                    image: b.image.clone(),
                    state: b.state.clone(),
                    status: String::new(),
                },
            })
    };
    let files = Workspace::container_files_action(owner.clone(), tab);

    let open = Rc::new(
        move |engine, instance, container, destination, w: &mut Window, cx: &mut App| {
            if nested {
                w.close_dialog(cx);
            }
            files(engine, instance, container, destination, w, cx);
        },
    );
    let forward = ws.update(cx, |_, cx| Workspace::forwarding_shortcut(tab, cx));
    crate::docker_overview::open_mapped_container(access, b, target, open, forward, window, cx);
}
pub(super) fn card(
    owner: WeakEntity<Workspace>,
    tab: usize,
    bindings: &[Rc<Binding>],
    cx: &App,
) -> Div {
    let mut cards = BTreeMap::new();
    for b in bindings {
        cards
            .entry((&b.instance, &b.id))
            .or_insert_with(Vec::new)
            .push(b);
    }
    v_flex()
        .gap_1()
        .children(cards.into_values().enumerate().map(|(idx, ports)| {
            let b = ports[0].clone();
            let owner = owner.clone();
            let title = b.name.clone();
            let mappings = ports
                .iter()
                .map(|p| format!("{} → {}/{}", p.host, p.inner, p.protocol))
                .collect::<Vec<_>>()
                .join("    ");
            let image = b.image.clone();
            let status = crate::docker_overview::state_label(&b.state);
            let ip = b.ip.clone();
            let color = if b.state == "running" {
                cx.theme().success
            } else {
                cx.theme().warning
            };
            let open =
                move |window: &mut Window, cx: &mut App| inspect(&owner, tab, &b, true, window, cx);
            let link = open.clone();
            v_flex()
                .px_3()
                .py_2()
                .rounded_lg()
                .gap_1()
                .bg(cx.theme().primary.opacity(0.08))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(IconName::Box)
                                .small()
                                .text_color(cx.theme().primary),
                        )
                        .child(div().text_xs().child(t!("Docker container")))
                        .child(
                            div()
                                .id(("container-name", idx))
                                .test_support()
                                .cursor_pointer()
                                .text_color(cx.theme().primary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(title)
                                .on_click(move |_, w, cx| link(w, cx)),
                        )
                        .child(div().text_xs().text_color(color).child(status))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(image),
                        )
                        .child(
                            Button::new(("container-inspect", idx))
                                .small()
                                .ghost()
                                .label(t!("Container details"))
                                .icon(IconName::ChevronRight)
                                .on_click(move |_, w, cx| open(w, cx)),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font(font(cx.theme().mono_font_family.clone()))
                                .child(mappings),
                        )
                        .when_some(ip, |d, ip| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("IP  {ip}")),
                            )
                        }),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::super::{group_network_sockets, parse_ss_sockets};
    use super::{attach, command, parse};
    use std::process::Command;

    fn fixture(name: &str, address: &str, protocol: &str) -> String {
        serde_json::json!({
            "id": "a".repeat(64), "name": format!("/{name}"), "state":"running",
            "image":"app:1","ips":"172.18.0.4 172.19.0.3 ",
            "ports":{ format!("80/{protocol}"): [{"HostIp":address,"HostPort":"8080"}], "9999/tcp":null }
        }).to_string()
    }

    #[test]
    fn matching_respects_protocol_address_and_socket_role() {
        let out = format!(
            "ENGINE rootless one\n{}\n{}\n{}\n",
            fixture("one", "127.0.0.1", "tcp"),
            fixture("two", "10.0.0.2", "tcp"),
            fixture("dns", "127.0.0.1", "udp")
        );
        let bindings = parse(&out, false);
        assert_eq!(bindings.len(), 3);
        assert!(bindings.iter().all(|b| b.ip.is_none()));
        assert!(parse(&out, true).is_empty());
        let sockets = parse_ss_sockets(
            "tcp LISTEN 0 200 127.0.0.1:8080 0.0.0.0:* users:((\"rootlesskit\",pid=80,fd=4))\ntcp ESTAB 0 0 10.0.0.2:8080 192.0.2.1:3000\n",
        );
        let mut groups = group_network_sockets(&sockets);
        attach(&mut groups, &bindings);
        assert_eq!(groups.len(), 4);
        let targets = groups[0].targets();
        assert_eq!(targets[0].name, "one");
        assert_eq!(targets[0].service(), "one");
        assert_eq!(targets[0].port, 8080);
        assert_eq!(groups[0].bindings[0].inner, 80);
        assert!(groups[1].bindings.is_empty());
        assert!(groups[2].published_only);
        assert_eq!(groups[2].targets()[0].name, "two");
        assert!(groups[3].targets().is_empty());
    }

    #[test]
    #[ignore = "requires a local Docker engine with alpine:3.22"]
    fn docker_published_port_roundtrip() {
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
            }
        }
        let output = Command::new("docker")
            .args([
                "run",
                "--pull=never",
                "--rm",
                "-d",
                "-p",
                "127.0.0.1::8080",
                "alpine:3.22",
                "sleep",
                "60",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let cleanup = Cleanup(String::from_utf8(output.stdout).unwrap().trim().to_owned());
        let output = Command::new("sh")
            .args(["-c", &command(false)])
            .output()
            .unwrap();
        let bindings = parse(&String::from_utf8(output.stdout).unwrap(), false);
        let mut matching = bindings
            .into_iter()
            .filter(|b| b.id == cleanup.0)
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1);
        let b = matching.pop().unwrap();
        assert!(b.ip.is_some());
        assert_eq!(b.inner, 8080);
        let expected = Command::new("docker")
            .args(["port", &cleanup.0, "8080/tcp"])
            .output()
            .unwrap();
        assert_eq!(b.host, String::from_utf8(expected.stdout).unwrap().trim());
        let mut groups = Vec::new();
        attach(&mut groups, &[b.clone()]);
        let target = groups[0].targets().remove(0);
        assert_eq!(target.name, b.name);
        assert_eq!(format!("{}:{}", target.host, target.port), b.host);
    }
}
