use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IndexPath, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    notification::Notification,
    progress::Progress,
    select::{Select, SelectEvent, SelectState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, ElementId, Entity, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, font, px,
};
use rssh_hosts::Host;

use crate::i18n::t;
use crate::terminal::Terminal;
use crate::visual;

const LATENCY_COMMAND: &str = "printf rssh-latency";
const MONITOR_COMMAND: &str = r#"
printf 'hostname=%s\n' "$(hostname 2>/dev/null || uname -n)"
printf 'os=%s %s\n' "$(uname -s)" "$(uname -r)"
printf 'arch=%s\n' "$(uname -m)"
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
  awk 'NR>2 {
    line=$0; sub(/^[ \t]+/, "", line); colon=index(line, ":");
    if (colon > 0) {
      name=substr(line, 1, colon-1); gsub(/^[ \t]+|[ \t]+$/, "", name);
      rest=substr(line, colon+1); split(rest, values, " ");
      if (name != "lo") printf "interface=%s %.0f %.0f\n", name, values[1], values[9];
    }
  }' /proc/net/dev
elif command -v netstat >/dev/null 2>&1; then
  netstat -ibn 2>/dev/null | awk '$3 ~ /^<Link#/ && $1 != "lo0" {printf "interface=%s %.0f %.0f\n", $1, $7, $10}'
fi
seen_disks=' '
for mount_path in / /boot /home; do
  if [ "$mount_path" != / ] && [ ! -d "$mount_path" ]; then continue; fi
  set -- $(df -Pk "$mount_path" 2>/dev/null | awk 'NR==2 {print $1, $2, $4}')
  if [ "$#" -eq 3 ] && [ "$2" -gt 0 ]; then
    case "$seen_disks" in
      *" $1 "*) continue ;;
    esac
    seen_disks="$seen_disks$1 "
    printf 'disk=%s %s %s\n' "$mount_path" "$(($3 * 1024))" "$(($2 * 1024))"
  fi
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

async fn measure_latency(
    receiver: tokio::sync::oneshot::Receiver<anyhow::Result<String>>,
    started: Instant,
    timer: Task<()>,
) -> Option<f32> {
    tokio::select! {
        result = receiver => match result {
            Ok(Ok(_)) => Some(started.elapsed().as_secs_f32() * 1000.),
            _ => None,
        },
        _ = timer => None,
    }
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
struct NetworkInterface {
    name: String,
    received: u64,
    sent: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct NetworkSample {
    down: u64,
    up: u64,
    latency: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
struct SystemMetrics {
    hostname: String,
    os: String,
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
    latency: Option<f32>,
    interfaces: Vec<NetworkInterface>,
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
    last_network: HashMap<String, (Instant, u64, u64)>,
    network_rate: HashMap<String, (u64, u64)>,
    network_history: HashMap<String, VecDeque<NetworkSample>>,
    refresh_pending: bool,
    interface_select: Option<Entity<SelectState<Vec<String>>>>,
    interface_subscription: Option<Subscription>,
    interface_names: Vec<String>,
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
            last_network: HashMap::new(),
            network_rate: HashMap::new(),
            network_history: HashMap::new(),
            refresh_pending: false,
            interface_select: None,
            interface_subscription: None,
            interface_names: Vec::new(),
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_monitor_output_for_layout_test(&mut self, output: &str, cx: &mut Context<Self>) {
        if let Ok(metrics) = parse_metrics(output) {
            for interface in &metrics.interfaces {
                self.record_network_sample(
                    interface.name.clone(),
                    NetworkSample {
                        down: interface.received,
                        up: interface.sent,
                        latency: metrics.latency,
                    },
                );
            }
            self.metrics = Some(metrics);
        }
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
        self.last_network.clear();
        self.network_rate.clear();
        self.network_history.clear();
        self.refresh_pending = false;
        self.interface_select = None;
        self.interface_subscription = None;
        self.interface_names.clear();
        self.loading = terminal.is_some();
        if let Some(terminal) = terminal {
            self.refresh(&terminal, cx);
        } else {
            cx.notify();
        }
    }

    fn record_network_sample(&mut self, name: String, sample: NetworkSample) {
        let history = self.network_history.entry(name).or_default();
        history.push_back(sample);
        while history.len() > 40 {
            history.pop_front();
        }
    }

    fn request_refresh(&mut self, terminal: &Entity<Terminal>, cx: &mut Context<Self>) {
        if self.loading {
            self.refresh_pending = true;
            cx.notify();
        } else {
            self.refresh(terminal, cx);
        }
    }

    fn refresh(&mut self, terminal: &Entity<Terminal>, cx: &mut Context<Self>) {
        self.request += 1;
        self.refresh_pending = false;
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
        let latency_started = Instant::now();
        let latency_receiver =
            terminal.update(cx, |terminal, _| terminal.exec(LATENCY_COMMAND.to_string()));
        let Some(receiver) =
            terminal.update(cx, |terminal, _| terminal.exec(MONITOR_COMMAND.to_string()))
        else {
            self.loading = false;
            self.error =
                Some(t!("System monitoring is unavailable for this session.").into_owned());
            cx.notify();
            return;
        };
        let latency_timer = cx.background_executor().timer(Duration::from_secs(2));
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |this, cx| {
            let latency = if let Some(receiver) = latency_receiver {
                measure_latency(receiver, latency_started, latency_timer).await
            } else {
                None
            };
            let result = await_monitor_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(mut metrics) => {
                        metrics.latency = latency.or(metrics.latency);
                        let now = Instant::now();
                        let mut next_last_network = HashMap::new();
                        let mut next_network_rate = HashMap::new();
                        for interface in &metrics.interfaces {
                            let rate = if let Some((previous, old_received, old_sent)) =
                                this.last_network.get(&interface.name)
                            {
                                let elapsed = now.duration_since(*previous).as_secs_f32();
                                if elapsed > 0. {
                                    Some((
                                        (interface.received.saturating_sub(*old_received) as f32
                                            / elapsed)
                                            as u64,
                                        (interface.sent.saturating_sub(*old_sent) as f32 / elapsed)
                                            as u64,
                                    ))
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            if let Some(rate) = rate {
                                next_network_rate.insert(interface.name.clone(), rate);
                            }
                            this.record_network_sample(
                                interface.name.clone(),
                                NetworkSample {
                                    down: rate.map(|(down, _)| down).unwrap_or(0),
                                    up: rate.map(|(_, up)| up).unwrap_or(0),
                                    latency: metrics.latency,
                                },
                            );
                            next_last_network.insert(
                                interface.name.clone(),
                                (now, interface.received, interface.sent),
                            );
                        }
                        this.network_history.retain(|name, _| {
                            metrics.interfaces.iter().any(|item| &item.name == name)
                        });
                        this.last_network = next_last_network;
                        this.network_rate = next_network_rate;
                        this.metrics = Some(metrics);
                        this.error = None;
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
                let terminal = this.terminal.clone();
                if let Some(terminal) = terminal {
                    if this.refresh_pending {
                        this.refresh_pending = false;
                        this.refresh(&terminal, cx);
                    } else {
                        let scheduled_request = this.request;
                        let timer = cx.background_executor().timer(Duration::from_secs(5));
                        cx.spawn(async move |this, cx| {
                            timer.await;
                            let _ = this.update(cx, |this, cx| {
                                if this.request == scheduled_request
                                    && this.terminal.as_ref() == Some(&terminal)
                                {
                                    this.refresh(&terminal, cx);
                                }
                            });
                        })
                        .detach();
                    }
                }
            });
        })
        .detach();
    }

    fn render_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let interface_names = self
            .metrics
            .as_ref()
            .map(|metrics| {
                metrics
                    .interfaces
                    .iter()
                    .map(|interface| interface.name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.sync_interface_select(&interface_names, window, cx);

        let terminal = self.terminal.clone();
        let host = self.host.clone();
        let address = host
            .as_ref()
            .map(|host| host.address.clone())
            .unwrap_or_default();
        let copy_address = address.clone();
        let system_info = self
            .metrics
            .as_ref()
            .map(|metrics| format_system_info(metrics, &address));
        let show_system_info = system_info.clone();
        let refresh_icon: AnyElement = if self.loading {
            Spinner::new()
                .icon(IconName::LoaderCircle)
                .xsmall()
                .color(cx.theme().primary)
                .into_any_element()
        } else {
            Icon::new(IconName::RefreshCw)
                .xsmall()
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        };
        v_flex()
            .id("system-monitor")
            .test_support()
            .size_full()
            .gap_2()
            .p_2()
            .bg(visual::sidebar(cx))
            .border_b_1()
            .border_color(visual::divider(cx))
            .overflow_y_scroll()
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
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("{} {address}", t!("Address"))),
                    )
                    .child(
                        Button::new("copy-monitor-ip")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip(t!("Copy host address"))
                            .disabled(address.is_empty())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_address.clone(),
                                ));
                                window.push_notification(
                                    Notification::success(t!("Host address copied.")),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("show-system-info")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Info)
                            .tooltip(t!("System information"))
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
                    )
                    .child(
                        Button::new("refresh-monitor")
                            .ghost()
                            .xsmall()
                            .child(refresh_icon)
                            .tooltip(if self.loading {
                                t!("Refreshing…")
                            } else {
                                t!("Refresh")
                            })
                            .disabled(terminal.is_none())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(terminal) = this.terminal.clone() {
                                    this.request_refresh(&terminal, cx);
                                }
                            })),
                    ),
            )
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

    fn sync_interface_select(
        &mut self,
        names: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if names.is_empty() {
            self.interface_select = None;
            self.interface_subscription = None;
            self.interface_names.clear();
            return;
        }

        let current = self
            .interface_select
            .as_ref()
            .and_then(|select| select.read(cx).selected_value().cloned());
        let selected = current
            .filter(|name| names.iter().any(|candidate| candidate == name))
            .or_else(|| names.first().cloned());
        let Some(selected) = selected else {
            return;
        };
        let selected_index = names
            .iter()
            .position(|name| name == &selected)
            .unwrap_or_default();
        let items_changed = self.interface_names != names;
        let selection_changed = self.interface_select.as_ref().and_then(|select| {
            select
                .read(cx)
                .selected_value()
                .map(|value| value != &selected)
        }) != Some(false);

        if self.interface_select.is_none() {
            let select = cx.new(|cx| {
                SelectState::new(
                    names.to_vec(),
                    Some(IndexPath::new(selected_index)),
                    window,
                    cx,
                )
            });
            self.interface_subscription = Some(cx.subscribe(&select, move |_, _, event, cx| {
                if matches!(event, SelectEvent::Confirm(_)) {
                    cx.notify();
                }
            }));
            self.interface_select = Some(select);
        } else if let Some(select) = &self.interface_select
            && (items_changed || selection_changed)
        {
            let select = select.clone();
            select.update(cx, |select, cx| {
                if items_changed {
                    select.set_items(names.to_vec(), window, cx);
                }
                select.set_selected_index(Some(IndexPath::new(selected_index)), window, cx);
            });
        }
        self.interface_names = names.to_vec();
    }

    fn render_metrics(&self, metrics: &SystemMetrics, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut children = vec![
            v_flex()
                .gap_1()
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
            children.push(render_usage(
                "cpu",
                t!("CPU"),
                cpu,
                visual::cpu_meter(),
                None,
                cx,
            ));
        }
        if let Some((used, total)) = metrics.memory {
            children.push(render_usage(
                "memory",
                t!("Memory"),
                percentage(used, total),
                visual::memory_meter(),
                Some(format!(
                    "{}/{}",
                    format_bytes_compact(used),
                    format_bytes_compact(total)
                )),
                cx,
            ));
        }
        if let Some((used, total)) = metrics.swap {
            children.push(render_usage(
                "swap",
                t!("Swap"),
                percentage(used, total),
                visual::swap_meter(),
                Some(format!(
                    "{}/{}",
                    format_bytes_compact(used),
                    format_bytes_compact(total)
                )),
                cx,
            ));
        }
        let selected_interface = self
            .interface_select
            .as_ref()
            .and_then(|select| select.read(cx).selected_value().cloned());
        let interface = selected_interface
            .as_deref()
            .and_then(|name| {
                metrics
                    .interfaces
                    .iter()
                    .find(|interface| interface.name == name)
            })
            .or_else(|| metrics.interfaces.first());
        if let Some(interface) = interface {
            let (down, up) = self
                .network_rate
                .get(&interface.name)
                .copied()
                .unwrap_or((0, 0));
            let mut row = h_flex()
                .items_center()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(visual::surface(cx))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::ArrowDown)
                                .xsmall()
                                .text_color(visual::cyan_icon(cx)),
                        )
                        .child(format!("{}/s", format_bytes_compact(down))),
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
                        .child(format!("{}/s", format_bytes_compact(up))),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::Activity)
                                .xsmall()
                                .text_color(visual::purple_icon(cx)),
                        )
                        .child(match metrics.latency {
                            Some(latency) => format!("{latency:.0} ms"),
                            None => "—".to_string(),
                        }),
                )
                .child(div().flex_1());
            if let Some(select) = &self.interface_select {
                row = row.child(
                    div()
                        .id("monitor-interface-select")
                        .test_support()
                        .w(px(88.))
                        .child(Select::new(select).xsmall().placeholder("—")),
                );
            }
            children.push(row.into_any_element());
            if let Some(history) = self.network_history.get(&interface.name) {
                children.push(render_network_history(history, cx));
            }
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
                    .children(metrics.disks.iter().enumerate().map(|(index, disk)| {
                        let used = disk.total.saturating_sub(disk.available);
                        let used_percent = percentage(used, disk.total);
                        v_flex()
                            .id(ElementId::Name(format!("disk-usage-{index}").into()))
                            .test_support()
                            .gap_1()
                            .child(
                                h_flex()
                                    .text_xs()
                                    .child(div().flex_1().child(disk.path.clone()))
                                    .child(
                                        div()
                                            .text_color(disk_usage_color(used_percent, cx))
                                            .child(format!("{used_percent:.0}%")),
                                    )
                                    .child(
                                        div()
                                            .w(px(112.))
                                            .text_right()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!(
                                                "{} / {}",
                                                format_bytes(disk.available),
                                                format_bytes(disk.total)
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("disk-meter-{index}").into()))
                                    .test_support()
                                    .w_full()
                                    .child(
                                        Progress::new(ElementId::Name(
                                            format!("disk-meter-fill-{index}").into(),
                                        ))
                                        .value(used_percent)
                                        .color(disk_usage_color(used_percent, cx))
                                        .h(px(4.)),
                                    ),
                            )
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
                    .children(metrics.processes.iter().take(5).enumerate().map(
                        |(index, process)| {
                            let cpu_color = process_cpu_color(process.cpu, cx);
                            h_flex()
                                .id(ElementId::Name(format!("monitor-process-{index}").into()))
                                .test_support()
                                .text_xs()
                                .when(process.cpu >= 20., |this| {
                                    this.bg(cx.theme().danger.opacity(0.06))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(process.name.clone()),
                                )
                                .child(div().w(px(58.)).child(format_bytes(process.memory)))
                                .child(
                                    div()
                                        .id(ElementId::Name(format!("process-cpu-{index}").into()))
                                        .test_support()
                                        .w(px(42.))
                                        .text_color(cpu_color)
                                        .child(format!("{:.1}%", process.cpu)),
                                )
                                .into_any_element()
                        },
                    ))
                    .into_any_element(),
            );
        }
        children
    }
}

impl Render for MonitorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_panel(window, cx)
    }
}

fn render_network_history(
    samples: &VecDeque<NetworkSample>,
    cx: &mut Context<MonitorPanel>,
) -> AnyElement {
    let max_rate = samples
        .iter()
        .map(|sample| sample.down.max(sample.up))
        .max()
        .unwrap_or(0)
        .max(1) as f32;
    let max_latency = samples
        .iter()
        .filter_map(|sample| sample.latency)
        .filter(|latency| latency.is_finite())
        .fold(1., f32::max);
    let current_latency = samples.iter().rev().find_map(|sample| sample.latency);
    v_flex()
        .id("network-history")
        .test_support()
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
                .child(t!("Recent activity"))
                .child(div().flex_1())
                .child(match current_latency {
                    Some(latency) => format!("{} {latency:.0} ms", t!("Latency")),
                    None => format!("{} —", t!("Latency")),
                }),
        )
        .child(
            h_flex()
                .id("network-traffic-history")
                .test_support()
                .h(px(34.))
                .gap(px(1.))
                .items_end()
                .children(samples.iter().map(|sample| {
                    let down_height = (sample.down as f32 / max_rate * 30.).clamp(1., 30.);
                    let up_height = (sample.up as f32 / max_rate * 30.).clamp(1., 30.);
                    div()
                        .relative()
                        .flex_1()
                        .h_full()
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right(px(1.))
                                .h(px(down_height))
                                .rounded_sm()
                                .bg(visual::cyan_icon(cx)),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left(px(1.))
                                .right_0()
                                .h(px(up_height))
                                .rounded_sm()
                                .bg(visual::success_icon(cx)),
                        )
                })),
        )
        .child(
            h_flex()
                .id("network-latency-history")
                .test_support()
                .h(px(14.))
                .gap(px(1.))
                .items_end()
                .children(samples.iter().map(|sample| {
                    let height = sample
                        .latency
                        .filter(|latency| latency.is_finite())
                        .map(|latency| (latency / max_latency * 12.).clamp(1., 12.))
                        .unwrap_or(0.);
                    div().relative().flex_1().h_full().child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(height))
                            .rounded_sm()
                            .bg(visual::purple_icon(cx)),
                    )
                })),
        )
        .into_any_element()
}

fn disk_usage_color(used: f32, cx: &Context<MonitorPanel>) -> Hsla {
    if used >= 90. {
        cx.theme().danger
    } else if used >= 75. {
        cx.theme().warning
    } else {
        visual::success_icon(cx)
    }
}

fn process_cpu_color(cpu: f32, cx: &Context<MonitorPanel>) -> Hsla {
    if cpu >= 50. {
        cx.theme().danger
    } else if cpu >= 20. {
        cx.theme().warning
    } else if cpu >= 5. {
        visual::success_icon(cx)
    } else {
        cx.theme().muted_foreground
    }
}

fn render_usage(
    id: &'static str,
    label: std::borrow::Cow<'static, str>,
    value: f32,
    color: Hsla,
    detail: Option<String>,
    cx: &mut Context<MonitorPanel>,
) -> AnyElement {
    let value = value.clamp(0., 100.);
    h_flex()
        .items_center()
        .gap_2()
        .min_h(px(22.))
        .text_xs()
        .child(div().w(px(52.)).child(label))
        .child(
            div()
                .relative()
                .flex_1()
                .h(px(18.))
                .rounded_sm()
                .overflow_hidden()
                .child(
                    Progress::new(ElementId::Name(id.into()))
                        .value(value)
                        .color(color)
                        .h(px(18.)),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(visual::meter_text())
                        .child(format!("{value:.0}%")),
                ),
        )
        .when_some(detail, |this, detail| {
            this.child(
                div()
                    .w(px(104.))
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
        })
        .into_any_element()
}

fn parse_metrics(output: &str) -> anyhow::Result<SystemMetrics> {
    let mut hostname = None;
    let mut os = None;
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
    let mut latency = None;
    let mut interfaces = Vec::new();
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
            "latency" => latency = Some(value.parse::<f32>().context("invalid latency")?),
            "interface" => {
                let mut values = value.split_whitespace();
                let name = values.next().context("missing interface name")?.to_string();
                let received = values
                    .next()
                    .context("missing interface received bytes")?
                    .parse::<u64>()?;
                let sent = values
                    .next()
                    .context("missing interface sent bytes")?
                    .parse::<u64>()?;
                if values.next().is_some() {
                    bail!("too many interface values");
                }
                interfaces.push(NetworkInterface {
                    name,
                    received,
                    sent,
                });
            }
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
        latency,
        interfaces,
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

fn format_system_info(metrics: &SystemMetrics, host_address: &str) -> String {
    let mut lines = vec![
        format!("Hostname: {}", metrics.hostname),
        format!("Host address: {host_address}"),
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

fn format_bytes_compact(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes}B")
    } else if value >= 100. {
        format!("{value:.0}{}", UNITS[unit])
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_metrics() {
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nuptime=90061\nload=0.10 0.20 0.30\ncpu=12.5\nmemory=4096 16384\nswap=0 8192\nlatency=12.5\ninterface=eth0 1048576 2097152\ninterface=eth1 4096 8192\n",
        )
        .unwrap();
        assert_eq!(metrics.hostname, "web-1");
        assert_eq!(metrics.uptime, 90_061);
        assert_eq!(metrics.load, [0.1, 0.2, 0.3]);
        assert_eq!(metrics.cpu, Some(12.5));
        assert_eq!(metrics.memory, Some((4096, 16_384)));
        assert_eq!(metrics.latency, Some(12.5));
        assert_eq!(percentage(4096, 16_384), 25.);
        assert_eq!(metrics.interfaces.len(), 2);
        assert_eq!(metrics.interfaces[0].name, "eth0");
        assert_eq!(metrics.interfaces[0].received, 1_048_576);
        assert_eq!(metrics.interfaces[0].sent, 2_097_152);
        assert_eq!(metrics.interfaces[1].name, "eth1");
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
            "hostname=web-1\nos=Linux 6.8.0\nos_name=Ubuntu 24.04\nmodel=PowerEdge R650\ncpu_model=Intel Xeon\ncores=16\narch=x86_64\nuptime=90061\nload=0.10 0.20 0.30\nmemory=4096 16384\ninterface=eth0 1048576 2097152\ndisk=/ 1000 10000\ndisk=/boot 500 2000\nprocess=2048\t1.5\tjava -jar app.jar\n",
        )
        .unwrap();
        assert_eq!(metrics.model.as_deref(), Some("PowerEdge R650"));
        assert_eq!(metrics.cores, Some(16));
        assert_eq!(metrics.interfaces[0].name, "eth0");
        assert_eq!(metrics.disks.len(), 2);
        assert_eq!(metrics.disks[0].available, 1000);
        assert_eq!(metrics.processes[0].memory, 2_097_152);
        assert_eq!(metrics.processes[0].name, "java -jar app.jar");
        let info = format_system_info(&metrics, "203.0.113.10");
        assert!(info.contains("Host address: 203.0.113.10"));
        assert!(!info.contains("10.0.0.8"));
        assert!(info.contains("CPU: Intel Xeon"));
        assert!(info.contains("Logical CPUs: 16"));
    }

    #[gpui_kit::test]
    fn refresh_clicks_during_loading_are_queued(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let terminal = cx.new(|_| Terminal::new(80, 24));
        let panel = cx.new(MonitorPanel::new);
        panel.update(cx, |panel, cx| {
            panel.terminal = Some(terminal.clone());
            panel.loading = true;
            panel.request_refresh(&terminal, cx);
            assert!(panel.refresh_pending);
        });
    }

    #[gpui_kit::test]
    fn network_history_keeps_the_latest_forty_samples(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let panel = cx.new(MonitorPanel::new);
        panel.update(cx, |panel, _| {
            for index in 0..45 {
                panel.record_network_sample(
                    "eth0".to_string(),
                    NetworkSample {
                        down: index,
                        up: index * 2,
                        latency: Some(index as f32),
                    },
                );
            }
            let history = &panel.network_history["eth0"];
            assert_eq!(history.len(), 40);
            assert_eq!(history.front().map(|sample| sample.down), Some(5));
            assert_eq!(history.back().map(|sample| sample.down), Some(44));
        });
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
        assert!(!metrics.interfaces.is_empty());
        assert!(!metrics.disks.is_empty());
        assert!(metrics.disks.iter().all(|disk| disk.total > 0));
        assert!(!metrics.processes.is_empty());
        assert!(metrics.load.iter().all(|value| value.is_finite()));
        assert!(format_system_info(&metrics, "127.0.0.1").contains(&metrics.hostname));
    }
}
