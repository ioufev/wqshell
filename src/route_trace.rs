use std::{
    collections::{BTreeSet, HashMap},
    net::IpAddr,
    sync::Arc,
    time::Duration,
};

use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Sizable, button::Button, h_flex, tooltip::Tooltip, v_flex,
};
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

#[derive(Clone, Debug, serde::Deserialize)]
struct IpLocation {
    success: bool,
    country: Option<String>,
    region: Option<String>,
    city: Option<String>,
    #[serde(default)]
    connection: IpConnection,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
struct IpConnection {
    asn: Option<u32>,
    isp: Option<String>,
    org: Option<String>,
}

impl IpLocation {
    fn label(&self) -> String {
        let mut fields = Vec::new();
        for field in [
            &self.country,
            &self.region,
            &self.city,
            &self.connection.isp,
            &self.connection.org,
        ] {
            if let Some(value) = field
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                && !fields.contains(&value)
            {
                fields.push(value);
            }
        }
        let mut label = fields.join(" · ");
        if let Some(asn) = self.connection.asn {
            if !label.is_empty() {
                label.push_str(" · ");
            }
            label.push_str(&format!("AS{asn}"));
        }
        label
    }
}

fn public_hop(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 198 && (18..=19).contains(&b))
                && !(a == 192 && b == 0 && c == 0)
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public_hop(v4.into());
            }
            let segments = ip.segments();
            (segments[0] & 0xe000) == 0x2000 && !(segments[0] == 0x2001 && segments[1] == 0xdb8)
        }
    }
}

async fn lookup_ip(address: IpAddr) -> Option<IpLocation> {
    #[cfg(windows)]
    let mut curl = Command::new("curl.exe");
    #[cfg(not(windows))]
    let mut curl = Command::new("curl");
    #[cfg(windows)]
    curl.creation_flags(0x08000000);
    let response = curl
        .args([
            "-q",
            "--silent",
            "--fail",
            "--max-time",
            "3",
            "--max-filesize",
            "65536",
        ])
        .arg(format!("https://ipwho.is/{address}"))
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !response.status.success() {
        return None;
    }
    let location: IpLocation = serde_json::from_slice(&response.stdout).ok()?;
    (location.success && !location.label().is_empty()).then_some(location)
}

async fn lookup_locations(addresses: Vec<IpAddr>) -> HashMap<IpAddr, Option<IpLocation>> {
    let mut results = HashMap::new();
    for group in addresses.chunks(4) {
        let mut requests = tokio::task::JoinSet::new();
        for &address in group {
            requests.spawn(async move { (address, lookup_ip(address).await) });
        }
        let next_batch = tokio::time::sleep(Duration::from_secs(1));
        while let Some(result) = requests.join_next().await {
            if let Ok((address, location)) = result {
                results.insert(address, location);
            }
        }
        next_batch.await;
    }
    results
}

impl Hop {
    fn addresses(&self) -> BTreeSet<IpAddr> {
        self.probes
            .iter()
            .flatten()
            .filter_map(|probe| probe.address)
            .collect()
    }
}

#[derive(Default)]
struct RouteTable {
    trace: Option<Arc<Trace>>,
    locations: HashMap<IpAddr, Option<IpLocation>>,
}

impl TableDelegate for RouteTable {
    fn columns_count(&self, _: &App) -> usize {
        5
    }

    fn rows_count(&self, _: &App) -> usize {
        self.trace.as_ref().map_or(0, |trace| trace.hops.len())
    }

    fn column(&self, col: usize, _: &App) -> Column {
        let (id, width) = [
            ("hop", 60.),
            ("ip", 168.),
            ("median", 108.),
            ("samples", 230.),
            ("location", 320.),
        ][col];
        Column::new(id, id).width(px(width)).movable(false)
    }

    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let label = match col {
            0 => t!("Hop"),
            1 => "IP".into(),
            2 => t!("Median RTT"),
            3 => t!("Probe RTTs"),
            _ => t!("Estimated IP location"),
        };
        div()
            .id(("route-column", col))
            .test_support()
            .aria_label(label.clone())
            .truncate()
            .child(label)
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let hop = &self
            .trace
            .as_ref()
            .expect("table rows require a trace")
            .hops[row];
        let value = match col {
            0 => hop.number.to_string(),
            1 => {
                let addresses = hop.addresses();
                if addresses.is_empty() {
                    t!("No response").into_owned()
                } else {
                    addresses
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            }
            2 => typical_rtt(hop.probes.iter().flatten()).unwrap_or_else(|| "—".into()),
            3 => hop
                .probes
                .iter()
                .map(|probe| probe.as_ref().map_or_else(|| "—".into(), Probe::label))
                .collect::<Vec<_>>()
                .join(" · "),
            _ => {
                let addresses = hop.addresses();
                let locations = addresses
                    .iter()
                    .map(|address| {
                        if !public_hop(*address) {
                            t!("Local or reserved address").into_owned()
                        } else {
                            match self.locations.get(address) {
                                Some(Some(location)) => location.label(),
                                Some(None) => t!("Location unavailable").into_owned(),
                                None => "—".into(),
                            }
                        }
                    })
                    .collect::<Vec<_>>();
                if locations.is_empty() {
                    "—".into()
                } else {
                    locations.join(" / ")
                }
            }
        };
        let full_value = value.clone();
        div()
            .id(("route-cell", row * 5 + col))
            .text_sm()
            .truncate()
            .when((col == 1 || col == 4) && full_value != "—", |cell| {
                cell.tooltip(move |_, cx| cx.new(|_| Tooltip::new(full_value.clone())).into())
            })
            .child(value)
    }
}

pub(crate) struct RouteTraceView {
    runtime: Arc<Runtime>,
    address: String,
    jump: Option<String>,
    result: Option<Result<Arc<Trace>, TraceError>>,
    table: Entity<TableState<RouteTable>>,
    locating: Option<AbortHandle>,
    running: Option<AbortHandle>,
    request: u64,
}

impl Drop for RouteTraceView {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.abort();
        }
        if let Some(locating) = &self.locating {
            locating.abort();
        }
    }
}

impl RouteTraceView {
    pub(crate) fn new(
        address: String,
        jump: Option<String>,
        runtime: Arc<Runtime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            runtime,
            address,
            jump,
            result: None,
            table: cx.new(|cx| {
                TableState::new(RouteTable::default(), window, cx)
                    .col_resizable(true)
                    .row_header(false)
            }),
            locating: None,
            running: None,
            request: 0,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        if let Some(locating) = self.locating.take() {
            locating.abort();
        }
        self.result = None;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().trace = None;
            cx.notify();
        });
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
                    let result = result.map(Arc::new);
                    view.table.update(cx, |table, cx| {
                        table.delegate_mut().trace = result.as_ref().ok().cloned();
                        cx.notify();
                    });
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

    fn trace_addresses(&self) -> BTreeSet<IpAddr> {
        self.result
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .into_iter()
            .flat_map(|trace| trace.hops.iter())
            .flat_map(Hop::addresses)
            .filter(|address| public_hop(*address))
            .collect()
    }

    fn locate(&mut self, cx: &mut Context<Self>) {
        if self.locating.is_some() {
            return;
        }
        let table = self.table.read(cx).delegate();
        let addresses = self
            .trace_addresses()
            .into_iter()
            .filter(|address| !matches!(table.locations.get(address), Some(Some(_))))
            .collect::<Vec<_>>();
        if addresses.is_empty() {
            return;
        }
        let request = self.request;
        let task = self.runtime.spawn(lookup_locations(addresses));
        self.locating = Some(task.abort_handle());
        cx.spawn(async move |view, cx| {
            let Ok(locations) = task.await else { return };
            let _ = view.update(cx, |view, cx| {
                if view.request == request {
                    view.locating = None;
                    view.table.update(cx, |table, cx| {
                        table.delegate_mut().locations.extend(locations);
                        cx.notify();
                    });
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn summary(&self) -> impl IntoElement {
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
        div().text_sm().child(summary)
    }
}

impl Render for RouteTraceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.running.is_some();
        let can_locate = self.trace_addresses().iter().any(|address| {
            !matches!(
                self.table.read(cx).delegate().locations.get(address),
                Some(Some(_))
            )
        });
        v_flex()
            .id("route-trace-panel")
            .test_support()
            .size_full()
            .min_h_0()
            .p_3().pl(px(crate::visual::TOOL_CONTENT_LEFT))
            .gap_3()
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
            .child(self.summary())
            .when(self.table.read(cx).delegate().rows_count(cx) > 0, |panel| {
                panel.child(
                    h_flex().gap_2().items_center()
                        .child(Button::new("route-locate-ips").outline().small()
                            .label(if self.locating.is_some() { t!("Looking up IP locations…") } else { t!("Look up IP locations") })
                            .disabled(!can_locate || self.locating.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.locate(cx))))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground)
                            .child(t!("Queries ipwho.is for public hops. Locations are approximate."))),
                )
                .child(div().id("route-trace-hops").test_support().flex_1().min_h_0()
                    .child(DataTable::new(&self.table).small().stripe(true)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{IpLocation, RouteTraceView, Trace, parse_hops, public_hop};
    use gpui_kit::{AppContext as _, point, px, size, test::TestWindowExt as _};
    use std::sync::Arc;

    #[gpui_kit::test]
    fn route_results_render_compact_columns(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let runtime = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let handle = cx.open_window(size(px(1000.), px(480.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut view = RouteTraceView::new("8.8.8.8".into(), None, runtime, window, cx);
                let trace = Arc::new(Trace {
                    target: "8.8.8.8".parse().unwrap(),
                    hops: parse_hops("1 192.168.1.1 1 ms * 2 ms\n2 8.8.8.8 9 ms 10 ms 11 ms"),
                });
                view.table.update(cx, |table, _| {
                    table.delegate_mut().trace = Some(trace.clone())
                });
                view.result = Some(Ok(trace));
                view
            });
            gpui_kit::component::Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("route-trace-hops").visible());
            let ip_column = window.find(("route-column", 1usize));
            assert_eq!(ip_column.label(), Some("IP"));
            assert!(ip_column.bounds().size.width <= px(168.));
            assert!(window.find(("route-column", 4usize)).visible());
            assert!(window.find("route-locate-ips").visible());
            let ip = window.find(("col-header", 1usize)).bounds();
            let boundary = point(ip.right() - px(1.), ip.center().y);
            window.drag(boundary, point(boundary.x - px(40.), boundary.y), cx);
            assert!(window.find(("col-header", 1usize)).bounds().size.width < ip.size.width);
        })
        .unwrap();
    }

    #[test]
    fn location_lookups_skip_private_and_shared_addresses() {
        for address in [
            "192.168.50.1",
            "100.128.128.1",
            "100.64.1.1",
            "198.51.100.5",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
        ] {
            // 100.128.0.0 is outside the shared CGNAT block.
            assert_eq!(
                public_hop(address.parse().unwrap()),
                address == "100.128.128.1"
            );
        }
        assert!(public_hop("8.8.8.8".parse().unwrap()));
        let location: IpLocation = serde_json::from_str(r#"{"success":true,"region":"New York","city":"New York","country":"United States","connection":{"asn":1234,"isp":"Example"}}"#).unwrap();
        assert_eq!(
            location.label(),
            "United States · New York · Example · AS1234"
        );
    }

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
