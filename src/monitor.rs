use std::time::Duration;

use anyhow::{Context as _, bail};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::Progress,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Task, Window, div, px,
};
use rssh_hosts::Host;

use crate::i18n::t;
use crate::terminal::Terminal;

const MONITOR_COMMAND: &str = r#"
printf 'hostname=%s\n' "$(hostname 2>/dev/null || uname -n)"
printf 'os=%s %s\n' "$(uname -s)" "$(uname -r)"
if [ -r /proc/uptime ]; then
  awk '{printf "uptime=%.0f\n", $1}' /proc/uptime
elif command -v sysctl >/dev/null 2>&1; then
  boot=$(sysctl -n kern.boottime 2>/dev/null | awk '{gsub(/,/, "", $4); print $4}')
  now=$(date +%s)
  if [ -n "$boot" ]; then printf 'uptime=%s\n' "$((now - boot))"; fi
fi
if [ -r /proc/loadavg ]; then
  awk '{printf "load=%s %s %s\n", $1, $2, $3}' /proc/loadavg
elif command -v sysctl >/dev/null 2>&1; then
  sysctl -n vm.loadavg 2>/dev/null | awk '{gsub(/[{}]/, ""); printf "load=%s %s %s\n", $1, $2, $3}'
fi
if [ -r /proc/stat ]; then
  first=$(awk '/^cpu / {print $5, $2+$3+$4+$5+$6+$7+$8}' /proc/stat)
  sleep 0.25
  second=$(awk '/^cpu / {print $5, $2+$3+$4+$5+$6+$7+$8}' /proc/stat)
  awk -v first="$first" -v second="$second" 'BEGIN {
    split(first, a, " "); split(second, b, " ");
    total=b[2]-a[2]; idle=b[1]-a[1];
    if (total > 0) printf "cpu=%.1f\n", 100 * (total-idle) / total;
  }'
elif command -v top >/dev/null 2>&1; then
  top -l 2 -n 0 -s 1 2>/dev/null | awk '/^CPU usage:/ { if (++sample == 2) { gsub(/%/, "", $7); printf "cpu=%.1f\n", 100-$7 } }'
fi
if [ -r /proc/meminfo ]; then
  awk '/MemTotal:/ {total=$2} /MemAvailable:/ {available=$2} /MemFree:/ {free=$2} /Buffers:/ {buffers=$2} /Cached:/ {cached=$2} END {
    if (available == 0) available=free+buffers+cached;
    if (total > 0) printf "memory=%.0f %.0f\n", (total-available)*1024, total*1024;
  }' /proc/meminfo
  awk '/SwapTotal:/ {total=$2} /SwapFree:/ {free=$2} END {
    if (total > 0) printf "swap=%.0f %.0f\n", (total-free)*1024, total*1024;
  }' /proc/meminfo
elif command -v vm_stat >/dev/null 2>&1; then
  vm_stat | awk '
    /page size of/ {page=$8}
    /Pages free:/ {free=$3}
    /Pages active:/ {active=$3}
    /Pages inactive:/ {inactive=$3}
    /Pages speculative:/ {speculative=$3}
    /Pages wired down:/ {wired=$3}
    /Pages occupied by compressor:/ {compressed=$3}
    END {
      if (page > 0) {
        used=(active+wired+compressed)*page;
        total=(free+active+inactive+speculative+wired+compressed)*page;
        printf "memory=%.0f %.0f\n", used, total;
      }
    }'
fi
if [ -r /proc/net/dev ]; then
  awk 'NR>2 {rx+=$2; tx+=$10} END {printf "network=%.0f %.0f\n", rx, tx}' /proc/net/dev
fi
"#;

async fn await_monitor_output(
    receiver: tokio::sync::oneshot::Receiver<anyhow::Result<String>>,
    timer: Task<()>,
) -> anyhow::Result<SystemMetrics> {
    let output = tokio::select! {
        result = receiver => match result {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => return Err(err),
            Err(_) => bail!("the monitoring channel was closed"),
        },
        _ = timer => bail!("system monitoring timed out"),
    };
    parse_metrics(&output)
}

#[derive(Clone, Debug, PartialEq)]
struct SystemMetrics {
    hostname: String,
    os: String,
    uptime: u64,
    load: [f32; 3],
    cpu: Option<f32>,
    memory: Option<(u64, u64)>,
    swap: Option<(u64, u64)>,
    network: Option<(u64, u64)>,
}

pub struct MonitorPanel {
    host: Option<Host>,
    terminal: Option<Entity<Terminal>>,
    metrics: Option<SystemMetrics>,
    loading: bool,
    error: Option<String>,
    request: u64,
}

impl MonitorPanel {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            host: None,
            terminal: None,
            metrics: None,
            loading: false,
            error: None,
            request: 0,
        }
    }

    pub fn set_host(
        &mut self,
        host: Option<Host>,
        terminal: Option<Entity<Terminal>>,
        cx: &mut Context<Self>,
    ) {
        let host_changed =
            self.host.as_ref().map(|host| &host.id) != host.as_ref().map(|host| &host.id);
        let terminal_changed = self.terminal.as_ref().map(Entity::entity_id)
            != terminal.as_ref().map(Entity::entity_id);
        if !host_changed && !terminal_changed {
            return;
        }
        self.request += 1;
        self.host = host;
        self.terminal = terminal.clone();
        self.metrics = None;
        self.error = None;
        self.loading = terminal.is_some();
        if let Some(terminal) = terminal {
            self.refresh(&terminal, cx);
        } else {
            cx.notify();
        }
    }

    fn refresh(&mut self, terminal: &Entity<Terminal>, cx: &mut Context<Self>) {
        self.request += 1;
        let request = self.request;
        self.loading = true;
        self.error = None;
        cx.notify();
        if !terminal.read(cx).is_connected() {
            self.loading = false;
            self.error =
                Some(t!("System monitoring is unavailable for this session.").into_owned());
            cx.notify();
            return;
        }
        let Some(receiver) =
            terminal.update(cx, |terminal, _| terminal.exec(MONITOR_COMMAND.to_string()))
        else {
            self.loading = false;
            self.error =
                Some(t!("System monitoring is unavailable for this session.").into_owned());
            cx.notify();
            return;
        };
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |this, cx| {
            let result = await_monitor_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(metrics) => {
                        this.metrics = Some(metrics);
                        this.error = None;
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
                let terminal = this.terminal.clone();
                if let Some(terminal) = terminal {
                    let timer = cx.background_executor().timer(Duration::from_secs(5));
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |this, cx| {
                            if this.terminal.as_ref() == Some(&terminal) {
                                this.refresh(&terminal, cx);
                            }
                        });
                    })
                    .detach();
                }
            });
        })
        .detach();
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let terminal = self.terminal.clone();
        let host = self.host.clone();
        v_flex()
            .id("system-monitor")
            .test_support()
            .h(px(252.))
            .flex_none()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Activity)
                            .small()
                            .text_color(cx.theme().primary),
                    )
                    .child(div().text_sm().child(t!("System monitoring")))
                    .child(div().flex_1())
                    .child(
                        Button::new("refresh-monitor")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip(t!("Refresh"))
                            .disabled(terminal.is_none() || self.loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(terminal) = this.terminal.clone() {
                                    this.refresh(&terminal, cx);
                                }
                            })),
                    ),
            )
            .when_some(host, |this, host| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .flex_1()
                                .overflow_hidden()
                                .child(format!("{} · {}", host.username, host.address)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if self.loading {
                                    cx.theme().warning
                                } else {
                                    cx.theme().success
                                })
                                .child(if self.loading {
                                    t!("Updating…")
                                } else {
                                    t!("Live")
                                }),
                        ),
                )
            })
            .map(|this| match (&self.metrics, &self.error) {
                (Some(metrics), _) => this.children(self.render_metrics(metrics, cx)),
                (None, Some(error)) => this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error.clone()),
                ),
                (None, None) => this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Connect a terminal to view system metrics.")),
                ),
            })
            .into_any_element()
    }

    fn render_metrics(&self, metrics: &SystemMetrics, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut children = vec![
            h_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .flex_1()
                        .overflow_hidden()
                        .child(metrics.hostname.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(metrics.os.clone()),
                )
                .into_any_element(),
            h_flex()
                .gap_3()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Uptime: {value}", value = format_uptime(metrics.uptime)))
                .child(t!(
                    "Load: {one}, {two}, {three}",
                    one = format!("{:.2}", metrics.load[0]),
                    two = format!("{:.2}", metrics.load[1]),
                    three = format!("{:.2}", metrics.load[2])
                ))
                .into_any_element(),
        ];
        if let Some(cpu) = metrics.cpu {
            children.push(render_usage("cpu", t!("CPU"), cpu, cx));
        }
        if let Some((used, total)) = metrics.memory {
            children.push(render_usage(
                "memory",
                t!("Memory"),
                percentage(used, total),
                cx,
            ));
        }
        if let Some((used, total)) = metrics.swap {
            children.push(render_usage(
                "swap",
                t!("Swap"),
                percentage(used, total),
                cx,
            ));
        }
        if let Some((received, sent)) = metrics.network {
            children.push(
                h_flex()
                    .gap_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("↓ {value}", value = format_bytes(received)))
                    .child(t!("↑ {value}", value = format_bytes(sent)))
                    .into_any_element(),
            );
        }
        children
    }
}

impl Render for MonitorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_panel(cx)
    }
}

fn render_usage(
    id: &'static str,
    label: std::borrow::Cow<'static, str>,
    value: f32,
    cx: &mut Context<MonitorPanel>,
) -> AnyElement {
    let value = value.clamp(0., 100.);
    let color = if value >= 90. {
        cx.theme().danger
    } else if value >= 70. {
        cx.theme().warning
    } else {
        cx.theme().success
    };
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .text_xs()
                .child(label)
                .child(div().flex_1())
                .child(format!("{value:.0}%")),
        )
        .child(
            Progress::new(ElementId::Name(id.into()))
                .small()
                .value(value)
                .color(color),
        )
        .into_any_element()
}

fn parse_metrics(output: &str) -> anyhow::Result<SystemMetrics> {
    let mut hostname = None;
    let mut os = None;
    let mut uptime = None;
    let mut load = None;
    let mut cpu = None;
    let mut memory = None;
    let mut swap = None;
    let mut network = None;
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "hostname" => hostname = Some(value.to_string()),
            "os" => os = Some(value.to_string()),
            "uptime" => uptime = Some(value.parse::<u64>().context("invalid uptime")?),
            "load" => {
                let values = value
                    .split_whitespace()
                    .map(|value| value.parse::<f32>())
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if values.len() == 3 {
                    load = Some([values[0], values[1], values[2]]);
                }
            }
            "cpu" => cpu = Some(value.parse::<f32>().context("invalid CPU usage")?),
            "memory" => memory = Some(parse_pair(value)?),
            "swap" => swap = Some(parse_pair(value)?),
            "network" => network = Some(parse_pair(value)?),
            _ => {}
        }
    }
    Ok(SystemMetrics {
        hostname: hostname.context("missing hostname")?,
        os: os.context("missing operating system")?,
        uptime: uptime.context("missing uptime")?,
        load: load.context("missing load average")?,
        cpu,
        memory,
        swap,
        network,
    })
}

fn parse_pair(value: &str) -> anyhow::Result<(u64, u64)> {
    let mut values = value.split_whitespace();
    let first = values
        .next()
        .context("missing metric value")?
        .parse::<u64>()?;
    let second = values
        .next()
        .context("missing metric total")?
        .parse::<u64>()?;
    if values.next().is_some() {
        bail!("too many metric values");
    }
    Ok((first, second))
}

fn percentage(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.
    } else {
        used as f32 / total as f32 * 100.
    }
}

fn format_uptime(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_metrics() {
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nuptime=90061\nload=0.10 0.20 0.30\ncpu=12.5\nmemory=4096 16384\nswap=0 8192\nnetwork=1048576 2097152\n",
        )
        .unwrap();
        assert_eq!(metrics.hostname, "web-1");
        assert_eq!(metrics.uptime, 90_061);
        assert_eq!(metrics.load, [0.1, 0.2, 0.3]);
        assert_eq!(metrics.cpu, Some(12.5));
        assert_eq!(metrics.memory, Some((4096, 16_384)));
        assert_eq!(percentage(4096, 16_384), 25.);
    }

    #[test]
    fn accepts_systems_without_optional_metrics() {
        let metrics =
            parse_metrics("hostname=bsd\nos=Darwin 24.0\nuptime=60\nload=1 2 3\n").unwrap();
        assert_eq!(metrics.cpu, None);
        assert_eq!(metrics.memory, None);
        assert_eq!(format_uptime(60), "1m");
        assert_eq!(format_uptime(3600), "1h 0m");
    }

    #[gpui_kit::test]
    fn monitor_timeout_does_not_require_a_tokio_runtime(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let (_reply, receiver) = tokio::sync::oneshot::channel();
        let timer = cx.background_executor.timer(Duration::from_millis(1));
        let error = cx
            .foreground_executor()
            .block_on(await_monitor_output(receiver, timer))
            .unwrap_err();
        assert_eq!(error.to_string(), "system monitoring timed out");
    }

    #[test]
    fn rejects_incomplete_monitor_output() {
        assert!(parse_metrics("hostname=web-1\n").is_err());
        assert!(
            parse_metrics("hostname=web-1\nos=Linux\nuptime=1\nload=0 0 0\nmemory=1\n").is_err()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_monitor_command_produces_metrics() {
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(MONITOR_COMMAND)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let metrics = parse_metrics(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        assert!(metrics.cpu.is_some());
        assert!(metrics.memory.is_some());
        assert!(metrics.load.iter().all(|value| value.is_finite()));
    }
}
