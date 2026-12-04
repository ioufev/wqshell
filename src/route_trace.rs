use std::{net::IpAddr, sync::Arc, time::Duration};

use gpui_kit::component::{ActiveTheme, Sizable, button::Button, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::{process::Command, runtime::Runtime, task::AbortHandle};

use crate::i18n::t;

const HOP_LIMIT: u8 = 30;

#[derive(Debug)]
struct Probe {
    address: Option<IpAddr>,
    milliseconds: f64,
    less_than: bool,
}

impl Probe {
    fn label(&self) -> String {
        let prefix = if self.less_than { "<" } else { "" };
        format!("{prefix}{} ms", self.milliseconds)
    }
}

#[derive(Debug)]
struct Hop {
    number: u8,
    probes: Vec<Option<Probe>>,
}

#[derive(Debug)]
struct Trace {
    target: IpAddr,
    hops: Vec<Hop>,
}

enum TraceError {
    Resolve,
    ToolMissing,
    TimedOut,
    Failed(String),
}

fn parse_hops(output: &str) -> Vec<Hop> {
    output
        .lines()
        .filter_map(|line| {
            let mut tokens = line.split_whitespace().peekable();
            let number: u8 = tokens.next()?.parse().ok()?;
            if !(1..=HOP_LIMIT).contains(&number) {
                return None;
            }
            let mut addresses = Vec::new();
            let mut probes = Vec::new();
            while let Some(token) = tokens.next() {
                if let Ok(address) = token.split('%').next()?.parse::<IpAddr>() {
                    addresses.push(address);
                } else if token == "*" {
                    probes.push(None);
                } else if tokens.peek().copied() == Some("ms")
                    && let Ok(milliseconds) = token.trim_start_matches('<').parse::<f64>()
                    && milliseconds.is_finite()
                    && milliseconds >= 0.
                {
                    tokens.next();
                    if tokens.peek().is_some_and(|next| next.starts_with('!')) {
                        tokens.next();
                        probes.push(None);
                        continue;
                    }
                    probes.push(Some(Probe {
                        address: addresses.last().copied(),
                        milliseconds,
                        less_than: token.starts_with('<'),
                    }));
                }
            }
            if addresses.len() == 1 {
                for probe in probes.iter_mut().flatten() {
                    probe.address.get_or_insert(addresses[0]);
                }
            }
            (!probes.is_empty()).then_some(Hop { number, probes })
        })
        .collect()
}

fn typical_rtt<'a>(samples: impl Iterator<Item = &'a Probe>) -> Option<String> {
    let mut samples = samples.collect::<Vec<_>>();
    samples.sort_by(|a, b| a.milliseconds.total_cmp(&b.milliseconds));
    let lower = samples.get(samples.len().checked_sub(1)? / 2)?;
    let upper = samples[samples.len() / 2];
    if samples.len() % 2 == 1 {
        return Some(lower.label());
    }
    let milliseconds = (lower.milliseconds + upper.milliseconds) / 2.;
    let prefix = if lower.less_than || upper.less_than {
        "<"
    } else {
        ""
    };
    Some(format!("{prefix}{milliseconds:.1} ms"))
}

impl Trace {
    fn destination(&self) -> Option<(&Hop, String)> {
        self.hops.iter().find_map(|hop| {
            let samples = hop
                .probes
                .iter()
                .flatten()
                .filter(|probe| probe.address == Some(self.target));
            typical_rtt(samples).map(|latency| (hop, latency))
        })
    }
}

fn trace_command(target: IpAddr) -> Command {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("tracert.exe");
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command.args(["/d", "/h", &HOP_LIMIT.to_string(), "/w", "750"]);
        command
    };
    #[cfg(not(target_os = "windows"))]
    let mut command = {
        #[cfg(target_os = "macos")]
        let tool = if target.is_ipv6() {
            "/usr/sbin/traceroute6"
        } else {
            "/usr/sbin/traceroute"
        };
        #[cfg(not(target_os = "macos"))]
        let tool = "traceroute";
        let mut command = Command::new(tool);
        #[cfg(not(target_os = "macos"))]
        if target.is_ipv6() {
            command.arg("-6");
        }
        command.env("LC_ALL", "C");
        command.args(["-n", "-m", &HOP_LIMIT.to_string(), "-q", "3", "-w", "1"]);
        command
    };
    command.arg(target.to_string()).kill_on_drop(true);
    command
}

async fn trace(address: String) -> Result<Trace, TraceError> {
    let host = address
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(&address);
    let target = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 0)))
        .await
        .map_err(|_| TraceError::Resolve)?
        .map_err(|_| TraceError::Resolve)?
        .next()
        .ok_or(TraceError::Resolve)?
        .ip();
    let output = tokio::time::timeout(Duration::from_secs(100), trace_command(target).output())
        .await
        .map_err(|_| TraceError::TimedOut)?
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => TraceError::ToolMissing,
            _ => TraceError::Failed(err.to_string()),
        })?;
    let hops = parse_hops(&String::from_utf8_lossy(&output.stdout));
    if hops.is_empty() && !output.status.success() {
        return Err(TraceError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(Trace { target, hops })
}

pub(crate) struct RouteTraceView {
    runtime: Arc<Runtime>,
    address: String,
    jump: Option<String>,
    result: Option<Result<Trace, TraceError>>,
    running: Option<AbortHandle>,
    request: u64,
}

impl Drop for RouteTraceView {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.abort();
        }
    }
}

impl RouteTraceView {
    pub(crate) fn new(address: String, jump: Option<String>, runtime: Arc<Runtime>) -> Self {
        Self {
            runtime,
            address,
            jump,
            result: None,
            running: None,
            request: 0,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        self.result = None;
        self.request += 1;
        let request = self.request;
        let address = self.address.clone();
        let task = self.runtime.spawn(trace(address));
        self.running = Some(task.abort_handle());
        cx.spawn(async move |view, cx| {
            let Ok(result) = task.await else { return };
            let _ = view.update(cx, |view, cx| {
                if view.request == request {
                    view.running = None;
                    view.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = self.running.take() {
            self.request += 1;
            running.abort();
            cx.notify();
        }
    }

    fn results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = match &self.result {
            Some(Ok(trace)) => {
                if let Some((hop, latency)) = trace.destination() {
                    t!(
                        "Reached {target} in {hops} hops · Target RTT {latency}",
                        target = trace.target,
                        hops = hop.number,
                        latency = latency
                    )
                } else if let Some(last) = trace.hops.last() {
                    t!(
                        "Target {target} not confirmed · Probed through hop {hop}",
                        target = trace.target,
                        hop = last.number
                    )
                } else {
                    t!("No route hops were returned.")
                }
            }
            Some(Err(TraceError::Resolve)) => t!("Could not resolve the trace target."),
            Some(Err(TraceError::ToolMissing)) => {
                t!("The local route tracing tool is unavailable.")
            }
            Some(Err(TraceError::TimedOut)) => t!("The route trace timed out."),
            Some(Err(TraceError::Failed(error))) => {
                t!("Route trace failed: {error}", error = error)
            }
            None if self.running.is_some() => t!("Tracing route…"),
            None if self.request > 0 => t!("Route trace stopped."),
            None => t!("Start a trace to see the hops and round-trip times."),
        };
        v_flex()
            .gap_2()
            .child(div().text_sm().child(summary))
            .when_some(
                self.result.as_ref().and_then(|result| result.as_ref().ok()),
                |panel, trace| {
                    panel.child(
                        v_flex()
                            .id("route-trace-hops")
                            .child(
                                h_flex()
                                    .py_1()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .border_b_1()
                                    .border_color(crate::visual::subtle_divider(cx))
                                    .child(div().w(px(28.)).flex_none().child(t!("Hop")))
                                    .child(div().flex_1().min_w_0().child("IP"))
                                    .child(div().w(px(76.)).flex_none().child(t!("Median RTT")))
                                    .child(div().w(px(184.)).flex_none().child(t!("Probe RTTs"))),
                            )
                            .children(trace.hops.iter().map(|hop| {
                                let median = typical_rtt(hop.probes.iter().flatten())
                                    .unwrap_or_else(|| "—".into());
                                let mut addresses = Vec::new();
                                let samples = hop
                                    .probes
                                    .iter()
                                    .map(|probe| match probe {
                                        Some(probe) => {
                                            if let Some(address) = probe.address
                                                && !addresses.contains(&address)
                                            {
                                                addresses.push(address);
                                            }
                                            probe.label()
                                        }
                                        None => "—".into(),
                                    })
                                    .collect::<Vec<_>>()
                                    .join("  ·  ");
                                let nodes = if addresses.is_empty() {
                                    t!("No response").into_owned()
                                } else {
                                    addresses
                                        .iter()
                                        .map(ToString::to_string)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                };
                                h_flex()
                                    .py_1()
                                    .gap_2()
                                    .text_sm()
                                    .border_b_1()
                                    .border_color(crate::visual::subtle_divider(cx))
                                    .child(
                                        div().w(px(28.)).flex_none().child(hop.number.to_string()),
                                    )
                                    .child(div().flex_1().min_w_0().child(nodes))
                                    .child(div().w(px(76.)).flex_none().child(median))
                                    .child(
                                        div()
                                            .w(px(184.))
                                            .flex_none()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(samples),
                                    )
                            })),
                    )
                },
            )
    }
}

impl Render for RouteTraceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.running.is_some();
        v_flex()
            .id("route-trace-panel")
            .test_support()
            .size_full()
            .min_h_0()
            .p_3()
            .gap_3()
            .overflow_y_scroll()
            .child(h_flex().gap_2().items_center()
                .child(div().flex_1().min_w_0().text_sm().child(t!("This computer → {address}", address = self.address)))
                .child(Button::new("route-trace-toggle").outline().small()
                    .label(if active { t!("Stop trace") } else if self.request > 0 { t!("Trace again") } else { t!("Start trace") })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active { this.cancel(cx); } else { this.start(cx); }
                    }))))
            .when_some(self.jump.as_ref(), |panel, jump| {
                panel.child(div().text_xs().text_color(cx.theme().muted_foreground)
                    .child(t!("SSH uses a jump chain. This trace stops at the first jump host: {name}.", name = jump)))
            })
            .child(self.results(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Trace, parse_hops};

    #[test]
    fn parses_unix_and_windows_probes_without_counting_timeouts_as_arrival() {
        let target = "203.0.113.10".parse().unwrap();
        for output in [
            "traceroute to example (203.0.113.10), 30 hops max\n 1 192.0.2.1 1.0 ms 3.0 ms 2.0 ms\n 2 * * *\n 3 203.0.113.10 22 ms 20 ms 21 ms",
            "Tracing route\r\n 1 <1 ms 3 ms 2 ms 192.0.2.1\r\n 2 * * * Request timed out.\r\n 3 22 ms 20 ms 21 ms 203.0.113.10\r\n",
        ] {
            let trace = Trace {
                target,
                hops: parse_hops(output),
            };
            assert_eq!(trace.hops.len(), 3);
            assert!(trace.hops[1].probes.iter().all(Option::is_none));
            let (hop, median) = trace.destination().unwrap();
            assert_eq!(hop.number, 3);
            assert_eq!(median, "21 ms");
        }
        let trace = Trace {
            target,
            hops: parse_hops("1 203.0.113.10 30 ms !H * *"),
        };
        assert!(trace.destination().is_none());
    }
}
