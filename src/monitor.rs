pub(crate) mod detail;
mod diagnostics;
mod gpu;
use crate::visual::ToolbarButton as _;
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
    select::{Select, SelectEvent, SelectState},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, CursorStyle, DragMoveEvent, ElementId,
    Empty, Entity, EntityId, FocusHandle, Focusable as _, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, font, px, relative, rgb,
};
use wqshell_hosts::Host;

use crate::i18n::t;
use crate::terminal::Terminal;
use crate::visual;

const LATENCY_COMMAND: &str = "printf wqshell-latency";
const PROCESS_MEMORY_COLUMN_WIDTH: f32 = 58.;
const PROCESS_CPU_COLUMN_WIDTH: f32 = 56.;
// Keep one SSH channel open. Each sample covers the entire preceding interval.
const CPU_STREAM: &str = r#"
while read -r tag user nice system idle wait irq soft steal rest < /proc/stat; do
  [ "$tag" = cpu ] || break
  printf '%s %s %s %s %s %s %s %s\n' "$user" "$nice" "$system" "$idle" "$wait" "$irq" "$soft" "${steal:-0}" || break
  sleep 1 || break
done
"#;

#[derive(Default)]
struct CpuSampler {
    previous: Option<(u64, u64)>,
    pending: Vec<u8>,
}

impl CpuSampler {
    fn feed(&mut self, bytes: &[u8]) -> Option<f32> {
        self.pending.extend_from_slice(bytes);
        let mut latest = None;
        while let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
            let line = self.pending.drain(..=end).collect::<Vec<_>>();
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            let Ok(fields) = text
                .split_whitespace()
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
            else {
                continue;
            };
            if fields.len() != 8 {
                continue;
            }
            let Some(total) = fields.iter().copied().try_fold(0u64, u64::checked_add) else {
                continue;
            };
            let idle = fields[3];
            if let Some((prev, prev_idle)) = self.previous.replace((total, idle))
                && total > prev
                && idle >= prev_idle
                && idle - prev_idle <= total - prev
            {
                latest = Some(
                    100. * ((total - prev) - (idle - prev_idle)) as f32 / (total - prev) as f32,
                );
            }
        }
        if self.pending.len() > 512 {
            self.pending.clear();
        }
        latest
    }
}

const MOUNT_COMMAND: &str = r#"
export LC_ALL=C
{
  if [ -r /proc/self/mountinfo ] && command -v timeout >/dev/null 2>&1; then
    timeout -k 1 1 df -kP / 2>/dev/null
    timeout -k 1 2 df -kP -x tmpfs -x devtmpfs -x overlay -x squashfs -x efivarfs 2>/dev/null ||
      timeout 2 df -lkP 2>/dev/null
  else
  df -kP / 2>/dev/null
  df -kP -x tmpfs -x devtmpfs -x overlay -x squashfs -x efivarfs 2>/dev/null || df -kP 2>/dev/null
  fi
} | awk '
  $2 ~ /^[0-9]+$/ && $2 > 0 && $4 ~ /^-?[0-9]+$/ && NF >= 6 &&
    $1 !~ /^(tmpfs|devtmpfs|devfs|squashfs|overlay)$/ {
    path=$0
    sub(/^[[:space:]]*/, "", path)
    for (i=1; i<=5; i++) sub(/^[^[:space:]]+[[:space:]]+/, "", path)
    if (!seen[path]++) printf "mount=%.0f\t%.0f\t%s\n", ($4 < 0 ? 0 : $4 * 1024), $2 * 1024, path
  }
  $1 == "overlay" && $6 == "/" && $2 > 0 && !seen["/"]++ {
    printf "mount=%.0f\t%.0f\t/\n", ($4 < 0 ? 0 : $4 * 1024), $2 * 1024
  }'
"#;

const MONITOR_COMMAND: &str = concat!(
    r#"
export LC_ALL=C
printf 'hostname=%s\n' "$(hostname 2>/dev/null || uname -n)"
printf 'os=%s %s\n' "$(uname -s)" "$(uname -r)"
printf 'arch=%s\n' "$(uname -m)"
if [ -r /etc/os-release ]; then
  . /etc/os-release
  printf 'os_name=%s\nos_id=%s\nos_id_like=%s\n' "${PRETTY_NAME:-Linux}" "${ID:-}" "${ID_LIKE:-}"
elif command -v sw_vers >/dev/null 2>&1; then
  printf 'os_name=%s %s\n' "$(sw_vers -productName)" "$(sw_vers -productVersion)"
fi
if [ "$(uname -s)" = Linux ]; then
  if [ -f /usr/trim/etc/version ]; then
    printf 'os_id=fnos\n'
  elif [ -f /etc.defaults/VERSION ] && [ -f /etc/synoinfo.conf ]; then
    printf 'os_id=dsm\n'
  elif [ -f /etc/config/uLinux.conf ] && [ -x /sbin/getcfg ]; then
    printf 'os_id=qts\n'
  fi
  for dmi in /sys/class/dmi/id /sys/devices/virtual/dmi/id; do
    if [ -r "$dmi/product_name" ]; then
      printf 'model=%s\n' "$(cat "$dmi/product_name" 2>/dev/null)"
      break
    fi
  done
  for tree in /sys/firmware/devicetree/base/model /proc/device-tree/model; do
    if [ -r "$tree" ]; then
      printf 'model=%s\n' "$(tr -d '\000' < "$tree" 2>/dev/null)"
      break
    fi
  done
  for dmi in /sys/class/dmi/id /sys/devices/virtual/dmi/id; do
    if [ -r "$dmi/board_name" ]; then
      printf 'board_model=%s\n' "$(cat "$dmi/board_name" 2>/dev/null)"
      break
    fi
  done
elif command -v sysctl >/dev/null 2>&1; then
  printf 'model=%s\n' "$(sysctl -n hw.model 2>/dev/null)"
fi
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
if [ -r /proc/self/stat ] && [ -r /proc/uptime ] &&
   hz=$(getconf CLK_TCK 2>/dev/null) && pagesize=$(getconf PAGESIZE 2>/dev/null); then
  read -r up rest < /proc/uptime
  printf 'process_clock=%s %s %s\n' "$up" "$hz" "$pagesize"
  find /proc -maxdepth 2 -path '/proc/[0-9]*/stat' -exec cat {} + 2>/dev/null |
    awk -v self="$$" '
"#,
    include_str!("process_users.awk"),
    r#"
      NF > 24 && $1 ~ /^[0-9]+$/ {
        pid=$1
        line=$0
        sub(/^.*\) /, "")
        name=substr(line, length(pid)+3, length(line)-length($0)-length(pid)-4)
        if ($2 == self || pid == self || $22 < 0 || NF < 22) next
        gsub(/\t/, " ", name)
        if (++count > 32768) { print "process_truncated=1"; exit }
        record_user(pid, "", sprintf("process_sample=%s\t%s\t%.0f\t%s\t%s\t", pid, $20, $12 + $13, $22, name), "")
      }'
elif processes=$(ps -axo pid=,rss=,pcpu=,user=,lstart=,comm= 2>/dev/null); then
  {
    printf '%s\n' "$processes" | sort -k2,2nr -k3,3nr -k1,1n | head -n 4
    printf '%s\n' "$processes" | sort -k3,3nr -k2,2nr -k1,1n | head -n 4
  } | awk 'NF >= 5 && $2 ~ /^[0-9]+$/ && !seen[$1]++ {
    name=$0
    sub(/^[[:space:]]*/, "", name)
    for (i=1; i<=4; i++) sub(/^[^[:space:]]+[[:space:]]+/, "", name)
    started=substr(name,1,24)
    name=substr(name,25)
    sub(/^[[:space:]]*/, "", name)
    printf "process=%s\t%s\t%s\t%s\t%s\t%s\n", $2, $3, name, $4, $1, started
  }'
fi
"#
);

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
struct MountUsage {
    path: String,
    available: u64,
    total: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct MonitorProcess {
    uids: crate::workspace::ProcessUids,
    user: String,
    memory: u64,
    cpu: f32,
    name: String,
    pressure: Pressure,
    activity: Option<ProcessActivity>,
    counter: Option<ProcessCounter>,
    ps_identity: Option<(u32, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ProcessCounter {
    pid: u32,
    start: u64,
    ticks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ProcessClock {
    uptime: f64,
    hz: u64,
    page_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ProcessActivity {
    cpu_gain: f32,
    memory_gain: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pressure {
    seconds: [f32; 3],
    pub(crate) spike: [bool; 2],
}
impl Pressure {
    fn advance(&mut self, cpu: f32, elapsed: f32) {
        for (duration, limit) in self.seconds.iter_mut().zip([80., 200., 400.]) {
            // Only apply hysteresis once this level is visible.
            if cpu >= limit || (*duration >= 5. && cpu >= limit * 0.9) {
                *duration += elapsed;
            } else {
                *duration = 0.;
            }
        }
    }
    pub(crate) fn level(self) -> usize {
        self.seconds
            .iter()
            .rposition(|&d| d >= 5.)
            .map_or(0, |i| i + 1)
    }
    pub(crate) fn hint(self) -> Option<String> {
        let seconds = self.seconds[0] as u64;
        (seconds >= 5).then(|| {
            format!(
                "{} {}:{:02}",
                t!("Sustained CPU (min:sec)"),
                seconds / 60,
                seconds % 60
            )
        })
    }
}
pub(crate) fn memory_level(percent: f32) -> usize {
    if percent >= 50. {
        2
    } else if percent >= 25. {
        1
    } else {
        0
    }
}
pub(crate) fn mark_resource<T: gpui_kit::Styled>(
    cell: T,
    level: usize,
    spike: bool,
    cx: &App,
) -> T {
    if level == 0 {
        return if spike {
            cell.bg(visual::usage_amber_meter().opacity(0.20))
        } else {
            cell
        };
    }
    let dark = cx.theme().is_dark();
    let ink = Hsla::from(rgb(match (level, dark) {
        (1, true) => 0xffbd65,
        (1, false) => 0xa64b00,
        (2, true) => 0xff9292,
        (2, false) => 0xc62935,
        (_, true) => 0xffb1b1,
        (_, false) => 0x991529,
    }));
    let cell = cell.text_color(ink);
    match level {
        1 => cell,
        2 => cell.bg(ink.opacity(0.12)),
        _ => cell
            .bg(ink.opacity(0.18))
            .font_weight(gpui_kit::FontWeight::BOLD),
    }
}

fn update_process_activity(current: &mut SystemMetrics, previous: Option<&SystemMetrics>) {
    // ps already reports percentages. Match by PID and start time, never by row.
    if current.process_clock.is_none()
        && let Some(old) = previous
    {
        let seconds = current
            .sampled_at
            .saturating_duration_since(old.sampled_at)
            .as_secs_f32();
        if (0.5..=20.).contains(&seconds) {
            for p in &mut current.processes {
                if p.ps_identity.is_some()
                    && let Some(prev) = old
                        .processes
                        .iter()
                        .find(|q| q.ps_identity == p.ps_identity)
                {
                    p.pressure = prev.pressure;
                    p.pressure.advance(p.cpu, seconds);
                }
            }
        }
    }
    let Some((old, now, before)) =
        previous.and_then(|old| Some((old, current.process_clock?, old.process_clock?)))
    else {
        return;
    };
    let seconds = now.uptime - before.uptime;
    if !(0.5..=20.).contains(&seconds) || now.hz != before.hz {
        return;
    }
    let old_processes: HashMap<_, _> = old
        .processes
        .iter()
        .filter_map(|process| {
            process
                .counter
                .map(|counter| ((counter.pid, counter.start), process))
        })
        .collect();
    let memory_threshold =
        (64 * 1024 * 1024).max(current.memory.map_or(0, |(_, total)| total / 200));
    for process in &mut current.processes {
        let Some(counter) = process.counter else {
            continue;
        };
        let Some(previous) = old_processes.get(&(counter.pid, counter.start)) else {
            continue;
        };
        let Some(ticks) = counter.ticks.checked_sub(previous.counter.unwrap().ticks) else {
            continue;
        };
        process.cpu = (100. * ticks as f64 / (seconds * now.hz as f64)) as f32;
        let cpu_gain = process.cpu - previous.cpu;
        let memory_gain = process.memory.saturating_sub(previous.memory);
        let cpu_spike = previous.cpu.is_finite() && process.cpu >= 50. && cpu_gain >= 30.;
        let memory_spike = memory_gain >= memory_threshold;
        process.pressure = previous.pressure;
        process.pressure.advance(process.cpu, seconds as f32);
        process.pressure.spike = [cpu_spike, memory_spike];
        if cpu_spike || memory_spike {
            let cpu_gain = if cpu_spike { cpu_gain } else { 0. };
            let memory_gain = if memory_spike { memory_gain } else { 0 };
            process.activity = Some(ProcessActivity {
                cpu_gain,
                memory_gain,
            });
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ProcessSort {
    #[default]
    Auto,
    Memory,
    Cpu,
}

fn activity_cpu(cpu: f32) -> f32 {
    if cpu.is_finite() { cpu } else { -1. }
}

fn rank_processes(processes: &[MonitorProcess], sort: ProcessSort) -> Vec<&MonitorProcess> {
    let mut ranked: Vec<_> = processes.iter().collect();
    ranked.sort_by(|left, right| match sort {
        ProcessSort::Auto | ProcessSort::Memory => right
            .memory
            .cmp(&left.memory)
            .then_with(|| activity_cpu(right.cpu).total_cmp(&activity_cpu(left.cpu))),
        ProcessSort::Cpu => activity_cpu(right.cpu)
            .total_cmp(&activity_cpu(left.cpu))
            .then_with(|| right.memory.cmp(&left.memory)),
    });
    if sort == ProcessSort::Auto
        && ranked.len() > 4
        && let Some((offset, _)) = ranked[3..]
            .iter()
            .enumerate()
            .filter(|(_, p)| p.pressure.level() > 0)
            .max_by(|(_, a), (_, b)| a.cpu.total_cmp(&b.cpu))
    {
        ranked.swap(3, 3 + offset);
    }
    ranked.truncate(4);
    ranked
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
    os_id: Option<String>,
    os_id_like: Option<String>,
    model: Option<String>,
    board_model: Option<String>,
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
    mounts: Vec<MountUsage>,
    processes: Vec<MonitorProcess>,
    sampled_at: Instant,
    process_clock: Option<ProcessClock>,
}

fn distribution_family(id: &str) -> Option<&'static str> {
    Some(match id.trim().to_ascii_lowercase().as_str() {
        "openeuler" => "openeuler",
        "kylin" | "kylinos" => "kylin",
        "uos" | "uniontech" => "uos",
        "deepin" => "deepin",
        "anolis" | "anolisos" => "anolis",
        "alinux" | "alios" | "alibaba" => "alinux",
        "tencentos" | "tlinux" => "tencentos",
        "opencloudos" => "opencloudos",
        "openkylin" => "openkylin",
        "euleros" => "euleros",
        "neokylin" | "neokylinos" => "neokylin",
        "nfs" | "nfsdesktop" | "nfsserver" => "nfs",
        "fnos" => "fnos",
        "dsm" | "synology" => "dsm",
        "qts" | "qnap" => "qts",
        "ugos" | "ugospro" => "ugos",
        "tos" | "terramaster" => "tos",
        "ubuntu" => "ubuntu",
        "ol" => "oracle",
        "amzn" => "amazon",
        "debian" => "debian",
        "fedora" => "fedora",
        "rhel" | "redhat" => "rhel",
        "centos" => "centos",
        "rocky" => "rocky",
        "almalinux" => "almalinux",
        "arch" => "arch",
        "alpine" => "alpine",
        "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles" | "sled" | "suse" => "suse",
        "gentoo" => "gentoo",
        "kali" => "kali",
        "manjaro" => "manjaro",
        "raspbian" => "raspbian",
        _ => return None,
    })
}

fn detected_family(metrics: &SystemMetrics) -> Option<&'static str> {
    let id = metrics.os_id.as_deref();
    if metrics
        .os
        .split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("linux"))
        && id.and_then(distribution_family).is_none()
    {
        let name = metrics
            .os_name
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        for (prefix, family) in [
            ("openeuler", "openeuler"),
            ("kylin linux", "kylin"),
            ("银河麒麟", "kylin"),
            ("uniontech", "uos"),
            ("统信", "uos"),
            ("deepin", "deepin"),
            ("anolis", "anolis"),
            ("alibaba cloud linux", "alinux"),
            ("tencentos", "tencentos"),
            ("opencloudos", "opencloudos"),
            ("openkylin", "openkylin"),
            ("euleros", "euleros"),
            ("neokylin", "neokylin"),
            ("中标麒麟", "neokylin"),
            ("中科方德", "nfs"),
            ("fnos", "fnos"),
            ("synology dsm", "dsm"),
            ("qnap qts", "qts"),
            ("ugos", "ugos"),
            ("terramaster", "tos"),
        ] {
            if name.starts_with(prefix) {
                return Some(family);
            }
        }
    }
    system_family(&metrics.os, id, metrics.os_id_like.as_deref())
}

fn system_family(
    kernel: &str,
    distribution: Option<&str>,
    related: Option<&str>,
) -> Option<&'static str> {
    let kernel = kernel.split_whitespace().next()?.to_ascii_lowercase();
    match kernel.as_str() {
        "linux" => Some(
            distribution
                .and_then(distribution_family)
                .or_else(|| related?.split_whitespace().find_map(distribution_family))
                .unwrap_or("linux"),
        ),
        "darwin" => Some("macos"),
        "freebsd" => Some("freebsd"),
        "openbsd" => Some("openbsd"),
        "netbsd" => Some("netbsd"),
        "dragonfly" => Some("bsd"),
        "windows" => Some("windows"),
        _ if ["mingw", "msys", "cygwin"]
            .iter()
            .any(|prefix| kernel.starts_with(prefix)) =>
        {
            Some("windows")
        }
        _ => None,
    }
}

type SystemDetected = Box<dyn Fn(&Host, &str, &str, &mut App)>;

pub(crate) enum ProcessAction {
    Reconnect,
    MonitorPid(EntityId, u32, Option<u64>),
    List,
    Files(EntityId, String),
    DiskFile(EntityId, String, bool),
    TerminalDir(EntityId, String),
    SortByCpu(bool),
    Detail(crate::workspace::ProcessInfo, Option<EntityId>),
}

type OpenProcesses = Box<dyn Fn(ProcessAction, &mut Window, &mut App)>;

struct MountColumnDrag;

#[derive(Clone, PartialEq)]
enum Selection {
    Gpu,
    System,
    Network(String),
    Disk(String),
    Process(u32, String),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sampling {
    Paused,
    Summary,
    Full,
}

pub struct MonitorPanel {
    gpu: gpu::Sampler,
    pub(crate) sampling: Sampling,
    next_sample: Option<Task<()>>,
    session: Option<u64>,
    mounts_at: Option<Instant>,
    selection: Option<Selection>,
    selected_process: Option<crate::workspace::ProcessInfo>,
    pub(crate) connecting: bool,
    selection_focus: FocusHandle,
    probe_busy: std::rc::Rc<std::cell::Cell<u64>>,
    pub(crate) sidebar_width: f32,
    mount_path_fraction: f32,
    open_processes: Option<OpenProcesses>,
    system_detected: Option<SystemDetected>,
    try_windows_version: bool,
    host: Option<Host>,
    terminal: Option<Entity<Terminal>>,
    mount_task: Option<Task<()>>,
    metrics: Option<SystemMetrics>,
    frozen_rank: Option<Vec<(u32, String)>>,
    process_sort: ProcessSort,
    process_generation: Option<u64>,
    error: Option<String>,
    request: u64,
    trends: detail::Trends,
    last_network: HashMap<String, (Instant, u64, u64)>,
    network_history: HashMap<String, VecDeque<NetworkSample>>,
    resource_history: VecDeque<[Option<f32>; 2]>,
    cpu_history: VecDeque<Option<f32>>,
    cpu_stream: Option<Task<()>>,
    cpu_updated: Option<Instant>,
    interface_select: Option<Entity<SelectState<Vec<String>>>>,
    interface_subscription: Option<Subscription>,
    interface_trigger_focus: Option<FocusHandle>,
    interface_names: Vec<String>,
}

impl MonitorPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            gpu: Default::default(),
            selection: None,
            selected_process: None,
            connecting: false,
            selection_focus: cx.focus_handle(),
            probe_busy: Default::default(),
            open_processes: None,
            system_detected: None,
            try_windows_version: true,
            host: None,
            terminal: None,
            sampling: Sampling::Full,
            next_sample: None,
            session: None,
            mounts_at: None,
            mount_task: None,
            metrics: None,
            sidebar_width: 270.,
            frozen_rank: None,
            process_sort: ProcessSort::default(),
            process_generation: None,
            error: None,
            request: 0,
            trends: Default::default(),
            last_network: HashMap::new(),
            network_history: HashMap::new(),
            resource_history: VecDeque::new(),
            cpu_history: VecDeque::new(),
            cpu_stream: None,
            cpu_updated: None,
            mount_path_fraction: 0.23,
            interface_select: None,
            interface_subscription: None,
            interface_trigger_focus: None,
            interface_names: Vec::new(),
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_monitor_output_for_layout_test(&mut self, output: &str, cx: &mut Context<Self>) {
        if let Ok(metrics) = parse_metrics(output) {
            self.process_generation = self
                .terminal
                .as_ref()
                .map(|t| t.read(cx).session_generation());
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
            self.trends.rtt.push(metrics.latency);
            self.record_cpu(metrics.cpu);
            self.record_resource_sample(&metrics);
            self.report_metrics_system(&metrics, cx);
            self.metrics = Some(metrics);
        }
        self.error = None;
        cx.notify();
    }

    pub(crate) fn set_open_processes(
        &mut self,
        cpu: bool,
        open: impl Fn(ProcessAction, &mut Window, &mut App) + 'static,
    ) {
        self.process_sort = if cpu {
            ProcessSort::Cpu
        } else {
            ProcessSort::Auto
        };
        self.open_processes = Some(Box::new(open));
    }

    pub(crate) fn set_system_detected(
        &mut self,
        handler: impl Fn(&Host, &str, &str, &mut App) + 'static,
    ) {
        self.system_detected = Some(Box::new(handler));
    }

    fn report_system(&self, family: &str, label: &str, cx: &mut App) {
        if let (Some(host), Some(detected)) = (&self.host, &self.system_detected) {
            detected(host, family, label, cx);
        }
    }

    fn report_metrics_system(&self, metrics: &SystemMetrics, cx: &mut App) {
        if let Some(family) = detected_family(metrics) {
            self.report_system(
                family,
                metrics.os_name.as_deref().unwrap_or(&metrics.os),
                cx,
            );
        }
    }

    pub(crate) fn session_status(&self, host: &Host, cx: &App) -> AnyElement {
        let metrics = self.metrics.as_ref().filter(|_| {
            self.host
                .as_ref()
                .is_some_and(|active| active.id == host.id)
        });
        let os = metrics
            .map(|m| m.os_name.as_deref().unwrap_or(&m.os))
            .unwrap_or("—");
        let arch = metrics.and_then(|m| m.arch.as_deref()).unwrap_or("—");
        let latency = metrics
            .and_then(|m| m.latency)
            .map_or_else(|| "—".to_owned(), |ms| format!("{ms:.0} ms"));
        let info = metrics
            .map(|m| SystemInfo::new(m, &host.address, &rust_i18n::locale()).with_icon(Some(host)));
        // Compress the gaps first, then the OS label, keeping the other values readable.
        let divider = || {
            h_flex()
                .w(px(25.))
                .min_w(px(7.))
                .flex_shrink(1000.)
                .justify_center()
                .child(
                    div()
                        .flex_none()
                        .w(px(1.))
                        .h(px(12.))
                        .bg(visual::divider(cx)),
                )
        };
        let copy = |id: &'static str, value: &str| {
            let text = value.to_owned();
            let hint = text.clone();
            div()
                .id(id)
                .test_support()
                .aria_value(text.clone())
                .min_w_0()
                .truncate()
                .child(text.clone())
                .when(value != "—" && !value.is_empty(), |item| {
                    item.cursor_pointer()
                        .hover(|el| el.text_color(cx.theme().foreground))
                        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(hint.clone())).into())
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            window.push_notification(Notification::success(t!("Copied.")), cx);
                        })
                })
        };
        visual::status_bar(cx)
            .id("session-status")
            .test_support()
            .justify_center()
            .px_3()
            .overflow_hidden()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(copy("status-address", &host.address))
            .child(divider())
            .child(
                div()
                    .id("status-os")
                    .test_support()
                    .aria_value(os.to_owned())
                    .min_w_0()
                    .flex_shrink(12.)
                    .truncate()
                    .child(os.to_owned())
                    .when_some(info, |item, info| {
                        item.cursor_pointer()
                            .hover(|el| el.text_color(cx.theme().foreground))
                            .tooltip(|_, cx| {
                                cx.new(|_| Tooltip::new(t!("System information").into_owned()))
                                    .into()
                            })
                            .on_click(move |_, window, cx| info.clone().open(window, cx))
                    }),
            )
            .child(divider())
            .child(copy("status-arch", arch))
            .child(divider())
            .child(copy("status-user", &host.username))
            .child(divider())
            .child(
                h_flex()
                    .id("status-latency")
                    .test_support()
                    .flex_none()
                    .w(px(18.) + cx.theme().font_size * 3.25)
                    .gap_1()
                    .items_center()
                    .child(
                        Icon::new(IconName::Activity)
                            .size(px(13.))
                            .text_color(visual::purple_icon(cx)),
                    )
                    .child(latency),
            )
            .into_any_element()
    }

    pub(crate) fn refresh_icon(&mut self, panel: &crate::host_panel::HostPanel) {
        if let Some(host) = &mut self.host
            && let Some(saved) = panel.saved_host(&host.id)
        {
            host.icon_override.clone_from(&saved.icon_override);
        }
    }

    pub(crate) fn set_sampling(&mut self, mode: Sampling, cx: &mut Context<Self>) {
        if self.sampling == mode {
            return;
        }
        self.sampling = mode;
        self.request += 1;
        self.next_sample = None;
        self.mount_task = None;
        self.cpu_stream = None;
        self.cpu_updated = None;
        self.last_network.clear();
        self.mounts_at = None;
        self.queue_sample(Duration::from_millis(150), cx);
    }

    fn queue_sample(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.sampling == Sampling::Paused || self.terminal.is_none() {
            return;
        }
        let request = self.request;
        let timer = cx.background_executor().timer(delay);
        self.next_sample = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.request == request
                    && let Some(terminal) = this.terminal.clone()
                {
                    this.refresh(&terminal, cx);
                }
            });
        }));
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
        let session = terminal.as_ref().map(|t| t.read(cx).session_generation());
        if !host_changed && !terminal_changed && self.session == session {
            return;
        }
        self.request += 1;
        self.session = session;
        self.next_sample = None;
        self.mounts_at = None;
        self.host = host;
        self.terminal = terminal;
        self.try_windows_version = true;
        self.mount_task = None;
        self.gpu = Default::default();
        self.frozen_rank = None;
        self.metrics = None;
        self.process_generation = None;
        self.error = None;
        self.last_network.clear();
        self.trends = Default::default();
        self.selection = None;
        self.selected_process = None;
        self.probe_busy = Default::default();
        self.network_history.clear();
        self.resource_history.clear();
        self.cpu_history.clear();
        self.cpu_updated = None;
        self.cpu_stream = None;
        self.interface_select = None;
        self.interface_subscription = None;
        self.interface_trigger_focus = None;
        self.interface_names.clear();
        self.queue_sample(Duration::from_millis(150), cx);
        cx.notify();
    }

    fn record_cpu(&mut self, cpu: Option<f32>) {
        self.trends.cpu.push(cpu);
        self.cpu_history.push_back(cpu);
        if self.cpu_history.len() > 40 {
            self.cpu_history.pop_front();
        }
    }

    fn start_cpu_stream(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(writer) = self
            .terminal
            .as_ref()
            .and_then(|t| t.read(cx).session_writer())
        else {
            return;
        };
        let Ok(mut stream) = writer.stream_stdout(CPU_STREAM.to_owned()) else {
            return;
        };
        self.cpu_stream = Some(cx.spawn(async move |this, cx| {
            let mut sampler = CpuSampler::default();
            while let Some(Ok(chunk)) = stream.recv().await {
                let Some(cpu) = sampler.feed(&chunk) else {
                    continue;
                };
                let active = this.update(cx, |this, cx| {
                    if this
                        .terminal
                        .as_ref()
                        .is_none_or(|t| t.read(cx).session_generation() != generation)
                    {
                        return false;
                    }
                    if let Some(metrics) = &mut this.metrics {
                        metrics.cpu = Some(cpu);
                        this.cpu_updated = Some(Instant::now());
                        this.record_cpu(Some(cpu));
                        cx.notify();
                    }
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn record_resource_sample(&mut self, metrics: &SystemMetrics) {
        let usage = |value: Option<(u64, u64)>| {
            value
                .filter(|(_, total)| *total > 0)
                .map(|(used, total)| percentage(used, total))
        };
        self.trends
            .ram
            .push([usage(metrics.memory), usage(metrics.swap)]);
        self.resource_history
            .push_back([usage(metrics.memory), usage(metrics.swap)]);
        if self.resource_history.len() > 40 {
            self.resource_history.pop_front();
        }
    }

    pub(crate) fn process_samples(
        &self,
        terminal: EntityId,
        generation: u64,
    ) -> HashMap<(u32, u64), (f32, u64, Pressure)> {
        if self.terminal.as_ref().map(Entity::entity_id) != Some(terminal)
            || self.process_generation != Some(generation)
        {
            return HashMap::new();
        }
        self.metrics
            .iter()
            .flat_map(|metrics| &metrics.processes)
            .filter_map(|process| {
                let counter = process.counter?;
                Some((
                    (counter.pid, counter.start),
                    (process.cpu, process.memory, process.pressure),
                ))
            })
            .collect()
    }

    pub(crate) fn process_summary(&self) -> (Option<f32>, Option<f32>) {
        let Some(metrics) = &self.metrics else {
            return (None, None);
        };
        (
            metrics.cpu,
            metrics
                .memory
                .filter(|(_, total)| *total > 0)
                .map(|(used, total)| percentage(used, total)),
        )
    }

    pub(crate) fn render_process_overview(&self, cx: &App) -> impl IntoElement {
        let metrics = self.metrics.as_ref();
        let quantity = |bytes: u64| {
            let compact = format_bytes_compact(bytes);
            let magnitude =
                compact.trim_end_matches(|character: char| character.is_ascii_alphabetic());
            let unit = &compact[magnitude.len()..];
            (magnitude.to_owned(), unit.to_owned())
        };
        let memory = |value: Option<(u64, u64)>| {
            value.map(|(used, total)| {
                let (magnitude, unit) = quantity(used);
                (
                    magnitude,
                    format!("{unit} / {}", format_bytes_compact(total)),
                )
            })
        };
        let interface = self
            .interface_select
            .as_ref()
            .and_then(|select| select.read(cx).selected_value())
            .or_else(|| {
                metrics.and_then(|metrics| metrics.interfaces.first().map(|nic| &nic.name))
            });
        let network: Vec<u64> = interface
            .and_then(|name| self.network_history.get(name))
            .into_iter()
            .flatten()
            .map(|sample| sample.down.saturating_add(sample.up))
            .collect();
        let network_max = network.iter().copied().max().unwrap_or(1).max(1);
        let history = |index: usize| {
            self.resource_history
                .iter()
                .map(|sample| sample[index])
                .collect::<Vec<_>>()
        };
        let cards = [
            (
                t!("CPU"),
                metrics
                    .and_then(|m| m.cpu)
                    .map(|value| (format!("{value:.0}"), "%".into())),
                visual::icon(cx),
                self.cpu_history.iter().copied().collect(),
            ),
            (
                t!("Memory"),
                memory(metrics.and_then(|m| m.memory)),
                visual::usage_amber_meter(),
                history(0),
            ),
            (
                t!("Swap"),
                memory(metrics.and_then(|m| m.swap)),
                cx.theme().muted_foreground,
                history(1),
            ),
            (
                t!("Network"),
                network.last().map(|value| {
                    let (magnitude, unit) = quantity(*value);
                    (magnitude, format!("{unit}/s"))
                }),
                visual::success_icon(cx),
                network
                    .into_iter()
                    .map(|value| Some(value as f32 * 100. / network_max as f32))
                    .collect(),
            ),
        ];

        h_flex()
            .id("process-resource-overview")
            .test_support()
            .flex_none()
            .mx_2()
            .my_2()
            .rounded_md()
            .border_1()
            .border_color(visual::divider(cx))
            .bg(visual::surface(cx))
            .overflow_hidden()
            .children(cards.into_iter().enumerate().map(
                |(index, (label, value, color, series))| {
                    let (number, detail) = value.unwrap_or_else(|| ("—".into(), String::new()));
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .when(index > 0, |card| {
                            card.border_l_1().border_color(visual::divider(cx))
                        })
                        .child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(div().size(px(5.)).flex_none().rounded_full().bg(color))
                                .child(div().min_w_0().truncate().child(label)),
                        )
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_1()
                                .overflow_hidden()
                                .child(div().text_size(px(21.)).truncate().child(number))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_xs()
                                        .truncate()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(detail),
                                ),
                        )
                        .child(
                            gpui_kit::canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    let step = bounds.size.width / 39.;
                                    let mut path = gpui_kit::PathBuilder::stroke(px(1.25));
                                    let mut previous = None;
                                    for (index, value) in series.iter().enumerate() {
                                        let Some(value) = value.filter(|value| value.is_finite())
                                        else {
                                            previous = None;
                                            continue;
                                        };
                                        let x = bounds.right()
                                            - px(1.)
                                            - step * (series.len() - 1 - index) as f32;
                                        let y = bounds.bottom()
                                            - px(1.)
                                            - (bounds.size.height - px(2.))
                                                * (value.clamp(0., 100.) / 100.);
                                        let position = gpui_kit::point(x.max(bounds.left()), y);
                                        if previous.is_some() {
                                            path.line_to(position);
                                        } else {
                                            path.move_to(position);
                                        }
                                        previous = Some(position);
                                    }
                                    if let Ok(path) = path.build() {
                                        window.paint_path(path, color);
                                    }
                                },
                            )
                            .w_full()
                            .h(px(19.)),
                        )
                },
            ))
    }

    fn record_network_sample(&mut self, name: String, sample: NetworkSample) {
        self.trends
            .net
            .entry(name.clone())
            .or_default()
            .push(sample);
        let history = self.network_history.entry(name).or_default();
        history.push_back(sample);
        while history.len() > 40 {
            history.pop_front();
        }
    }

    // A stalled NAS mount must not block CPU, memory, process or network samples.
    fn refresh_mounts(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.mount_task.is_some()
            || self
                .mounts_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        let Some(terminal) = self.terminal.clone() else {
            return;
        };
        let Some(reply) = terminal.read(cx).exec(MOUNT_COMMAND.to_owned()) else {
            return;
        };
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        self.mount_task = Some(cx.spawn(async move |this, cx| {
            let mounts=tokio::select!{
                result=reply=>result.ok().and_then(Result::ok).map(|text|parse_mounts(&text)).unwrap_or_default(),
                _=timer=>Vec::new(),
            };
            let _ = this.update(cx, |this, cx| {
                this.mount_task = None;
                if !mounts.is_empty()
                    && this.terminal.as_ref() == Some(&terminal)
                    && terminal.read(cx).session_generation() == generation
                    && let Some(metrics) = this.metrics.as_mut()
                {
                    metrics.mounts = mounts;
                    this.mounts_at = Some(Instant::now());
                    cx.notify();
                }
            });
        }));
    }

    fn refresh(&mut self, terminal: &Entity<Terminal>, cx: &mut Context<Self>) {
        self.request += 1;
        let request = self.request;
        if !terminal.read(cx).is_connected() {
            self.error =
                Some(t!("System monitoring is unavailable for this session.").into_owned());
            cx.notify();
            return;
        }
        self.poll_gpu(terminal, cx);
        let generation = terminal.read(cx).session_generation();
        let source = terminal.downgrade();
        let probe_epoch = self.probe_busy.get();
        let latency_started = Instant::now();
        let latency_receiver =
            terminal.update(cx, |terminal, _| terminal.exec(LATENCY_COMMAND.to_string()));
        let latency_timer = cx.background_executor().timer(Duration::from_secs(2));
        // The collapsed sidebar only needs host identity and round-trip latency.
        if self.sampling == Sampling::Summary && self.metrics.is_some() {
            cx.spawn(async move |this, cx| {
                let latency = match latency_receiver {
                    Some(rx) => measure_latency(rx, latency_started, latency_timer).await,
                    None => None,
                };
                let _ = this.update(cx, |this, cx| {
                    if this.request != request
                        || source.upgrade().is_none_or(|t| {
                            t.read(cx).session_generation() != generation
                                || !t.read(cx).is_connected()
                        })
                    {
                        return;
                    }
                    if probe_epoch % 2 == 0
                        && this.probe_busy.get() == probe_epoch
                        && let Some(metrics) = &mut this.metrics
                    {
                        metrics.latency = latency;
                        cx.notify();
                    }
                    this.queue_sample(Duration::from_secs(5), cx);
                });
            })
            .detach();
            return;
        }
        let Some(receiver) =
            terminal.update(cx, |terminal, _| terminal.exec(MONITOR_COMMAND.to_string()))
        else {
            self.error =
                Some(t!("System monitoring is unavailable for this session.").into_owned());
            self.queue_sample(Duration::from_secs(5), cx);
            cx.notify();
            return;
        };
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |this, cx| {
            let latency = if let Some(receiver) = latency_receiver {
                measure_latency(receiver, latency_started, latency_timer).await
            } else {
                None
            };
            let result = await_monitor_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request
                    || source.upgrade().is_none_or(|t| {
                        t.read(cx).session_generation() != generation || !t.read(cx).is_connected()
                    })
                {
                    return;
                }
                match result {
                    Ok(mut metrics) => {
                        this.try_windows_version = false;
                        if probe_epoch % 2 == 0 && this.probe_busy.get() == probe_epoch {
                            metrics.latency = latency.or(metrics.latency);
                            this.trends.rtt.push(metrics.latency);
                        } else {
                            metrics.latency = this.metrics.as_ref().and_then(|m| m.latency);
                        }
                        let now = Instant::now();
                        let mut next_last_network = HashMap::new();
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
                        this.trends
                            .net
                            .retain(|name, _| next_last_network.contains_key(name));
                        this.network_history.retain(|name, _| {
                            metrics.interfaces.iter().any(|item| &item.name == name)
                        });
                        this.last_network = next_last_network;
                        let previous = (this.process_generation == Some(generation))
                            .then_some(this.metrics.as_ref())
                            .flatten();
                        update_process_activity(&mut metrics, previous);
                        let live = this.process_generation == Some(generation)
                            && this
                                .cpu_updated
                                .is_some_and(|at| at.elapsed() < Duration::from_secs(3));
                        if live {
                            metrics.cpu = this.metrics.as_ref().and_then(|m| m.cpu);
                        } else {
                            this.cpu_updated = None;
                            this.cpu_stream = None;
                            this.record_cpu(metrics.cpu);
                            if this.sampling == Sampling::Full && metrics.os.starts_with("Linux") {
                                this.start_cpu_stream(generation, cx);
                            }
                        }
                        if this.process_generation != Some(generation)
                            || metrics.processes.is_empty()
                        {
                            this.frozen_rank = None;
                        }
                        this.process_generation = Some(generation);
                        this.record_resource_sample(&metrics);
                        this.report_metrics_system(&metrics, cx);
                        if let Some(old) = this.metrics.as_mut() {
                            metrics.mounts = std::mem::take(&mut old.mounts);
                        }
                        this.metrics = Some(metrics);
                        if this.sampling == Sampling::Full {
                            this.refresh_mounts(generation, cx);
                        }
                        this.error = None;
                    }
                    Err(err) => {
                        if std::mem::take(&mut this.try_windows_version)
                            && let Some(terminal) = &this.terminal
                            && let Some(version) =
                                terminal.read(cx).exec("cmd.exe /d /c ver".into())
                        {
                            let timeout = cx.background_executor().timer(Duration::from_secs(3));
                            cx.spawn(async move |this, cx| {
                                let version = tokio::select! {
                                    result = version => result.ok().and_then(Result::ok),
                                    _ = timeout => None,
                                };
                                let Some(version) = version else { return };
                                if let Some(label) = version
                                    .lines()
                                    .map(str::trim)
                                    .find(|line| line.starts_with("Microsoft Windows ["))
                                {
                                    let _ = this.update(cx, |this, cx| {
                                        if this.request == request {
                                            this.report_system("windows", label, cx);
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                        this.process_generation = None;
                        let message = format!("{err:#}");
                        let lower = message.to_ascii_lowercase();
                        this.error = Some(
                            if lower.contains("permission denied")
                                || lower.contains("operation not permitted")
                            {
                                detail::tr(
                                    "无权读取部分系统指标，正在重试",
                                    "Access denied for system metrics. Retrying…",
                                )
                                .into()
                            } else if lower.contains("command not found")
                                || lower.contains("status 127")
                            {
                                detail::tr(
                                    "缺少监控命令，部分指标不可用",
                                    "Monitoring command missing. Some metrics are unavailable.",
                                )
                                .into()
                            } else if message.contains("timed out") {
                                t!("Monitoring timed out. Retrying automatically…").into_owned()
                            } else {
                                message
                            },
                        );
                    }
                }
                cx.notify();
                this.queue_sample(Duration::from_secs(5), cx);
            });
        })
        .detach();
    }

    const SYSTEM_INFO_ICON: &'static [u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round">
        <rect x="1" y="1.5" width="14" height="10.5" rx="1.6"/>
        <path d="M8 12v2.5M5 14.5h6M8 7v2.5"/>
        <circle cx="8" cy="4.4" r=".9" fill="currentColor" stroke="none"/>
    </svg>"#;

    fn pick(&mut self, item: Selection, count: usize, w: &mut Window, cx: &mut Context<Self>) {
        let same = self.selection.as_ref() == Some(&item);
        self.selection = Some(item);
        w.focus(&self.selection_focus, cx);
        cx.stop_propagation();
        cx.notify();
        if same && count == 2 {
            self.open_selected(w, cx);
        }
    }
    fn open_selected(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &self.metrics else { return };
        match &self.selection {
            Some(Selection::Gpu) => self.open_gpu(w, cx),
            Some(Selection::System) => self.show_detail(detail::Page::System, w, cx),
            Some(Selection::Network(n)) if m.interfaces.iter().any(|i| i.name == *n) => {
                self.show_detail(detail::Page::Network(n.clone()), w, cx)
            }
            Some(Selection::Disk(p)) => {
                if let Some(x) = m.mounts.iter().find(|x| x.path == *p) {
                    self.show_detail(detail::Page::Storage(Some(x.clone())), w, cx)
                }
            }
            Some(Selection::Process(pid, start)) => {
                if let Some(proc) = &self.selected_process
                    && m.processes.iter().any(|p| {
                        p.counter
                            .map(|c| (c.pid, c.start.to_string()))
                            .or_else(|| p.ps_identity.clone())
                            .as_ref()
                            == Some(&(*pid, start.clone()))
                    })
                {
                    self.process_action(
                        ProcessAction::Detail(
                            proc.clone(),
                            self.terminal.as_ref().map(Entity::entity_id),
                        ),
                        w,
                        cx,
                    );
                }
            }
            _ => {}
        }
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

        let host = self.host.clone();
        let address = host
            .as_ref()
            .map(|host| host.address.clone())
            .unwrap_or_default();
        let copy_address = address.clone();
        let copied = window
            .use_keyed_state("monitor-ip-confirmation", cx, |_, _| {
                visual::Confirmation::default()
            })
            .read(cx)
            .clone();
        let system_info = self.metrics.as_ref().map(|metrics| {
            SystemInfo::new(metrics, &address, &rust_i18n::locale()).with_icon(host.as_ref())
        });
        let show_system_info = system_info.clone();
        v_flex()
            .id("system-monitor")
            .track_focus(&self.selection_focus)
            .on_click(cx.listener(|this, _, _, cx| {
                this.selection = None;
                cx.notify()
            }))
            .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, w, cx| {
                if event.keystroke.key == "enter" && this.selection.is_some() {
                    this.open_selected(w, cx);
                    cx.stop_propagation();
                }
            }))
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
                        h_flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("IP"),
                            )
                            .when(!address.is_empty(), |row| {
                                row.child(
                                    div()
                                        .id("monitor-ip-address")
                                        .test_support()
                                        .aria_value(address.clone())
                                        .min_w_0()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(visual::selected(cx))
                                        .font(font(cx.theme().mono_font_family.clone()))
                                        .text_color(cx.theme().foreground)
                                        .truncate()
                                        .child(address.clone()),
                                )
                            }),
                    )
                    .child(
                        Button::new("copy-monitor-ip")
                            .auxiliary_tool()
                            .xsmall()
                            .icon(copied.icon())
                            .tooltip(t!("Copy host address"))
                            .disabled(address.is_empty())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_address.clone(),
                                ));
                                copied.show(window, cx);
                            })),
                    )
                    .child(
                        Button::new("show-system-info")
                            .auxiliary_tool()
                            // Button scales its icon to 75% of the explicit size (18px).
                            .with_size(px(24.))
                            .icon(Icon::default().data(Self::SYSTEM_INFO_ICON))
                            .accessibility_label(t!("System information"))
                            .tooltip(t!("System information"))
                            .disabled(system_info.is_none())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                let Some(info) = show_system_info.clone() else {
                                    return;
                                };
                                info.open(window, cx);
                            })),
                    ),
            )
            .map(|panel| {
                use detail::tr;
                if self.connecting {
                    return panel.child(div().text_sm().child(tr("正在连接主机…", "Connecting…")));
                }
                if self.host.is_some()
                    && self
                        .terminal
                        .as_ref()
                        .is_none_or(|t| !t.read(cx).is_connected())
                    && self.metrics.is_none()
                {
                    return panel.child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().child(tr("SSH 已断开", "SSH disconnected")))
                            .child(
                                Button::new("monitor-reconnect")
                                    .small()
                                    .outline()
                                    .label(t!("Reconnect"))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.process_action(ProcessAction::Reconnect, w, cx)
                                    })),
                            ),
                    );
                }
                let age = self.metrics.as_ref().map(|m| m.sampled_at.elapsed());
                let stale = age.is_some_and(|a| a.as_secs() >= 30);
                let mut panel = panel;
                if self.error.is_some() || stale {
                    let mut warning = self
                        .error
                        .clone()
                        .unwrap_or_else(|| tr("监控数据已过期", "Metrics are stale").into());
                    if let Some(age) = age {
                        let time =
                            chrono::Local::now() - chrono::Duration::seconds(age.as_secs() as i64);
                        warning.push_str(&format!(
                            " · {} {}",
                            tr("上次更新", "Last update"),
                            time.format("%H:%M:%S")
                        ));
                    }
                    panel = panel.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(warning),
                    );
                }
                if let Some(m) = &self.metrics {
                    panel.children(self.render_metrics(
                        m,
                        window.viewport_size().height < px(700.),
                        cx,
                    ))
                } else if self.error.is_some() {
                    panel
                } else {
                    panel.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.terminal.is_some() {
                                t!("Collecting system metrics…")
                            } else {
                                t!("Connect a terminal to view system metrics.")
                            }),
                    )
                }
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
            self.interface_trigger_focus = None;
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
            let select = crate::dialog_input::new_select(window, cx, |window, cx| {
                SelectState::new(
                    names.to_vec(),
                    Some(IndexPath::new(selected_index)),
                    window,
                    cx,
                )
            });
            self.interface_subscription =
                Some(
                    cx.subscribe_in(&select, window, |_, select, event, window, cx| {
                        if matches!(event, SelectEvent::Confirm(_)) {
                            let focus = select.read(cx).focus_handle(cx);
                            if focus.is_focused(window) {
                                window.blur(cx);
                            }
                            cx.notify();
                        }
                    }),
                );
            self.interface_trigger_focus = Some(select.read(cx).focus_handle(cx));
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

    fn system_summary(metrics: &SystemMetrics, cx: &App) -> impl IntoElement {
        let os = metrics.os_name.as_ref().unwrap_or(&metrics.os).clone();
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .child(
                div()
                    .id("monitor-os")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .child(os.clone())
                    .tooltip(move |_, cx| cx.new(|_| Tooltip::new(os.clone())).into()),
            )
            .when_some(metrics.arch.clone(), |row, arch| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(1.))
                        .h(px(12.))
                        .bg(visual::divider(cx)),
                )
                .child(
                    div()
                        .id("monitor-arch")
                        .test_support()
                        .flex_none()
                        .child(arch),
                )
            })
    }

    fn render_metrics(
        &self,
        metrics: &SystemMetrics,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut resources = vec![
            v_flex()
                .gap_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(Self::system_summary(metrics, cx))
                .child(t!(
                    "Uptime: {value}",
                    value = format_uptime(metrics.uptime, &rust_i18n::locale())
                ))
                .child(t!(
                    "Load: {one}, {two}, {three}",
                    one = format!("{:.2}", metrics.load[0]),
                    two = format!("{:.2}", metrics.load[1]),
                    three = format!("{:.2}", metrics.load[2])
                ))
                .into_any_element(),
        ];
        if let Some(cpu) = metrics.cpu {
            resources.push(usage_alert(
                UsageResource::Cpu,
                cpu,
                None,
                diagnostics::sustained(
                    self.trends
                        .cpu
                        .recent(Instant::now(), 30)
                        .map(|(a, v)| (a, *v)),
                    90.,
                ),
                cx,
            ));
        }
        if let Some((used, total)) = metrics.memory {
            resources.push(usage_alert(
                UsageResource::Memory,
                percentage(used, total),
                Some((used, total)),
                diagnostics::sustained(
                    self.trends
                        .ram
                        .recent(Instant::now(), 30)
                        .map(|(a, v)| (a, v[0])),
                    90.,
                ),
                cx,
            ));
        }
        if let Some((used, total)) = metrics.swap {
            resources.push(render_usage(
                UsageResource::Swap,
                percentage(used, total),
                Some((used, total)),
                cx,
            ));
        }
        let mut children = vec![
            v_flex()
                .id("monitor-resource-card")
                .cursor_pointer()
                .on_click(cx.listener(|this, e: &gpui_kit::ClickEvent, w, cx| {
                    this.pick(Selection::System, e.click_count() as usize, w, cx)
                }))
                .test_support()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(visual::surface(cx))
                .when(self.selection == Some(Selection::System), |v| {
                    v.bg(visual::selected(cx))
                })
                .when(self.selection != Some(Selection::System), |v| {
                    v.hover(|x| x.bg(visual::hover(cx)))
                })
                .tooltip(|_, cx| {
                    cx.new(|_| Tooltip::new(detail::tr("双击查看详情", "Double-click for details")))
                        .into()
                })
                .children(resources)
                .into_any_element(),
        ];
        if let Some(card) = self.gpu_card(cx) {
            children.push(card)
        }
        if !metrics.processes.is_empty() {
            let key = |p: &MonitorProcess| {
                p.counter
                    .map(|c| (c.pid, c.start.to_string()))
                    .or_else(|| p.ps_identity.clone())
            };
            let mut ranked = rank_processes(&metrics.processes, self.process_sort);
            if compact && ranked.len() > 2 {
                if self.process_sort == ProcessSort::Auto {
                    ranked.sort_by_key(|p| std::cmp::Reverse(p.pressure.level()));
                }
                ranked.truncate(2);
            }
            let slots = ranked.iter().map(|p| key(p)).collect::<Option<Vec<_>>>();
            let rows: Vec<_> = match &self.frozen_rank {
                Some(ids) => ids
                    .iter()
                    .map(|id| {
                        metrics
                            .processes
                            .iter()
                            .find(|p| key(p).as_ref() == Some(id))
                    })
                    .collect(),
                None => ranked.into_iter().map(Some).collect(),
            };
            let show_user = self.sidebar_width >= 248.;
            let user_width = px(((self.sidebar_width - 180.) * 0.42).clamp(48., 112.));
            children.push(
                v_flex()
                    .id("monitor-process-card")
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        this.frozen_rank = if *over { slots.clone() } else { None };
                        cx.notify()
                    }))
                    .test_support()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .child(
                        h_flex()
                            .id("monitor-process-header")
                            .test_support()
                            .gap_1()
                            .px_1p5()
                            .py_1()
                            .rounded_sm()
                            .bg(visual::icon(cx).opacity(0.10))
                            .text_xs()
                            .text_color(visual::icon(cx))
                            .child(
                                Button::new("monitor-open-processes")
                                    .ghost()
                                    .xsmall()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .px_0()
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .text_left()
                                            .text_ellipsis()
                                            .child(t!("Processes")),
                                    )
                                    .tooltip(t!("Open process list"))
                                    .accessibility_label(t!("Open process list"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.process_action(ProcessAction::List, window, cx);
                                    })),
                            )
                            .when(show_user, |row| {
                                row.child(
                                    div().flex_none().w(user_width).truncate().child(t!("User")),
                                )
                            })
                            .child(self.process_sort_button(ProcessSort::Memory, cx))
                            .child(self.process_sort_button(ProcessSort::Cpu, cx)),
                    )
                    .children(rows.into_iter().enumerate().map(|(index, process)| {
                        let Some(process) = process else {
                            return div().px_1p5().text_xs().child("—").into_any_element();
                        };
                        let spike = process.activity;
                        let memory_spike = spike.is_some_and(|spike| spike.memory_gain > 0);
                        let cpu_spike = spike.is_some_and(|spike| spike.cpu_gain > 0.);
                        let detail = spike.map(|spike| {
                            let mut metrics = Vec::new();
                            if cpu_spike {
                                metrics.push(
                                    t!(
                                        "CPU rose by {change} percentage points",
                                        change = format!("{:.0}", spike.cpu_gain)
                                    )
                                    .into_owned(),
                                );
                            }
                            if memory_spike {
                                metrics.push(
                                    t!(
                                        "Memory grew by {change}",
                                        change = format_bytes(spike.memory_gain)
                                    )
                                    .into_owned(),
                                );
                            }
                            metrics.join(" · ")
                        });
                        let memory = format_bytes_compact(process.memory);
                        let mut info = format!("{} · {}", process.name, process.user);
                        if let Some(hint) = process.pressure.hint() {
                            info.push_str(&format!(" · {hint}"));
                        }
                        let memory_level = memory_level(metrics.memory.map_or(0., |(_, total)| {
                            100. * process.memory as f32 / total.max(1) as f32
                        }));
                        let detail = detail.map(|d| format!("{info} · {d}")).unwrap_or(info);
                        let cpu = if process.cpu.is_finite() {
                            format!("{:.1}%", process.cpu)
                        } else {
                            "—".into()
                        };
                        let identity = process
                            .counter
                            .map(|c| (c.pid, c.start.to_string()))
                            .or_else(|| process.ps_identity.clone());
                        let terminal = self.terminal.as_ref().map(Entity::entity_id);
                        let generation = self.process_generation;
                        let total = metrics.memory.map_or(0, |(_, total)| total);
                        let snapshot =
                            identity.map(|(pid, started)| crate::workspace::ProcessInfo {
                                docker_id: None,
                                pressure: process.pressure,
                                pid,
                                started,
                                user: process.user.clone(),
                                uids: process.uids,
                                memory: process.memory,
                                memory_percent: if total > 0 {
                                    100. * process.memory as f32 / total as f32
                                } else {
                                    0.
                                },
                                cpu: process.cpu,
                                system_name: Some(process.name.clone()),
                                command: String::new(),
                            });
                        h_flex()
                            .id(ElementId::Name(format!("monitor-process-{index}").into()))
                            .test_support()
                            .px_1p5()
                            .gap_1()
                            .text_xs()
                            .when_some(snapshot, |row, snapshot| {
                                let item =
                                    Selection::Process(snapshot.pid, snapshot.started.clone());
                                row.rounded_sm()
                                    .cursor_pointer()
                                    .when(self.selection.as_ref() == Some(&item), |v| {
                                        v.bg(visual::selected(cx))
                                    })
                                    .when(self.selection.as_ref() != Some(&item), |v| {
                                        v.hover(|x| x.bg(visual::hover(cx)))
                                    })
                                    .on_click(cx.listener(
                                        move |this, e: &gpui_kit::ClickEvent, window, cx| {
                                            if this.terminal.as_ref().map(Entity::entity_id)
                                                != terminal
                                                || this.terminal.as_ref().is_some_and(|t| {
                                                    Some(t.read(cx).session_generation())
                                                        != generation
                                                })
                                            {
                                                return;
                                            }
                                            this.selected_process = Some(snapshot.clone());
                                            this.pick(
                                                item.clone(),
                                                e.click_count() as usize,
                                                window,
                                                cx,
                                            );
                                        },
                                    ))
                            })
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    Tooltip::new(format!(
                                        "{} · {}",
                                        detail,
                                        detail::tr("双击查看详情", "Double-click for details")
                                    ))
                                })
                                .into()
                            })
                            .child(
                                div()
                                    .id(("monitor-process-name", index))
                                    .test_support()
                                    .aria_label(process.name.clone())
                                    .flex_1()
                                    .min_w(px(0.))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(process.name.clone()),
                            )
                            .when(show_user, |row| {
                                row.child(
                                    div()
                                        .id(("monitor-process-user", index))
                                        .test_support()
                                        .aria_label(process.user.clone())
                                        .flex_none()
                                        .w(user_width)
                                        .truncate()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(process.user.clone()),
                                )
                            })
                            .child(
                                div()
                                    .id(("monitor-process-memory", index))
                                    .test_support()
                                    .flex_none()
                                    .w(px(PROCESS_MEMORY_COLUMN_WIDTH))
                                    .font(font(cx.theme().mono_font_family.clone()))
                                    .text_right()
                                    .map(|v| mark_resource(v, memory_level, memory_spike, cx))
                                    .child(if memory_spike {
                                        format!("↑ {memory}")
                                    } else {
                                        memory
                                    }),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("process-cpu-{index}").into()))
                                    .test_support()
                                    .flex_none()
                                    .w(px(PROCESS_CPU_COLUMN_WIDTH))
                                    .font(font(cx.theme().mono_font_family.clone()))
                                    .text_right()
                                    .map(|v| {
                                        mark_resource(v, process.pressure.level(), cpu_spike, cx)
                                    })
                                    .child(if cpu_spike { format!("↑ {cpu}") } else { cpu }),
                            )
                            .into_any_element()
                    }))
                    .into_any_element(),
            );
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
            let mut header = h_flex().justify_end();
            let card = v_flex()
                .id("monitor-interface-card")
                .test_support()
                .min_w_0()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(visual::surface(cx))
                .text_xs()
                .text_color(cx.theme().muted_foreground);
            if let Some(select) = &self.interface_select {
                let name = interface.name.clone();
                let trigger_focus = self.interface_trigger_focus.clone();
                header = header.child(
                    div()
                        .on_mouse_down_out(move |_, window, cx| {
                            let Some(focus) = trigger_focus.clone() else {
                                return;
                            };
                            // Outside-click dismissal can first return focus to the trigger.
                            window.defer(cx, move |window, cx| {
                                if focus.is_focused(window) {
                                    window.blur(cx);
                                }
                            });
                        })
                        .id("monitor-interface-select")
                        .test_support()
                        .w(px(88.))
                        .max_w_full()
                        .min_w_0()
                        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(name.clone())).into())
                        .child(Select::new(select).xsmall().placeholder("—")),
                );
            } else {
                header = header.child(
                    div()
                        .min_w_0()
                        .text_right()
                        .truncate()
                        .child(interface.name.clone()),
                );
            }
            let nic = interface.name.clone();
            children.push(
                card.child(header)
                    .child(
                        div()
                            .id("network-trends")
                            .cursor_pointer()
                            .rounded_sm()
                            .when(
                                self.selection == Some(Selection::Network(nic.clone())),
                                |v| v.bg(visual::selected(cx)),
                            )
                            .when(
                                self.selection != Some(Selection::Network(nic.clone())),
                                |v| v.hover(|x| x.bg(visual::hover(cx))),
                            )
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    Tooltip::new(detail::tr(
                                        "双击查看详情",
                                        "Double-click for details",
                                    ))
                                })
                                .into()
                            })
                            .on_click(cx.listener(move |this, e: &gpui_kit::ClickEvent, w, cx| {
                                this.pick(
                                    Selection::Network(nic.clone()),
                                    e.click_count() as usize,
                                    w,
                                    cx,
                                )
                            }))
                            .child(render_network_history(
                                self.network_history.get(&interface.name),
                                metrics.latency,
                                self.probe_busy.get() % 2 == 0
                                    && diagnostics::sustained(
                                        self.trends
                                            .rtt
                                            .recent(Instant::now(), 30)
                                            .map(|(a, v)| (a, *v)),
                                        250.,
                                    ),
                                cx,
                            )),
                    )
                    .into_any_element(),
            );
        }
        if !metrics.mounts.is_empty() {
            children.push(
                v_flex()
                    .id("monitor-mounts")
                    .test_support()
                    .on_click(cx.listener(|this, e: &gpui_kit::ClickEvent, w, cx| {
                        cx.stop_propagation();
                        this.selection = None;
                        cx.notify();
                        if e.click_count() == 2 {
                            this.show_detail(detail::Page::Storage(None), w, cx);
                        }
                    }))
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
                            .id("monitor-mount-columns")
                            .test_support()
                            .items_center()
                            .on_drag_move(cx.listener(
                                |this, drag: &DragMoveEvent<MountColumnDrag>, _, cx| {
                                    let width = drag.bounds.size.width.as_f32();
                                    if width > 0. {
                                        let position =
                                            (drag.event.position.x - drag.bounds.left()).as_f32();
                                        this.mount_path_fraction =
                                            ((position - 4.) / width).clamp(0.12, 0.78);
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(
                                div()
                                    .w(relative(self.mount_path_fraction))
                                    .flex_none()
                                    .truncate()
                                    .child(t!("Path")),
                            )
                            .child(
                                div()
                                    .id("monitor-mount-column-divider")
                                    .test_support()
                                    .flex_none()
                                    .w(px(8.))
                                    .h(px(18.))
                                    .cursor(CursorStyle::ResizeLeftRight)
                                    .on_drag(MountColumnDrag, |_, _, _, cx| cx.new(|_| Empty))
                                    .child(
                                        div().ml(px(3.)).w(px(1.)).h_full().bg(visual::divider(cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_right()
                                    .truncate()
                                    .child(t!("Available / size")),
                            ),
                    )
                    .children(metrics.mounts.iter().enumerate().map(|(index, mount)| {
                        let used =
                            percentage(mount.total.saturating_sub(mount.available), mount.total);
                        let (track, fill, text) =
                            usage_palette(UsageResource::Cpu, cx.theme().is_dark());
                        let storage = mount.clone();
                        let path = mount.path.clone();
                        h_flex()
                            .id(("monitor-mount", index))
                            .when(used >= 90., |r| r.text_color(cx.theme().danger))
                            .cursor_pointer()
                            .rounded_sm()
                            .when(
                                self.selection == Some(Selection::Disk(storage.path.clone())),
                                |v| v.bg(visual::selected(cx)),
                            )
                            .when(
                                self.selection != Some(Selection::Disk(storage.path.clone())),
                                |v| v.hover(|x| x.bg(visual::hover(cx))),
                            )
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    Tooltip::new(detail::tr(
                                        "整个文件系统的容量 · 双击分析目录占用",
                                        "Filesystem capacity · Double-click to analyze directories",
                                    ))
                                })
                                .into()
                            })
                            .on_click(cx.listener(move |this, e: &gpui_kit::ClickEvent, w, cx| {
                                this.pick(
                                    Selection::Disk(storage.path.clone()),
                                    e.click_count() as usize,
                                    w,
                                    cx,
                                )
                            }))
                            .test_support()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .id(("monitor-mount-path", index))
                                    .test_support()
                                    .w(relative(self.mount_path_fraction))
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .tooltip({
                                        let path = path.clone();
                                        move |_, cx| cx.new(|_| Tooltip::new(path.clone())).into()
                                    })
                                    .child(path),
                            )
                            .child(
                                div()
                                    .id(("monitor-mount-usage", index))
                                    .test_support()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h((cx.theme().font_size * 1.125).max(px(18.)))
                                    .rounded(px(1.))
                                    .overflow_hidden()
                                    .bg(rgb(track))
                                    .child(
                                        div()
                                            .w(relative(used / 100.))
                                            .h_full()
                                            .rounded(px(1.))
                                            .bg(Hsla::from(rgb(fill)).opacity(0.65)),
                                    )
                                    .child(
                                        h_flex()
                                            .absolute()
                                            .inset_0()
                                            .items_center()
                                            .justify_end()
                                            .gap_2()
                                            .px_1p5()
                                            .whitespace_nowrap()
                                            .text_color(rgb(text))
                                            .child(
                                                div().min_w_0().text_right().text_ellipsis().child(
                                                    format!(
                                                        "{} / {}",
                                                        format_bytes_compact(mount.available),
                                                        format_bytes_compact(mount.total),
                                                    ),
                                                ),
                                            ),
                                    ),
                            )
                    }))
                    .into_any_element(),
            );
        }
        children
    }

    fn process_action(&self, action: ProcessAction, window: &mut Window, cx: &mut App) {
        if let Some(open) = &self.open_processes {
            open(action, window, cx);
        }
    }

    fn process_sort_button(&self, sort: ProcessSort, cx: &mut Context<Self>) -> Button {
        let (id, label, tooltip, width) = match sort {
            ProcessSort::Auto | ProcessSort::Memory => (
                "monitor-sort-memory",
                t!("Memory"),
                t!("Sort by memory"),
                PROCESS_MEMORY_COLUMN_WIDTH,
            ),
            ProcessSort::Cpu => (
                "monitor-sort-cpu",
                t!("CPU"),
                t!("Sort by CPU"),
                PROCESS_CPU_COLUMN_WIDTH,
            ),
        };
        let selected = self.process_sort == sort;
        Button::new(id)
            .ghost()
            .xsmall()
            .flex_none()
            .w(px(width))
            .accessibility_label(tooltip.clone())
            .tooltip(tooltip)
            .px_0()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .justify_end()
                    .gap_1()
                    .when(selected, |content| {
                        content.child(Icon::new(IconName::ArrowDown).xsmall().flex_none())
                    })
                    .child(div().min_w_0().text_ellipsis().child(label)),
            )
            .when(selected, |button| button.text_color(visual::icon(cx)))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if this.process_sort == sort {
                    return;
                }
                this.frozen_rank = None;
                this.process_sort = sort;
                this.process_action(
                    ProcessAction::SortByCpu(sort == ProcessSort::Cpu),
                    window,
                    cx,
                );
                cx.notify();
            }))
    }
}

impl Render for MonitorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_panel(window, cx)
    }
}

fn render_network_history(
    samples: Option<&VecDeque<NetworkSample>>,
    current_latency: Option<f32>,
    high: bool,
    cx: &App,
) -> impl IntoElement {
    let samples_iter = || samples.into_iter().flatten();
    let max_rate = samples_iter()
        .map(|sample| sample.down.max(sample.up))
        .max()
        .unwrap_or(0)
        .max(1) as f32;
    let max_latency = samples_iter()
        .filter_map(|sample| sample.latency.filter(|latency| latency.is_finite()))
        .fold(1., f32::max);
    let latest = samples.and_then(VecDeque::back);
    let rows = [
        (
            "network-latency-history",
            IconName::Activity,
            if high {
                cx.theme().danger
            } else {
                visual::purple_icon(cx)
            },
            current_latency.map_or_else(|| "—".into(), |latency| format!("{latency:.0} ms")),
            samples_iter()
                .map(|sample| {
                    sample
                        .latency
                        .filter(|latency| latency.is_finite())
                        .map_or(0., |latency| (latency / max_latency * 16.).clamp(1., 16.))
                })
                .collect::<Vec<_>>(),
        ),
        (
            "network-traffic-history",
            IconName::ArrowDown,
            visual::cyan_icon(cx),
            format!(
                "{}/s",
                format_bytes_compact(latest.map_or(0, |sample| sample.down))
            ),
            samples_iter()
                .map(|sample| (sample.down as f32 / max_rate * 16.).clamp(1., 16.))
                .collect(),
        ),
        (
            "network-upload-history",
            IconName::ArrowUp,
            visual::success_icon(cx),
            format!(
                "{}/s",
                format_bytes_compact(latest.map_or(0, |sample| sample.up))
            ),
            samples_iter()
                .map(|sample| (sample.up as f32 / max_rate * 16.).clamp(1., 16.))
                .collect(),
        ),
    ];
    v_flex()
        .id("network-history")
        .test_support()
        .gap_1()
        .children(rows.into_iter().map(|(id, icon, color, value, heights)| {
            h_flex()
                .id(id)
                .test_support()
                .h(px(18.))
                .gap_1()
                .text_color(color)
                .child(Icon::new(icon).xsmall().flex_none().text_color(color))
                .child(
                    div()
                        .w(px(68.))
                        .flex_none()
                        .whitespace_nowrap()
                        .child(value),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .h_full()
                        .justify_between()
                        .items_end()
                        .children(heights.into_iter().map(|height| {
                            div()
                                .flex_shrink_0()
                                .w(px(1.))
                                .h(px(height))
                                .rounded_sm()
                                .bg(color)
                        })),
                )
        }))
}

#[derive(Clone, Copy)]
enum UsageResource {
    Gpu(usize),
    Npu(usize),
    Vram,
    Cpu,
    Memory,
    Swap,
}

// Track and fill use the same text color so labels stay readable across the fill boundary.
fn usage_palette(resource: UsageResource, dark: bool) -> (u32, u32, u32) {
    let track = if dark { 0x2a2a2f } else { 0xe5e7eb };
    let fill = match (resource, dark) {
        (UsageResource::Gpu(_) | UsageResource::Npu(_), false) => 0x78d9c2,
        (UsageResource::Gpu(_) | UsageResource::Npu(_), true) => 0x16705a,
        (UsageResource::Vram, false) => 0xc4b5fd,
        (UsageResource::Vram, true) => 0x644c9e,
        (UsageResource::Cpu, false) => 0x93c5fd,
        (UsageResource::Cpu, true) => 0x3162b2,
        (UsageResource::Memory, false) => 0xfdba74,
        (UsageResource::Memory, true) => 0x925518,
        (UsageResource::Swap, false) => 0xadb5c0,
        (UsageResource::Swap, true) => 0x626262,
    };
    (track, fill, if dark { 0xf5f5f5 } else { 0x2f333b })
}

fn render_usage(
    resource: UsageResource,
    value: f32,
    detail: Option<(u64, u64)>,
    cx: &App,
) -> AnyElement {
    usage_alert(resource, value, detail, false, cx)
}
fn usage_alert(
    resource: UsageResource,
    value: f32,
    detail: Option<(u64, u64)>,
    high: bool,
    cx: &App,
) -> AnyElement {
    let value = value.clamp(0., 100.);
    let track_height = (cx.theme().font_size * 1.125).max(px(18.));
    let (id, label) = match resource {
        UsageResource::Npu(n) => (
            "npu",
            if n > 1 {
                format!("NPU×{n}").into()
            } else {
                "NPU".into()
            },
        ),
        UsageResource::Gpu(n) => (
            "gpu",
            if n > 1 {
                format!("GPU×{n}").into()
            } else {
                "GPU".into()
            },
        ),
        UsageResource::Vram => ("vram", t!("VRAM")),
        UsageResource::Cpu => ("cpu", t!("CPU")),
        UsageResource::Memory => ("memory", t!("Memory")),
        UsageResource::Swap => ("swap", t!("Swap")),
    };
    let (track, fill, text) = usage_palette(resource, cx.theme().is_dark());
    h_flex()
        .items_center()
        .gap_1()
        .min_h(px(22.))
        .text_xs()
        .child(
            div()
                .w(px(54.))
                .flex_none()
                .whitespace_nowrap()
                .when(high, |l| l.text_color(cx.theme().danger))
                .child(label),
        )
        .child(
            div()
                .id(ElementId::Name(format!("monitor-usage-track-{id}").into()))
                .test_support()
                .relative()
                .flex_1()
                .min_w_0()
                .h(track_height)
                .rounded(px(1.))
                .overflow_hidden()
                .bg(rgb(track))
                .child(
                    div()
                        .w(relative(value / 100.))
                        .h_full()
                        .rounded(px(1.))
                        .bg(rgb(fill)),
                )
                .child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .items_center()
                        .px_1p5()
                        .justify_between()
                        .gap_2()
                        .whitespace_nowrap()
                        .font(font(cx.theme().mono_font_family.clone()))
                        .text_xs()
                        .line_height(relative(1.25))
                        .text_color(rgb(text))
                        .child(
                            div()
                                .id(ElementId::Name(
                                    format!("monitor-usage-percent-{id}").into(),
                                ))
                                .test_support()
                                .flex_none()
                                .child(format!("{}%", value as u32)),
                        )
                        .when_some(detail, |row, (used, total)| {
                            row.child(
                                h_flex()
                                    .id(ElementId::Name(
                                        format!("monitor-usage-detail-{id}").into(),
                                    ))
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .justify_end()
                                    .gap_0p5()
                                    .child(format_bytes_compact(used))
                                    .child("/")
                                    .child(
                                        div()
                                            .id(ElementId::Name(
                                                format!("monitor-usage-total-{id}").into(),
                                            ))
                                            .test_support()
                                            .flex_none()
                                            .text_right()
                                            .child(format_bytes_compact(total)),
                                    ),
                            )
                        }),
                ),
        )
        .into_any_element()
}

fn process_user(value: Option<&&str>) -> String {
    value
        .copied()
        .filter(|s| !s.is_empty())
        .unwrap_or("—")
        .to_owned()
}

fn parse_mount(value: &str) -> anyhow::Result<Option<MountUsage>> {
    let mut values = value.splitn(3, '\t');
    let available = values
        .next()
        .context("missing available space")?
        .parse::<u64>()?;
    let total = values
        .next()
        .context("missing filesystem size")?
        .parse::<u64>()?;
    let path = values.next().context("missing mount path")?;
    // Filter kernel trees even when df does not support filesystem exclusions.
    if path == "/sys" || path.starts_with("/sys/") || path == "/proc" || path.starts_with("/proc/")
    {
        return Ok(None);
    }
    Ok(Some(MountUsage {
        path: path.into(),
        available,
        total,
    }))
}

fn parse_mounts(output: &str) -> Vec<MountUsage> {
    output
        .lines()
        .filter_map(|line| parse_mount(line.strip_prefix("mount=")?).ok().flatten())
        .collect()
}

fn parse_metrics(output: &str) -> anyhow::Result<SystemMetrics> {
    let mut hostname = None;
    let mut os = None;
    let mut os_name = None;
    let mut os_id = None;
    let mut os_id_like = None;
    let mut model = None;
    let mut board_model = None;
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
    let mut mounts = Vec::new();
    let mut processes = Vec::new();
    let mut process_clock = None;
    let mut process_truncated = false;
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "hostname" => hostname = Some(value.to_string()),
            "os" => os = Some(value.to_string()),
            "os_name" => os_name = optional_string(value),
            "os_id" => os_id = optional_string(value),
            "os_id_like" => os_id_like = optional_string(value),
            "model" if model.is_none() => model = hardware_name(value),
            "board_model" => board_model = hardware_name(value),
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
            "mount" => mounts.extend(parse_mount(value)?),
            "process_clock" => {
                let mut fields = value.split_whitespace();
                if let (Some(up), Some(hz), Some(page_size)) =
                    (fields.next(), fields.next(), fields.next())
                    && let (Ok(uptime), Ok(hz), Ok(page_size)) =
                        (up.parse::<f64>(), hz.parse(), page_size.parse())
                    && uptime.is_finite()
                    && hz > 0
                    && page_size > 0
                {
                    process_clock = Some(ProcessClock {
                        uptime,
                        hz,
                        page_size,
                    });
                }
            }
            "process_truncated" => process_truncated = true,
            "process_sample" => {
                if let Some(clock) = process_clock {
                    let values: Vec<_> = value.splitn(6, '\t').collect();
                    if let [pid, start, ticks, pages, name, ..] = values.as_slice()
                        && let (Ok(pid), Ok(start), Ok(ticks), Ok(pages)) = (
                            pid.parse(),
                            start.parse(),
                            ticks.parse(),
                            pages.parse::<u64>(),
                        )
                    {
                        let account = process_user(values.get(5));
                        let (user, uids) = crate::workspace::ProcessUids::parse(&account);
                        processes.push(MonitorProcess {
                            user: user.to_owned(),
                            uids,
                            memory: pages.saturating_mul(clock.page_size),
                            cpu: f32::NAN,
                            name: name.to_string(),
                            pressure: Pressure::default(),
                            activity: None,
                            ps_identity: None,
                            counter: Some(ProcessCounter { pid, start, ticks }),
                        });
                    }
                }
            }
            "process" => {
                let values = value.split('\t').collect::<Vec<_>>();
                if matches!(values.len(), 3 | 4 | 6) {
                    processes.push(MonitorProcess {
                        user: process_user(values.get(3)),
                        uids: Default::default(),
                        memory: values[0].parse::<u64>()? * 1024,
                        cpu: values[1].parse::<f32>()?,
                        name: values[2].to_string(),
                        pressure: Pressure::default(),
                        activity: None,
                        counter: None,
                        ps_identity: values
                            .get(4)
                            .zip(values.get(5))
                            .and_then(|(pid, start)| Some((pid.parse().ok()?, start.to_string()))),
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
        os_id,
        os_id_like,
        model,
        board_model,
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
        mounts,
        processes,
        sampled_at: Instant::now(),
        process_clock: process_clock.filter(|_| !process_truncated),
    })
}

fn hardware_name(value: &str) -> Option<String> {
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        ""
        | "none"
        | "n/a"
        | "unknown"
        | "not specified"
        | "default string"
        | "system product name"
        | "base board product name"
        | "to be filled by o.e.m."
        | "to be filled by oem" => None,
        _ => Some(value.to_owned()),
    }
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

#[derive(Clone)]
struct SystemInfo {
    family: &'static str,
    memory_fraction: Option<f32>,
    has_cpu: bool,
    chinese: bool,
    groups: Vec<InfoGroup>,
}

#[derive(Clone)]
struct InfoGroup {
    icon: IconName,
    title: Option<std::borrow::Cow<'static, str>>,
    rows: Vec<(std::borrow::Cow<'static, str>, String)>,
}

impl SystemInfo {
    fn with_icon(mut self, host: Option<&Host>) -> Self {
        if let Some((family, _)) = host
            .and_then(|h| h.icon_override.as_deref())
            .and_then(crate::system_icons::lookup)
        {
            self.family = family;
        }
        self
    }

    fn open(self, window: &mut Window, cx: &mut App) {
        let info = self;
        let copy_info = info.copy_text();
        let copied = visual::Confirmation::default();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dialog = crate::overlay::panel(dialog);
            let preview = info.clone();
            let viewport = window.viewport_size();
            let copy_info = copy_info.clone();
            let copied = copied.clone();
            dialog
                .title(t!("System information"))
                .bg(visual::detail_canvas(cx))
                .width((viewport.width - px(48.)).min(px(600.)))
                .content(move |content, _, cx| content.child(preview.render(viewport.height, cx)))
                .footer(
                    DialogFooter::new().child(
                        Button::new("copy-system-info")
                            .icon(copied.icon())
                            .label(t!("Copy all"))
                            .outline()
                            .on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_info.clone()));
                                copied.show(window, cx);
                            }),
                    ),
                )
        });
    }

    fn new(metrics: &SystemMetrics, host_address: &str, locale: &str) -> Self {
        let system = InfoGroup {
            icon: IconName::Monitor,
            title: None,
            rows: vec![
                (
                    t!("OS", locale = locale),
                    metrics.os_name.as_deref().unwrap_or(&metrics.os).to_owned(),
                ),
                (t!("Kernel", locale = locale), metrics.os.clone()),
                (
                    t!("Architecture", locale = locale),
                    metrics
                        .arch
                        .clone()
                        .unwrap_or_else(|| t!("Unknown", locale = locale).into_owned()),
                ),
            ],
        };
        let host = InfoGroup {
            icon: IconName::Server,
            title: Some(t!("Host overview", locale = locale)),
            rows: vec![
                ("IP".into(), host_address.to_owned()),
                (t!("Hostname", locale = locale), metrics.hostname.clone()),
            ],
        };
        let mut hardware = InfoGroup {
            icon: IconName::Cpu,
            title: Some(t!("Hardware", locale = locale)),
            rows: Vec::new(),
        };
        if let Some(cpu) = &metrics.cpu_model {
            hardware
                .rows
                .push((t!("CPU", locale = locale), cpu.clone()));
        }
        if let Some(cores) = metrics.cores {
            hardware
                .rows
                .push((t!("Logical CPUs", locale = locale), cores.to_string()));
        }
        if let Some((_, total)) = metrics.memory {
            hardware
                .rows
                .push((t!("Total memory", locale = locale), format_bytes(total)));
        }
        if let Some(model) = &metrics.model {
            hardware
                .rows
                .push((t!("Machine model", locale = locale), model.clone()));
        } else if let Some(board) = &metrics.board_model {
            hardware
                .rows
                .push((t!("Motherboard model", locale = locale), board.clone()));
        }
        let mut runtime = InfoGroup {
            icon: IconName::Activity,
            title: Some(t!("Runtime", locale = locale)),
            rows: vec![
                (
                    t!("Uptime", locale = locale),
                    format_uptime(metrics.uptime, locale),
                ),
                (
                    t!("Load average", locale = locale),
                    format!(
                        "{:.2}, {:.2}, {:.2}",
                        metrics.load[0], metrics.load[1], metrics.load[2]
                    ),
                ),
            ],
        };
        if let Some((used, total)) = metrics.memory {
            runtime.rows.push((
                t!("Memory", locale = locale),
                format!("{} / {}", format_bytes(used), format_bytes(total)),
            ));
        }
        Self {
            chinese: locale == "zh-CN",
            family: detected_family(metrics).unwrap_or("unknown"),
            has_cpu: metrics.cpu_model.is_some(),
            memory_fraction: metrics.memory.and_then(|(used, total)| {
                (total > 0).then(|| used.min(total) as f32 / total as f32)
            }),
            groups: [system, host, hardware, runtime]
                .into_iter()
                .filter(|group| !group.rows.is_empty())
                .collect(),
        }
    }

    fn copy_text(&self) -> String {
        let separator = if self.chinese { "：" } else { ": " };
        self.groups
            .iter()
            .map(|group| {
                group
                    .title
                    .iter()
                    .map(|title| title.to_string())
                    .chain(
                        group
                            .rows
                            .iter()
                            .map(|(label, value)| format!("{label}{separator}{value}")),
                    )
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn render(&self, height: gpui_kit::Pixels, cx: &App) -> impl IntoElement {
        use crate::dialog_input::selectable_text;
        let system = &self.groups[0].rows;
        let icons = cx.try_global::<crate::host_panel::SystemIcons>();
        let logo = if icons.is_some_and(|i| i.0 == crate::settings::HostIconStyle::Generic) {
            Icon::new(IconName::Server).size(px(42.)).into_any_element()
        } else {
            let mark = icons
                .and_then(|i| i.1.get(self.family))
                .copied()
                .unwrap_or_default();
            crate::host_panel::system_icon(self.family, mark, px(44.), cx)
        };
        let summary = v_flex()
            .gap_1()
            .child(
                selectable_text("system-info-value-0-0", &system[0].1)
                    .id("system-info-row-0-0")
                    .test_support()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD),
            )
            .child(
                selectable_text(
                    "system-kernel-arch",
                    &format!("{}  ·  {}", system[1].1, system[2].1),
                )
                .id("system-info-row-0-1")
                .test_support()
                .text_sm(),
            );
        let mut body = v_flex().gap(px(10.)).pr_1().child(visual::detail_hero(
            div().child(logo),
            summary,
            false,
            cx,
        ));
        for (index, group) in self.groups.iter().enumerate().skip(1) {
            let mut card = visual::detail_section(cx).gap(px(5.)).child(
                visual::detail_heading(group.icon, group.title.clone().unwrap_or_default(), cx)
                    .pb_1(),
            );
            let hardware = matches!(group.icon, IconName::Cpu);
            let split = if hardware {
                usize::from(self.has_cpu)
            } else {
                group.rows.len()
            };
            for (row, (label, value)) in group.rows[..split].iter().enumerate() {
                let memory = self.memory_fraction.filter(|_| {
                    matches!(group.icon, IconName::Activity) && row + 1 == group.rows.len()
                });
                card = card.child(
                    h_flex()
                        .id(ElementId::Name(
                            format!("system-info-row-{index}-{row}").into(),
                        ))
                        .test_support()
                        .items_start()
                        .min_h(px(22.))
                        .gap_3()
                        .child(
                            div()
                                .w(px(112.))
                                .flex_none()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(label.clone()),
                        )
                        .child(
                            selectable_text(
                                ElementId::Name(format!("system-info-value-{index}-{row}").into()),
                                value,
                            )
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .when(index == 1 && row == 0, |v| {
                                v.font(font(cx.theme().mono_font_family.clone()))
                            }),
                        )
                        .when_some(memory, |line, f| {
                            line.child(div().text_sm().child(format!("{:.0}%", f * 100.)))
                        }),
                );
                if let Some(f) = memory {
                    card = card.child(
                        div()
                            .ml(px(124.))
                            .h(px(7.))
                            .rounded_full()
                            .bg(cx.theme().foreground.opacity(0.10))
                            .child(
                                div()
                                    .id("system-memory-used")
                                    .test_support()
                                    .h_full()
                                    .w(relative(f))
                                    .rounded_full()
                                    .bg(gpui_kit::linear_gradient(
                                        90.,
                                        gpui_kit::linear_color_stop(rgb(0x19b8ee), 0.),
                                        gpui_kit::linear_color_stop(rgb(0x09d1b3), 1.),
                                    )),
                            ),
                    );
                }
            }
            if split < group.rows.len() {
                card = card.child(
                    h_flex().items_start().pt_2().gap_2().children(
                        group.rows[split..]
                            .iter()
                            .enumerate()
                            .map(|(i, (label, value))| {
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .when(i > 0, |col| {
                                        col.border_l_1()
                                            .border_color(cx.theme().foreground.opacity(0.10))
                                            .pl_3()
                                    })
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(label.clone()),
                                    )
                                    .child(
                                        selectable_text(("hardware-stat", i), value)
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::MEDIUM),
                                    )
                            }),
                    ),
                );
            }
            body = body.child(card);
        }
        div()
            .id("system-info-preview")
            .test_support()
            .max_h((height - px(176.)).clamp(px(80.), px(640.)))
            .overflow_y_scroll()
            .child(body)
    }
}

fn format_uptime(seconds: u64, locale: &str) -> String {
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    if days > 0 {
        t!(
            "{days}d {hours}h",
            locale = locale,
            days = days,
            hours = hours
        )
        .into_owned()
    } else if hours > 0 {
        t!(
            "{hours}h {minutes}m",
            locale = locale,
            hours = hours,
            minutes = minutes
        )
        .into_owned()
    } else {
        t!("{minutes}m", locale = locale, minutes = minutes).into_owned()
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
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

    #[gpui_kit::test]
    fn narrow_status_keeps_all_values_on_one_line(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{component::Root, size, test::TestWindowExt as _};

        struct Preview(Entity<MonitorPanel>, Host);
        impl Render for Preview {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let panel = self.0.read(cx);
                v_flex()
                    .w(px(360.))
                    .child(panel.session_status(&self.1, cx))
                    .child(
                        div()
                            .w(px(180.))
                            .text_xs()
                            .child(MonitorPanel::system_summary(
                                panel.metrics.as_ref().unwrap(),
                                cx,
                            )),
                    )
            }
        }

        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(360.), px(100.)), |window, cx| {
            let host = Host::new("test", "192.168.100.100", "ubuntu");
            let panel = cx.new(|cx| {
                let mut panel = MonitorPanel::new(cx);
                panel.host = Some(host.clone());
                panel.metrics = Some(parse_metrics(
                    "hostname=test\nos=Linux\nos_name=Debian GNU/Linux 12 (bookworm)\narch=x86_64\nlatency=999\nuptime=0\nload=0 0 0\n",
                ).unwrap());
                panel
            });
            let preview = cx.new(|_| Preview(panel, host));
            Root::new(preview, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let os = window.find("monitor-os").bounds();
            let arch = window.find("monitor-arch").bounds();
            assert!(os.size.width > px(0.) && os.right() < arch.left());
            assert!(arch.right() <= os.left() + px(180.) && arch.top() == os.top());
            let bar = window.find("session-status").bounds();
            let mut edge = bar.left();
            for id in [
                "status-address",
                "status-os",
                "status-arch",
                "status-user",
                "status-latency",
            ] {
                let field = window.find(id).bounds();
                assert!(field.left() >= edge && field.size.width > px(0.), "{id}");
                assert!(
                    field.bottom() <= bar.bottom() && field.right() <= bar.right(),
                    "{id}"
                );
                edge = field.right();
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn system_information_places_the_os_above_the_host_rows(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::size;
        use gpui_kit::test::TestWindowExt as _;

        struct Preview(SystemInfo);
        impl Render for Preview {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.0.render(window.viewport_size().height, cx)
            }
        }

        cx.update(gpui_kit::init);
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nos_name=Ubuntu 24.04\narch=x86_64\nuptime=0\nload=0 0 0\n",
        )
        .unwrap();
        assert_eq!(
            SystemInfo::new(&metrics, "test", "en").memory_fraction,
            None
        );
        let mut metrics = metrics;
        metrics.memory = Some((4096, 16384));
        metrics.os_id = Some("ubuntu".into());
        let info = SystemInfo::new(&metrics, "203.0.113.10", "en");
        assert_eq!(info.memory_fraction, Some(0.25));
        for (appearance, height) in [
            (crate::settings::Appearance::Light, 480.),
            (crate::settings::Appearance::Dark, 850.),
        ] {
            let window = cx.open_window(size(px(560.), px(height)), |window, cx| {
                let preview = cx.new(|_| Preview(info.clone()));
                Root::new(preview, window, cx)
            });
            cx.update_window(window.into(), |_, window, cx| {
                appearance.apply(window, cx);
                window.render_frame(cx);
                if height > 800. {
                    let width = window.find("system-memory-used").bounds().size.width;
                    assert!(width > px(90.) && width < px(110.));
                }
                let os = window.find("system-info-row-0-0").bounds();
                let kernel = window.find("system-info-row-0-1").bounds();
                let address = window.find("system-info-row-1-0").bounds();
                let host = window.find("system-info-row-1-1").bounds();
                assert!(os.top() < kernel.top() && kernel.top() < address.top());
                assert!(address.top() < host.top());
                assert!(os.left() > host.left());
                assert_eq!(os.left(), kernel.left());
                assert!(os.size.height > kernel.size.height);
            })
            .unwrap();
        }
    }

    #[test]
    fn monitor_usage_palettes_distinguish_resources_in_both_themes() {
        for dark in [false, true] {
            let (track, cpu, cpu_text) = usage_palette(UsageResource::Cpu, dark);
            let (memory_track, memory, memory_text) = usage_palette(UsageResource::Memory, dark);
            let (swap_track, swap, swap_text) = usage_palette(UsageResource::Swap, dark);
            assert_eq!([memory_track, swap_track], [track; 2]);
            let channels = |color: u32| (color >> 16, (color >> 8) & 255, color & 255);
            let (r, g, b) = channels(cpu);
            assert!(b > g && g > r);
            let (r, g, b) = channels(memory);
            assert!(r > g && g > b);
            let (r, g, b) = channels(swap);
            assert!(b.max(g).max(r) - b.min(g).min(r) <= 20);
            let expected_text = if dark { 0xf5f5f5 } else { 0x2f333b };
            assert_eq!([cpu_text, memory_text, swap_text], [expected_text; 3]);
        }
    }

    #[test]
    fn detects_domestic_and_nas_systems_before_compatible_families() {
        for &(id, _) in crate::system_icons::SYSTEMS {
            if matches!(crate::system_icons::category(id), 2 | 3) {
                assert_eq!(
                    system_family("Linux", Some(&id.to_uppercase()), Some("debian rhel")),
                    Some(id)
                );
            }
        }
        let input = "hostname=nas\nos=Linux 6.18\nos_name=Debian GNU/Linux 12\nos_id=debian\nos_id_like=debian\nos_id=fnos\nuptime=60\nload=0 0 0\n";
        assert_eq!(
            detected_family(&parse_metrics(input).unwrap()),
            Some("fnos")
        );
        let input = input
            .replace("Debian GNU/Linux 12", "Alibaba Cloud Linux 3")
            .replace("os_id=fnos", "os_id=unknown");
        assert_eq!(
            detected_family(&parse_metrics(&input).unwrap()),
            Some("alinux")
        );
        assert_eq!(distribution_family("tlinux"), Some("tencentos"));
    }

    #[test]
    fn identifies_common_host_system_families() {
        assert_eq!(
            system_family("Linux", Some("ol"), Some("rhel")),
            Some("oracle")
        );
        assert_eq!(
            system_family("Linux", Some("amzn"), Some("fedora")),
            Some("amazon")
        );
        assert_eq!(
            system_family("Linux 6.8", Some("ubuntu"), Some("debian")),
            Some("ubuntu")
        );
        assert_eq!(
            system_family("Linux 6.8", Some("rocky"), Some("rhel fedora")),
            Some("rocky")
        );
        assert_eq!(
            system_family(
                "Linux 6.8",
                Some("linuxmint"),
                Some("unknown ubuntu debian")
            ),
            Some("ubuntu")
        );
        assert_eq!(
            system_family("Linux 6.8", Some("unknown"), None),
            Some("linux")
        );
        assert_eq!(system_family("Darwin 24.0", None, None), Some("macos"));
        assert_eq!(system_family("FreeBSD 14.2", None, None), Some("freebsd"));
        assert_eq!(system_family("CYGWIN_NT-10.0", None, None), Some("windows"));
        assert_eq!(system_family("SunOS 5.11", None, None), None);
    }

    #[test]
    fn parses_linux_metrics() {
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nos_id=linuxmint\nos_id_like=ubuntu debian\nuptime=90061\nload=0.10 0.20 0.30\ncpu=12.5\nmemory=4096 16384\nswap=0 8192\nlatency=12.5\ninterface=eth0 1048576 2097152\ninterface=eth1 4096 8192\n",
        )
        .unwrap();
        assert_eq!(metrics.hostname, "web-1");
        assert_eq!(metrics.os_id.as_deref(), Some("linuxmint"));
        assert_eq!(metrics.os_id_like.as_deref(), Some("ubuntu debian"));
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
    fn cpu_stream_handles_chunk_boundaries_and_counter_resets() {
        let mut sampler = CpuSampler::default();
        assert_eq!(sampler.feed(b"100 0 0 900 0 0 0 0\n125 0"), None);
        assert_eq!(sampler.feed(b" 0 975 0 0 0 0\n"), Some(25.));
        assert_eq!(sampler.feed(b"bad\n0 0 0 0 0 0 0 0\n"), None);
        assert_eq!(
            sampler.feed(b"100 0 0 0 0 0 0 0\n100 0 0 100 0 0 0 0\n"),
            Some(0.)
        );
        assert_eq!(sampler.feed(b"200 0 0 100 0 0 0 0\n"), Some(100.));
    }

    #[test]
    fn hardware_model_uses_board_only_when_system_identity_is_missing() {
        let info = |fields: &str| {
            let input = format!(
                "hostname=nas\nos=Linux 6.1\nos_name=Debian\nuptime=60\nload=1 2 3\n{fields}"
            );
            SystemInfo::new(&parse_metrics(&input).unwrap(), "localhost", "en").copy_text()
        };
        let board = info("model=To Be Filled By O.E.M.\nboard_model=X570\n");
        assert!(board.contains("Motherboard model: X570"));
        assert!(!board.contains("Machine model"));
        let tree = info("model=Default string\nmodel=Rock Pi\nboard_model=X570\n");
        assert!(tree.contains("Machine model: Rock Pi"));
        assert!(!tree.contains("X570"));
        assert!(info("model=NAS\nmodel=Rock Pi\n").contains("Machine model: NAS"));
        assert!(!info("model=\nboard_model=Unknown\n").contains("model:"));
    }

    #[test]
    fn accepts_systems_without_optional_metrics() {
        let metrics =
            parse_metrics("hostname=bsd\nos=Darwin 24.0\nuptime=60\nload=1 2 3\n").unwrap();
        assert_eq!(metrics.cpu, None);
        assert_eq!(metrics.memory, None);
        assert_eq!(format_uptime(60, "en"), "1m");
        assert_eq!(format_uptime(3600, "en"), "1h 0m");
    }

    #[test]
    fn parses_system_details_mounts_and_top_processes() {
        let metrics = parse_metrics(
            "hostname=web-1\nos=Linux 6.8.0\nos_name=Ubuntu 24.04\nmodel=PowerEdge R650\ncpu_model=Intel Xeon\ncores=16\narch=x86_64\nuptime=90061\nload=0.10 0.20 0.30\nmemory=4096 16384\ninterface=eth0 1048576 2097152\nmount=1000\t10000\t/\nmount=500\t2000\t/boot\nprocess=2048\t1.5\tjava -jar app.jar\n",
        )
        .unwrap();
        assert_eq!(metrics.model.as_deref(), Some("PowerEdge R650"));
        assert_eq!(metrics.cores, Some(16));
        assert_eq!(metrics.interfaces[0].name, "eth0");
        assert_eq!(metrics.mounts.len(), 2);
        assert_eq!(metrics.mounts[0].available, 1000);
        assert_eq!(metrics.processes[0].memory, 2_097_152);
        assert_eq!(metrics.processes[0].name, "java -jar app.jar");
        let info = SystemInfo::new(&metrics, "203.0.113.10", "en").copy_text();
        assert!(info.starts_with("OS: Ubuntu 24.04\nKernel:"));
        assert!(info.contains("IP: 203.0.113.10\nHostname: web-1"));
        assert!(!info.contains("10.0.0.8"));
        assert!(info.contains("CPU: Intel Xeon"));
        assert!(info.contains("Logical CPUs: 16"));
        let localized = SystemInfo::new(&metrics, "203.0.113.10", "zh-CN").copy_text();
        assert!(localized.starts_with("操作系统：Ubuntu 24.04"));
        assert!(localized.contains("IP：203.0.113.10"));
        assert!(localized.contains("逻辑处理器：16"));
        assert!(localized.contains("运行时间：1天 1小时"));
    }

    #[cfg(unix)]
    #[test]
    fn process_accounts_use_effective_ids_and_preserve_namespace_context() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, data: &str| std::fs::write(tmp.path().join(name), data).unwrap();
        write("passwd", "root:x:0:0:::x\nlocal:x:42:42:::x\n");
        for pid in ["42", "43", "44"] {
            std::fs::create_dir(tmp.path().join(pid)).unwrap();
        }
        write("42/status", "Uid:\t42\t100998\t42\t42\n");
        write("42/uid_map", "0 1001 1\n1 100000 65536\n");
        write("43/uid_map", "0 0 4294967295\n");
        write("44/uid_map", "0 1001 1\n1 100000 65536\n");
        write(
            "lookup",
            "echo \"$@\" >> calls\necho dockerroot:x:1001:1001:::x\n",
        );
        let script = include_str!("process_users.awk")
            .replace("/etc/passwd", "passwd")
            .replace("/proc/", "./")
            .replace("timeout 1 getent passwd", "sh lookup");
        let result = std::process::Command::new("awk")
            .current_dir(tmp.path())
            .arg(format!(
                "{script}\nBEGIN {{
                record_user(42, \"\", \"mapped=\", \"\")
                record_user(43, 100998, \"identity=\", \"\")
                record_user(44, 1001, \"direct=\", \"\")
                record_user(45, 42, \"local=\", \"\")
            }}"
            ))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(
            output.contains("mapped=dockerroot:100998:999:1001"),
            "{output}"
        );
        assert!(output.contains("identity=100998:100998"));
        assert!(output.contains("direct=dockerroot:1001:0:1001"));
        assert!(output.contains("local=local:42"));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("calls")).unwrap(),
            "100998 1001\n"
        );
    }

    #[test]
    fn process_users_are_preserved_with_and_without_procfs() {
        let metrics = parse_metrics("hostname=web\nos=Linux\nuptime=0\nload=0 0 0\nprocess_clock=1 100 4096\nprocess_sample=1\t1\t0\t500\tworker\twww-data:100998:999:1001\nprocess=512\t1.2\tjava worker\tubuntu\nprocess=300\t0\tlegacy\n").unwrap();
        assert_eq!(metrics.processes[0].user, "www-data");
        assert_eq!(metrics.processes[1].name, "java worker");
        assert_eq!(metrics.processes[1].user, "ubuntu");
        assert_eq!(metrics.processes[2].user, "—");
    }

    #[test]
    fn process_activity_flags_real_spikes_and_excludes_reused_pids() {
        fn sample(seconds: u64, processes: &str) -> SystemMetrics {
            parse_metrics(&format!(
                "hostname=web\nos=Linux\nuptime={seconds}\nload=0 0 0\nmemory=0 1073741824\nprocess_clock={seconds} 100 4096\n{processes}"
            )).unwrap()
        }
        let first = sample(
            50,
            "process_sample=1\t1\t0\t600000\tsteady\nprocess_sample=2\t2\t0\t1000\tburst\nprocess_sample=3\t3\t0\t1000\treused\nprocess_sample=4\t4\t0\t1000\tmemory",
        );
        let mut middle = sample(
            55,
            "process_sample=1\t1\t500\t600000\tsteady\nprocess_sample=2\t2\t25\t1000\tburst\nprocess_sample=3\t3\t0\t1000\treused\nprocess_sample=4\t4\t0\t1000\tmemory",
        );
        update_process_activity(&mut middle, Some(&first));
        assert!(
            middle
                .processes
                .iter()
                .all(|process| process.activity.is_none())
        );
        let mut latest = sample(
            60,
            "process_sample=1\t1\t1000\t600000\tsteady\nprocess_sample=2\t2\t475\t1000\tburst\nprocess_sample=3\t6\t500\t80000\treused\nprocess_sample=4\t4\t0\t33000\tmemory",
        );
        update_process_activity(&mut latest, Some(&middle));
        assert_eq!(latest.processes[0].cpu, 100.);
        assert_eq!(latest.processes[0].pressure.level(), 1);
        assert_eq!(latest.processes[2].pressure.level(), 0);
        let mut hot = latest.processes[0].clone();
        hot.memory = 0;
        hot.cpu = 403.;
        hot.name = "hot".into();
        hot.pressure.advance(403., 4.);
        assert_eq!(hot.pressure.level(), 1);
        hot.pressure.advance(403., 1.);
        assert_eq!(hot.pressure.level(), 3);
        hot.pressure.advance(390., 1.);
        assert_eq!(hot.pressure.level(), 3);
        let mut pool = vec![latest.processes[0].clone(); 4];
        pool.push(hot);
        assert_eq!(rank_processes(&pool, ProcessSort::Auto)[3].name, "hot");
        assert_eq!(rank_processes(&pool, ProcessSort::Memory)[3].name, "steady");
        assert!(latest.processes[0].activity.is_none());
        assert_eq!(latest.processes[1].cpu, 90.);
        assert_eq!(latest.processes[1].activity.unwrap().cpu_gain, 85.);
        assert!(latest.processes[2].cpu.is_nan());
        assert!(latest.processes[2].activity.is_none());
        assert_eq!(
            latest.processes[3].activity.unwrap().memory_gain,
            32000 * 4096
        );
        assert_eq!(
            rank_processes(&latest.processes, ProcessSort::default())[0].name,
            "steady"
        );
        assert_eq!(
            rank_processes(&latest.processes, ProcessSort::Cpu)[0].name,
            "steady"
        );
    }

    #[test]
    fn mount_paths_keep_spaces_and_process_sort_uses_the_selected_metric() {
        let metrics = parse_metrics(
            "hostname=web\nos=Linux\nuptime=0\nload=0 0 0\nmount=32\t64\t/sys/firmware/efi/efivars\nmount=1024\t8192\t/mnt/Team Share\nmount=818\t884\t/mnt/proj\nprocess=2048\t1.5\tmemory-first\nprocess=512\t97.5\tcpu-first\n",
        ).unwrap();
        assert_eq!(metrics.mounts.len(), 2);
        assert_eq!(metrics.mounts[1].path, "/mnt/proj");
        assert_eq!(metrics.mounts[0].path, "/mnt/Team Share");
        assert_eq!(metrics.mounts[0].available, 1024);
        assert_eq!(metrics.mounts[0].total, 8192);
        assert_eq!(
            rank_processes(&metrics.processes, ProcessSort::Memory)[0].name,
            "memory-first"
        );
        assert_eq!(
            rank_processes(&metrics.processes, ProcessSort::Cpu)[0].name,
            "cpu-first"
        );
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

    #[gpui_kit::test]
    fn sampling_pauses_and_replaces_pending_work(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext as _;
        let panel = cx.new(MonitorPanel::new);
        let term = cx.new(|_| Terminal::new(80, 24));
        panel.update(cx, |panel, cx| {
            panel.set_host(None, Some(term), cx);
            assert!(panel.next_sample.is_some());
            let before = panel.request;
            panel.set_sampling(Sampling::Paused, cx);
            assert!(panel.request > before);
            assert!(panel.next_sample.is_none());
            panel.set_sampling(Sampling::Summary, cx);
            assert!(panel.next_sample.is_some());
            let request = panel.request;
            panel.set_sampling(Sampling::Summary, cx);
            assert_eq!(panel.request, request);
            panel.set_host(None, None, cx);
            assert!(panel.next_sample.is_none());
        });
    }

    #[test]
    fn slow_mounts_are_isolated_from_system_metrics() {
        assert!(!MONITOR_COMMAND.contains("df "));
        let mounts = parse_mounts("mount=bad\nmount=10\t20\t/vol 1\nmount=30\t40\t/sys/fs\n");
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].path, "/vol 1");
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
        assert!(metrics.mounts.is_empty());
        let disks = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(MOUNT_COMMAND)
            .output()
            .unwrap();
        assert!(!parse_mounts(&String::from_utf8_lossy(&disks.stdout)).is_empty());
        assert!(metrics.mounts.iter().all(|mount| mount.total > 0));
        assert!(!metrics.processes.is_empty());
        assert!(metrics.load.iter().all(|value| value.is_finite()));
        assert!(
            SystemInfo::new(&metrics, "127.0.0.1", "en")
                .copy_text()
                .contains(&metrics.hostname)
        );
    }
}
