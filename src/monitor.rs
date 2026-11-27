use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    notification::Notification,
    progress::Progress,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    font, px,
};
use rssh_hosts::Host;

use crate::i18n::t;
use crate::terminal::Terminal;
use crate::visual;

const MONITOR_COMMAND: &str = r#"
printf 'hostname=%s\n' "$(hostname 2>/dev/null || uname -n)"
printf 'os=%s %s\n' "$(uname -s)" "$(uname -r)"
printf 'arch=%s\n' "$(uname -m)"
ip=''
if command -v ip >/dev/null 2>&1; then
  ip=$(ip -4 -o addr show scope global 2>/dev/null | awk '{split($4, a, "/"); print a[1]; exit}')
elif command -v ipconfig >/dev/null 2>&1; then
  iface=$(route -n get default 2>/dev/null | awk '/interface:/ {print $2; exit}')
  if [ -n "$iface" ]; then ip=$(ipconfig getifaddr "$iface" 2>/dev/null); fi
  if [ -z "$ip" ]; then ip=$(ipconfig getifaddr en0 2>/dev/null); fi
fi
if [ -z "$ip" ]; then ip=$(hostname -I 2>/dev/null | awk '{print $1}'); fi
printf 'ip=%s\n' "$ip"
if [ -r /etc/os-release ]; then
  . /etc/os-release
  printf 'os_name=%s\n' "${PRETTY_NAME:-Linux}"
elif command -v sw_vers >/dev/null 2>&1; then
  printf 'os_name=%s %s\n' "$(sw_vers -productName)" "$(sw_vers -productVersion)"
fi
model=''
if [ -r /sys/devices/virtual/dmi/id/product_name ]; then
  model=$(cat /sys/devices/virtual/dmi/id/product_name 2>/dev/null)
elif command -v sysctl >/dev/null 2>&1; then
  model=$(sysctl -n hw.model 2>/dev/null)
fi
printf 'model=%s\n' "$model"
cpu_model=''
if command -v lscpu >/dev/null 2>&1; then
  cpu_model=$(lscpu 2>/dev/null | awk -F: '/Model name/ {sub(/^[ \t]+/, "", $2); print $2; exit}')
elif [ -r /proc/cpuinfo ]; then
  cpu_model=$(awk -F: '/model name/ {sub(/^[ \t]+/, "", $2); print $2; exit}' /proc/cpuinfo)
elif command -v sysctl >/dev/null 2>&1; then
  cpu_model=$(sysctl -n machdep.cpu.brand_string 2>/dev/null)
fi
printf 'cpu_model=%s\n' "$cpu_model"
printf 'cores=%s\n' "$(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null)"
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
elif command -v netstat >/dev/null 2>&1; then
  netstat -ibn 2>/dev/null | awk '$3 ~ /^<Link#/ && $1 != "lo0" {rx+=$7; tx+=$10} END {if (NR > 1) printf "network=%.0f %.0f\n", rx, tx}'
fi
for mount_path in / /boot /home; do
  if [ "$mount_path" != / ] && [ ! -d "$mount_path" ]; then continue; fi
  set -- $(df -Pk "$mount_path" 2>/dev/null | awk 'NR==2 {print $2, $4}')
  if [ "$#" -eq 2 ] && [ "$2" -gt 0 ]; then printf 'disk=%s %s %s\n' "$mount_path" "$(($2 * 1024))" "$(($1 * 1024))"; fi
done
if ps -axo rss=,pcpu=,comm= >/dev/null 2>&1; then
  ps -axo rss=,pcpu=,comm= 2>/dev/null | sort -nr | head -n 5 | while read -r rss cpu name; do
    printf 'process=%s\t%s\t%s\n' "$rss" "$cpu" "$name"
  done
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
struct DiskUsage {
    path: String,
    available: u64,
    total: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct MonitorProcess {
    memory: u64,
    cpu: f32,
    name: String,
}

#[derive(Clone, Debug, PartialEq)]
struct SystemMetrics {
    hostname: String,
    os: String,
    ip: Option<String>,
    os_name: Option<String>,
    model: Option<String>,
    cpu_model: Option<String>,
    cores: Option<u64>,
    arch: Option<String>,
    uptime: u64,
    load: [f32; 3],
    cpu: Option<f32>,
    memory: Option<(u64, u64)>,
    swap: Option<(u64, u64)>,
    network: Option<(u64, u64)>,
    disks: Vec<DiskUsage>,
    processes: Vec<MonitorProcess>,
}

pub struct MonitorPanel {
    host: Option<Host>,
    terminal: Option<Entity<Terminal>>,
    metrics: Option<SystemMetrics>,
    loading: bool,
    error: Option<String>,
    request: u64,
    last_network: Option<(Instant, u64, u64)>,
    network_rate: Option<(u64, u64)>,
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
            last_network: None,
            network_rate: None,
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_monitor_output_for_layout_test(&mut self, output: &str, cx: &mut Context<Self>) {
        self.metrics = parse_metrics(output).ok();
        self.loading = false;
        self.error = None;
        cx.notify();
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
        self.last_network = None;
        self.network_rate = None;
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
        let last_network = self.last_network;
        cx.spawn(async move |this, cx| {
            let result = await_monitor_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(metrics) => {
                        if let Some((received, sent)) = metrics.network {
                            let now = Instant::now();
                            if let Some((previous, old_received, old_sent)) = last_network {
                                let elapsed = now.duration_since(previous).as_secs_f32();
                                if elapsed > 0. {
                                    this.network_rate = Some((
                                        (received.saturating_sub(old_received) as f32 / elapsed)
                                            as u64,
                                        (sent.saturating_sub(old_sent) as f32 / elapsed) as u64,
                                    ));
                                }
                            }
                            this.last_network = Some((now, received, sent));
                        } else {
                            this.last_network = None;
                            this.network_rate = None;
                        }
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
        let address = self
            .metrics
            .as_ref()
            .and_then(|metrics| metrics.ip.clone())
            .filter(|ip| !ip.is_empty())
            .or_else(|| host.as_ref().map(|host| host.address.clone()))
            .unwrap_or_default();
        let copy_ip = address.clone();
        let system_info = self.metrics.as_ref().map(format_system_info);
        let show_system_info = system_info.clone();
        v_flex()
            .id("system-monitor")
            .test_support()
            .size_full()
            .gap_3()
            .p_3()
            .bg(visual::sidebar(cx))
            .border_b_1()
            .border_color(visual::divider(cx))
            .overflow_y_scroll()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(visual::divider(cx))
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
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .child(
                        div()
                            .text_xs()
                            .flex_1()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("IP {address}")),
                    )
                    .child(
                        Button::new("copy-monitor-ip")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip(t!("Copy IP address"))
                            .disabled(address.is_empty())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_ip.clone()));
                                window.push_notification(
                                    Notification::success(t!("IP address copied.")),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("show-system-info")
                            .outline()
                            .xsmall()
                            .icon(IconName::Info)
                            .label(t!("System information"))
                            .disabled(system_info.is_none())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                let Some(info) = show_system_info.clone() else {
                                    return;
                                };
                                let copy_info = info.clone();
                                window.open_dialog(cx, move |dialog, _, _| {
                                    let preview = info.clone();
                                    let copy_info = copy_info.clone();
                                    dialog
                                        .title(t!("System information"))
                                        .width(px(560.))
                                        .content(move |content, _, cx| {
                                            content.child(
                                                div()
                                                    .id("system-info-preview")
                                                    .test_support()
                                                    .max_h(px(360.))
                                                    .overflow_y_scroll()
                                                    .p_3()
                                                    .border_1()
                                                    .border_color(visual::divider(cx))
                                                    .rounded(cx.theme().radius)
                                                    .bg(visual::chrome(cx))
                                                    .font(font(cx.theme().mono_font_family.clone()))
                                                    .text_xs()
                                                    .child(preview.clone()),
                                            )
                                        })
                                        .footer(
                                            DialogFooter::new().child(
                                                Button::new("copy-system-info")
                                                    .icon(IconName::Copy)
                                                    .label(t!("Copy"))
                                                    .primary()
                                                    .on_click(move |_, window, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_info.clone(),
                                                            ),
                                                        );
                                                        window.push_notification(
                                                            Notification::success(t!(
                                                                "System information copied."
                                                            )),
                                                            cx,
                                                        );
                                                    }),
                                            ),
                                        )
                                });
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
                        .child(
                            metrics
                                .os_name
                                .clone()
                                .unwrap_or_else(|| metrics.os.clone()),
                        ),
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
            children.push(render_usage("cpu", t!("CPU"), cpu, None, cx));
        }
        if let Some((used, total)) = metrics.memory {
            children.push(render_usage(
                "memory",
                t!("Memory"),
                percentage(used, total),
                Some(format!("{} / {}", format_bytes(used), format_bytes(total))),
                cx,
            ));
        }
        if let Some((used, total)) = metrics.swap {
            children.push(render_usage(
                "swap",
                t!("Swap"),
                percentage(used, total),
                Some(format!("{} / {}", format_bytes(used), format_bytes(total))),
                cx,
            ));
        }
        if let Some((received, sent)) = metrics.network {
            let (down, up) = self.network_rate.unwrap_or((received, sent));
            let suffix = if self.network_rate.is_some() {
                "/s"
            } else {
                ""
            };
            children.push(
                h_flex()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Network"))
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Icon::new(IconName::ArrowDown)
                                    .xsmall()
                                    .text_color(visual::cyan_icon(cx)),
                            )
                            .child(format!("{}{}", format_bytes(down), suffix)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Icon::new(IconName::ArrowUp)
                                    .xsmall()
                                    .text_color(visual::success_icon(cx)),
                            )
                            .child(format!("{}{}", format_bytes(up), suffix)),
                    )
                    .into_any_element(),
            );
        }
        if !metrics.disks.is_empty() {
            children.push(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .child(
                        h_flex()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("Disk"))
                            .child(div().flex_1())
                            .child(t!("Available / size")),
                    )
                    .children(metrics.disks.iter().map(|disk| {
                        h_flex()
                            .text_xs()
                            .child(div().flex_1().child(disk.path.clone()))
                            .child(format!(
                                "{} / {}",
                                format_bytes(disk.available),
                                format_bytes(disk.total)
                            ))
                            .into_any_element()
                    }))
                    .into_any_element(),
            );
        }
        if !metrics.processes.is_empty() {
            children.push(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .child(
                        h_flex()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("Top processes"))
                            .child(div().flex_1())
                            .child(t!("Memory"))
                            .child(div().w(px(42.)))
                            .child(t!("CPU")),
                    )
                    .children(metrics.processes.iter().take(5).map(|process| {
                        h_flex()
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(process.name.clone()),
                            )
                            .child(div().w(px(58.)).child(format_bytes(process.memory)))
                            .child(div().w(px(42.)).child(format!("{:.1}%", process.cpu)))
                            .into_any_element()
                    }))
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
    detail: Option<String>,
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
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(visual::divider(cx))
        .bg(visual::surface(cx))
        .child(
            h_flex()
                .text_xs()
                .child(label)
                .child(div().flex_1())
                .when_some(detail, |this, detail| {
                    this.child(div().text_color(cx.theme().muted_foreground).child(detail))
                })
                .child(div().w(px(30.)))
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
    let mut ip = None;
    let mut os_name = None;
    let mut model = None;
    let mut cpu_model = None;
    let mut cores = None;
    let mut arch = None;
    let mut uptime = None;
    let mut load = None;
    let mut cpu = None;
    let mut memory = None;
    let mut swap = None;
    let mut network = None;
    let mut disks = Vec::new();
    let mut processes = Vec::new();
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "hostname" => hostname = Some(value.to_string()),
            "os" => os = Some(value.to_string()),
            "ip" => ip = optional_string(value),
            "os_name" => os_name = optional_string(value),
            "model" => model = optional_string(value),
            "cpu_model" => cpu_model = optional_string(value),
            "cores" if !value.is_empty() => {
                cores = Some(value.parse::<u64>().context("invalid CPU core count")?)
            }
            "arch" => arch = optional_string(value),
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
            "disk" => {
                let mut values = value.split_whitespace();
                let path = values.next().context("missing disk path")?.to_string();
                let available = values
                    .next()
                    .context("missing disk availability")?
                    .parse::<u64>()?;
                let total = values.next().context("missing disk size")?.parse::<u64>()?;
                if values.next().is_some() {
                    bail!("too many disk values");
                }
                disks.push(DiskUsage {
                    path,
                    available,
                    total,
                });
            }
            "process" => {
                let values = value.split('\t').collect::<Vec<_>>();
                if values.len() == 3 {
                    processes.push(MonitorProcess {
                        memory: values[0].parse::<u64>()? * 1024,
                        cpu: values[1].parse::<f32>()?,
                        name: values[2].to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(SystemMetrics {
        hostname: hostname.context("missing hostname")?,
        os: os.context("missing operating system")?,
        ip,
        os_name,
        model,
        cpu_model,
        cores,
        arch,
        uptime: uptime.context("missing uptime")?,
        load: load.context("missing load average")?,
        cpu,
        memory,
        swap,
        network,
        disks,
        processes,
    })
}

fn optional_string(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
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

fn format_system_info(metrics: &SystemMetrics) -> String {
    let mut lines = vec![
        format!("Hostname: {}", metrics.hostname),
        format!("IP: {}", metrics.ip.as_deref().unwrap_or("unavailable")),
        format!("OS: {}", metrics.os_name.as_deref().unwrap_or(&metrics.os)),
        format!("Kernel: {}", metrics.os),
        format!(
            "Architecture: {}",
            metrics.arch.as_deref().unwrap_or("unknown")
        ),
    ];
    if let Some(model) = &metrics.model {
        lines.push(format!("Model: {model}"));
    }
    if let Some(cpu) = &metrics.cpu_model {
        lines.push(format!("CPU: {cpu}"));
    }
    if let Some(cores) = metrics.cores {
        lines.push(format!("Logical CPUs: {cores}"));
    }
    if let Some((used, total)) = metrics.memory {
        lines.push(format!(
            "Memory: {} / {}",
            format_bytes(used),
            format_bytes(total)
        ));
    }
    lines.push(format!("Uptime: {}", format_uptime(metrics.uptime)));
    lines.push(format!(
        "Load average: {:.2}, {:.2}, {:.2}",
        metrics.load[0], metrics.load[1], metrics.load[2]
    ));
    lines.join("\n")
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

pub(crate) fn format_bytes(bytes: u64) -> String {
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

    #[test]
    fn parses_system_details_disks_and_top_processes() {
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nos_name=Ubuntu 24.04\nip=10.0.0.8\nmodel=PowerEdge R650\ncpu_model=Intel Xeon\ncores=16\narch=x86_64\nuptime=90061\nload=0.10 0.20 0.30\nmemory=4096 16384\ndisk=/ 1000 10000\ndisk=/boot 500 2000\nprocess=2048\t1.5\tjava -jar app.jar\n",
        )
        .unwrap();
        assert_eq!(metrics.ip.as_deref(), Some("10.0.0.8"));
        assert_eq!(metrics.model.as_deref(), Some("PowerEdge R650"));
        assert_eq!(metrics.cores, Some(16));
        assert_eq!(metrics.disks.len(), 2);
        assert_eq!(metrics.disks[0].available, 1000);
        assert_eq!(metrics.processes[0].memory, 2_097_152);
        assert_eq!(metrics.processes[0].name, "java -jar app.jar");
        let info = format_system_info(&metrics);
        assert!(info.contains("IP: 10.0.0.8"));
        assert!(info.contains("CPU: Intel Xeon"));
        assert!(info.contains("Logical CPUs: 16"));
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
        assert!(metrics.network.is_some());
        assert!(!metrics.disks.is_empty());
        assert!(metrics.disks.iter().all(|disk| disk.total > 0));
        assert!(!metrics.processes.is_empty());
        assert!(metrics.load.iter().all(|value| value.is_finite()));
        assert!(format_system_info(&metrics).contains(&metrics.hostname));
    }
}
