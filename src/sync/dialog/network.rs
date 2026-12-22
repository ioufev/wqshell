use super::*;
use crate::sync::proxy::{self, Source};
use gpui_kit::component::{h_flex, v_flex};

pub(super) struct Editor {
    host: Entity<InputState>,
    port: Entity<InputState>,
    socks: bool,
}

impl Editor {
    pub(super) fn new(url: &str, window: &mut Window, cx: &mut Context<SyncForm>) -> Self {
        let parsed = url::Url::parse(url).ok();
        let host = parsed
            .as_ref()
            .and_then(|u| u.host_str())
            .unwrap_or("127.0.0.1")
            .to_owned();
        let port = parsed
            .as_ref()
            .and_then(|u| u.port_or_known_default())
            .map(|p| p.to_string())
            .unwrap_or_default();
        let host = cx.new(|cx| InputState::new(window, cx).default_value(host));
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(port)
                .placeholder("7890")
        });
        for input in [&host, &port] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save_network(cx);
                }
            })
            .detach();
        }
        Self {
            host,
            port,
            socks: url.starts_with("socks5:"),
        }
    }

    fn url(&self, cx: &App) -> String {
        let host = self.host.read(cx).value();
        let host = host.trim();
        if host.is_empty() || host.contains(['/', '@', '?', '#']) {
            return String::new();
        }
        let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let scheme = if self.socks { "socks5" } else { "http" };
        let port = self.port.read(cx).value();
        let port = port.trim().parse::<u16>().unwrap_or(0);
        format!("{scheme}://{host}:{port}")
    }
}

impl SyncForm {
    pub(super) fn detect_proxy(&mut self, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let system = executor.spawn(async { proxy::automatic() }).await;
            let _ = this.update(cx, |this, cx| {
                this.system_proxy = system;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn proxy_settings(&self, cx: &App) -> ProxySettings {
        let mut s = self.saved_proxy.clone();
        s.mode = self.proxy_mode;
        s.source = self.source;
        if s.mode == Mode::Manual {
            s.address = self.editors[0].url(cx);
        }
        if s.source == Source::Manual {
            s.terminal = self.editors[1].url(cx);
        }
        s
    }

    fn save_network(&mut self, cx: &mut Context<Self>) {
        let settings = self.proxy_settings(cx);
        self.proxy_status = match settings.save(&self.root) {
            Ok(()) => {
                self.saved_proxy = settings;
                None
            }
            Err(err) => Some((format!("{} {err}", t!("Not saved.")), true)),
        };
        cx.notify();
    }

    fn fields(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let editor = &self.editors[index];
        let protocol = h_flex()
            .gap_1()
            .children(
                ["HTTP", "SOCKS5"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| {
                        let b = Button::new(("proxy-type", index * 2 + i))
                            .small()
                            .label(label)
                            .disabled(self.testing_proxy);
                        let b = if editor.socks == (i == 1) {
                            b.secondary()
                        } else {
                            b.outline()
                        };
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.editors[index].socks = i == 1;
                            this.save_network(cx);
                        }))
                    }),
            );
        let input = |state| {
            crate::dialog_input::form_input(state, window, cx, |i| i.disabled(self.testing_proxy))
        };
        h_flex()
            .gap_2()
            .items_end()
            .child(v_flex().gap_1().child(t!("Protocol")).child(protocol))
            .child(
                v_flex()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(t!("Address"))
                    .child(input(&editor.host)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .w(px(78.))
                    .child(t!("Port"))
                    .child(input(&editor.port)),
            )
            .into_any_element()
    }

    pub(super) fn render_proxy(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.proxy_settings(cx);
        let muted = cx.theme().muted_foreground;
        let card = || {
            v_flex()
                .border_1()
                .border_color(cx.theme().border)
                .rounded_lg()
                .p_3()
                .gap_2()
        };
        let software = card();
        let terminal = card();
        let hint = |label: String| div().text_xs().text_color(muted).child(label);
        let button = |id: &'static str, label: String, active: bool| {
            let b = Button::new(id)
                .small()
                .label(label)
                .disabled(self.testing_proxy);
            if active { b.secondary() } else { b.outline() }
        };
        let app_modes = h_flex().gap_1().flex_wrap().children(
            [
                ("sync-proxy-auto", Mode::Auto, t!("Follow system")),
                ("sync-proxy-direct", Mode::Direct, t!("Direct connection")),
                ("sync-proxy-manual", Mode::Manual, t!("Manual proxy")),
            ]
            .map(|(id, mode, label)| {
                button(id, label.into_owned(), self.proxy_mode == mode).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.proxy_mode = mode;
                        this.save_network(cx);
                        this.detect_proxy(cx);
                    },
                ))
            }),
        );
        let sources = h_flex().gap_1().flex_wrap().children(
            [
                ("terminal-system", Source::System, t!("Follow system")),
                (
                    "terminal-software",
                    Source::Software,
                    t!("Use software proxy"),
                ),
                ("terminal-manual", Source::Manual, t!("Manual proxy")),
            ]
            .map(|(id, source, label)| {
                button(id, label.into_owned(), self.source == source).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.source = source;
                        this.save_network(cx);
                        this.detect_proxy(cx);
                    },
                ))
            }),
        );
        let app = match settings.mode {
            Mode::Auto => self.system_proxy.clone(),
            Mode::Manual => ureq::Proxy::new(&settings.address)
                .ok()
                .filter(|p| p.port() != 0),
            Mode::Direct => None,
        };
        let app_label = app
            .map(|p| {
                format!(
                    "{}  {}:{}",
                    format!("{:?}", p.protocol()).to_uppercase(),
                    p.host(),
                    p.port()
                )
            })
            .unwrap_or_else(|| {
                if settings.mode == Mode::Manual {
                    t!("Enter an address and port").into_owned()
                } else {
                    t!("Direct connection").into_owned()
                }
            });
        let terminal_label = settings
            .resolve_terminal(self.system_proxy.clone())
            .map(proxy::endpoint_label)
            .unwrap_or_else(|_| t!("No local proxy detected").into_owned());
        let test = |terminal: bool, id: &'static str, label: String| {
            h_flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(
                    Button::new(id)
                        .small()
                        .outline()
                        .disabled(self.testing_proxy)
                        .label(if self.testing_proxy {
                            t!("Testing connection…")
                        } else if terminal {
                            t!("Test local port")
                        } else {
                            t!("Test sync connection")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.test_proxy(terminal, window, cx)
                        })),
                )
        };
        let app_test = test(false, "test-sync-proxy", app_label);
        let terminal_test = test(true, "test-terminal-proxy", terminal_label);
        v_flex().id("network-scroll").min_h_0().overflow_y_scroll().gap_3().text_sm()
            .child(software.child(div().font_weight(FontWeight::SEMIBOLD).child(t!("Software proxy")))
                .child(hint(t!("For cloud sync and account authorization. Does not change SSH connections.").into_owned()))
                .child(app_modes).when(self.proxy_mode==Mode::Manual,|c|c.child(self.fields(0,window,cx))).child(app_test))
            .child(terminal.child(div().font_weight(FontWeight::SEMIBOLD).child(t!("Terminal proxy")))
                .child(hint(t!("Use Quick controls to let a remote server download through this computer’s proxy. Only the temporary shell uses it.").into_owned()))
                .child(sources).when(self.source==Source::Manual,|c|c.child(self.fields(1,window,cx))).child(terminal_test))
            .child(hint(t!("Valid changes are saved automatically on this device.").into_owned()))
            .when_some(self.proxy_status.as_ref(),|c,(msg,failed)|c.child(div().text_sm().text_color(if *failed{cx.theme().danger}else{muted}).child(msg.clone())))
            .into_any_element()
    }
}
