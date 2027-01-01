use super::*;
mod disk;
mod io;
mod temperature;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
struct ProbeGuard(std::rc::Rc<std::cell::Cell<u64>>);
impl Drop for ProbeGuard {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

use crate::workspace::shell_quote;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{Div, PathBuilder, Pixels, Size, canvas, point, size};

pub(crate) fn tr(a: &'static str, b: &'static str) -> &'static str {
    if rust_i18n::locale().starts_with("zh") {
        a
    } else {
        b
    }
}
#[derive(Clone, Default)]
pub(super) struct Trends {
    pub(super) rtt: Series<Option<f32>>,
    pub(super) cpu: Series<Option<f32>>,
    pub(super) ram: Series<[Option<f32>; 2]>,
    pub(super) net: HashMap<String, Series<NetworkSample>>,
}
#[derive(Clone)]
pub(super) struct Series<T>(VecDeque<(Instant, T)>);
impl<T> Default for Series<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}
impl<T> Series<T> {
    pub(super) fn push(&mut self, x: T) {
        let now = Instant::now();
        self.0.push_back((now, x));
        while self.0.len() > 1000
            || self
                .0
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(900))
        {
            self.0.pop_front();
        }
    }
    pub(super) fn recent(&self, now: Instant, span: u64) -> impl Iterator<Item = (f32, &T)> {
        self.0.iter().filter_map(move |(t, v)| {
            let age = now.saturating_duration_since(*t).as_secs_f32();
            (age <= span as f32).then_some((age, v))
        })
    }
}
pub(super) enum Page {
    System,
    Network(String),
    Storage(Option<MountUsage>),
}
#[derive(Clone)]
struct Resize;
struct Detail {
    report: Option<Entity<diagnostics::Report>>,
    owner: Entity<MonitorPanel>,
    terminal: Entity<Terminal>,
    generation: u64,
    page: Page,
    surface: crate::overlay::Surface,
    size: Size<Pixels>,
    span: u64,
    frozen: Option<(Instant, SystemMetrics, Trends)>,
    poll: Option<Task<()>>,
    task: Option<Task<()>>,
    info: String,
    extra: HashMap<String, String>,
    nic: Option<Entity<SelectState<Vec<String>>>>,
    _nic_listener: Option<Subscription>,
    previous: HashMap<String, [u64; 5]>,
    cores: Vec<(String, f32)>,
    cpu: Option<f32>,
    progress: Arc<AtomicU64>,
    selected: Option<String>,
    by_name: bool,
    reverse: bool,
    inode: String,
    expanded: bool,
    status: String,
    path: String,
    disk: disk::Browser,
    io: io::Io,
    temperatures: temperature::Sensors,
    window: gpui_kit::AnyWindowHandle,
    sudo: bool,
}
impl MonitorPanel {
    pub(super) fn show_detail(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.open_monitor(page, false, window, cx)
    }
    pub(super) fn open_monitor(
        &self,
        page: Page,
        io: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = self.terminal.clone() else {
            return;
        };
        let generation = terminal.read(cx).session_generation();
        let owner = cx.entity();
        let (title, path) = match &page {
            Page::System => (tr("系统监控", "System monitor"), String::new()),
            Page::Network(_) => (tr("网络监控", "Network monitor"), String::new()),
            Page::Storage(m) => (
                tr("磁盘空间", "Disk space"),
                m.as_ref().map(|d| d.path.clone()).unwrap_or_default(),
            ),
        };
        let nic = if let Page::Network(n) = &page {
            let names: Vec<String> = self
                .metrics
                .iter()
                .flat_map(|m| m.interfaces.iter().map(|i| i.name.clone()))
                .collect();
            let initial = names.iter().position(|x| x == n).map(IndexPath::new);
            Some(crate::dialog_input::new_select(window, cx, |w, cx| {
                SelectState::new(names, initial, w, cx).searchable(true)
            }))
        } else {
            None
        };
        let surface = match &page {
            Page::System => crate::overlay::Surface::System,
            Page::Network(_) => crate::overlay::Surface::Network,
            Page::Storage(_) => crate::overlay::Surface::Storage,
        };
        let height = if matches!(page, Page::Storage(_)) {
            560.
        } else {
            555.
        };
        let title = format!(
            "{title}  ·  {}",
            self.metrics
                .as_ref()
                .map(|m| m.hostname.as_str())
                .unwrap_or_default()
        );
        let detail = cx.new(|cx| {
            let listener = nic.as_ref().map(|select| {
                cx.subscribe_in(select, window, |d: &mut Detail, select, event, w, cx| {
                    if matches!(event, SelectEvent::Confirm(_))
                        && let Some(n) = select.read(cx).selected_value().cloned()
                    {
                        w.blur(cx);
                        d.page = Page::Network(n);
                        d.info.clear();
                        d.refresh(cx);
                        cx.notify();
                    }
                })
            });
            let mut d = Detail {
                report: None,
                owner,
                terminal,
                generation,
                page,
                surface,
                size: surface.preferred(size(px(750.), px(height))),
                span: 60,
                frozen: None,
                poll: None,
                task: None,
                info: String::new(),
                extra: HashMap::new(),
                nic,
                _nic_listener: listener,
                previous: HashMap::new(),
                cores: vec![],
                cpu: None,
                progress: Default::default(),
                selected: None,
                by_name: false,
                reverse: false,
                inode: String::new(),
                expanded: false,
                status: String::new(),
                path,
                disk: Default::default(),
                io: Default::default(),
                temperatures: Default::default(),
                window: window.window_handle(),
                sudo: false,
            };
            if matches!(d.page, Page::Storage(_)) {
                cx.observe(&d.owner, |_, _, cx| cx.notify()).detach();
                if !d.path.is_empty() {
                    cx.defer_in(window, |d, _, cx| d.scan(cx));
                }
            }
            d.io.active = io;
            d.refresh(cx);
            d
        });
        window.open_dialog(cx, move |dialog, w, cx| {
            let dialog = crate::overlay::panel(dialog);
            let dim = detail.read(cx).size;
            let view = detail.clone();
            let close = view.clone();
            dialog
                .title(if detail.read(cx).report.is_some() {
                    format!(
                        "{} · {}",
                        tr("系统诊断", "System diagnostics"),
                        detail
                            .read(cx)
                            .owner
                            .read(cx)
                            .metrics
                            .as_ref()
                            .map_or("", |m| &m.hostname)
                    )
                } else {
                    title.clone()
                })
                .centered()
                .width(
                    dim.width
                        .min((w.viewport_size().width - px(44.)).max(px(100.))),
                )
                .bg(visual::detail_canvas(cx))
                .on_close(move |_, _, cx| {
                    close.update(cx, |d, _| {
                        d.task = None;
                        d.poll = None;
                        d.temperatures.task = None;
                    })
                })
                .content(move |body, w, _| {
                    let height = dim
                        .height
                        .min((w.viewport_size().height - px(140.)).max(px(120.)));
                    body.h(height).max_h(height).min_h_0().child(view.clone())
                })
        });
    }
}

const SYSTEM: &str = r#"LC_ALL=C; export LC_ALL
awk '/^cpu[0-9]* /{printf "%s %.0f %.0f %.0f %.0f %.0f\n",$1,$2+$3,$4+$7+$8,$5,$6,$9}' /proc/stat
awk '/^(Cached|Buffers|MemAvailable):/{print $1,$2}' /proc/meminfo
awk '{print "Threads", $4}' /proc/loadavg
set -- /proc/[0-9]*
if test -d "$1"; then echo Processes "$#"; fi"#;
fn delta(old: [u64; 5], new: [u64; 5]) -> Option<[f32; 5]> {
    let mut changes = [0.; 5];
    for i in 0..5 {
        changes[i] = new[i].checked_sub(old[i])? as f32;
    }
    let sum = changes.iter().sum::<f32>();
    (sum > 0.).then(|| changes.map(|n| 100. * n / sum))
}
impl Detail {
    fn valid(&self, cx: &App) -> bool {
        let t = self.terminal.read(cx);
        self.owner.read(cx).terminal.as_ref() == Some(&self.terminal)
            && t.session_generation() == self.generation
    }
    fn system(&mut self, text: &str) {
        let mut stats = vec![];
        self.extra.clear();
        self.cores.clear();
        self.cpu = None;
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let Some(k) = words.next() else { continue };
            if k.starts_with("cpu") {
                let Ok(values) = words.map(str::parse::<u64>).collect::<Result<Vec<_>, _>>() else {
                    continue;
                };
                let Ok(values) = <[u64; 5]>::try_from(values) else {
                    continue;
                };
                if let Some(p) = self
                    .previous
                    .insert(k.into(), values)
                    .and_then(|v| delta(v, values))
                {
                    if k == "cpu" {
                        self.cpu = Some(100. - p[2]);
                        stats.push(format!(
                            "{} {:.1}%    {} {:.1}%    I/O {:.1}%    {} {:.1}%    Steal {:.1}%",
                            tr("用户", "User"),
                            p[0],
                            tr("系统", "System"),
                            p[1],
                            p[3],
                            tr("空闲", "Idle"),
                            p[2],
                            p[4]
                        ));
                    } else {
                        self.cores.push((format!("CPU {}", &k[3..]), 100. - p[2]));
                    }
                }
            } else if let Some(v) = words.next() {
                self.extra.insert(
                    k.to_owned(),
                    if k.ends_with(':') {
                        format_bytes(v.parse::<u64>().unwrap_or(0).saturating_mul(1024))
                    } else {
                        v.to_owned()
                    },
                );
            }
        }
        self.info = stats.join("     ");
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.io.active {
            return self.poll_io(cx);
        }
        let cmd = match &self.page {
            Page::System => {
                self.poll_temperatures(cx);
                SYSTEM.into()
            }
            Page::Network(n) => format!(
                r#"n={}
for f in operstate address mtu; do printf '%s  ' "$f"; cat "/sys/class/net/$n/$f" || echo —; done
ip -o addr show dev "$n" 2>/dev/null | awk '{{print $3,$4}}'"#,
                shell_quote(n)
            ),
            Page::Storage(None) => {
                self.poll = None;
                return;
            }
            Page::Storage(Some(m)) => format!(
                r#"p={}
LC_ALL=C; export LC_ALL
if command -v findmnt >/dev/null; then
  findmnt -n -T "$p" -o SOURCE,FSTYPE,VFS-OPTIONS | awk '{{split($NF,a,","); print $1,"  ",$2,"  ",a[1]}}'
else
  df -PT "$p" | awk 'END{{print $1,"  ",$2}}'
fi
df -Pi "$p" | awk 'END{{print "Inodes "$3" "$2}}'
df -Pk "$p" | awk 'END{{print "bytes",$4,$2}}'"#,
                shell_quote(&m.path)
            ),
        };
        self.poll = Some(cx.spawn(async move |weak, cx| {
            loop {
                let Ok(Some((writer, system))) = weak.update(cx, |d, cx| {
                    cx.notify();
                    if !d.valid(cx) || !d.terminal.read(cx).is_connected() {
                        d.task = None;
                        return None;
                    }
                    Some((
                        d.terminal.read(cx).session_writer()?,
                        matches!(d.page, Page::System),
                    ))
                }) else {
                    break;
                };
                let result = async { writer.exec(cmd.clone())?.await? }.await;
                if weak
                    .update(cx, |d, cx| {
                        match result {
                            Ok(s) if system => d.system(&s),
                            Ok(s) => {
                                let mut lines = vec![];
                                d.inode.clear();
                                for line in s.lines() {
                                    if let Some(nums) = line.strip_prefix("Inodes ") {
                                        if let Some((used, total)) =
                                            nums.split_once(' ').and_then(|(a, b)| {
                                                Some((
                                                    a.parse::<u64>().ok()?,
                                                    b.parse::<u64>().ok()?,
                                                ))
                                            })
                                            && total > 0
                                        {
                                            d.inode = format!(
                                                "Inode   {:.1}%     {} / {}",
                                                percentage(used, total),
                                                group_digits(used),
                                                group_digits(total)
                                            );
                                        }
                                        continue;
                                    }
                                    if let (Page::Storage(Some(m)), Some(nums)) =
                                        (&mut d.page, line.strip_prefix("bytes "))
                                    {
                                        if let Some((a, t)) =
                                            nums.split_once(' ').and_then(|(a, t)| {
                                                Some((
                                                    a.parse::<u64>().ok()?,
                                                    t.parse::<u64>().ok()?,
                                                ))
                                            })
                                        {
                                            m.available = a.saturating_mul(1024);
                                            m.total = t.saturating_mul(1024);
                                        }
                                    } else {
                                        let value = match line.split_once("  ") {
                                            _ if line.starts_with("inet ") => {
                                                line.replacen("inet ", "IPv4  ", 1)
                                            }
                                            _ if line.starts_with("inet6 ") => {
                                                line.replacen("inet6 ", "IPv6  ", 1)
                                            }
                                            Some(("operstate", v)) => {
                                                format!("{}  {v}", tr("状态", "State"))
                                            }
                                            Some(("address", v)) => format!("MAC  {v}"),
                                            Some(("mtu", v)) => format!("MTU  {v}"),
                                            _ if line.ends_with(" ro") => {
                                                format!(
                                                    "{}  {}",
                                                    line.trim_end_matches(" ro"),
                                                    tr("只读", "Read only")
                                                )
                                            }
                                            _ if line.ends_with(" rw") => {
                                                format!(
                                                    "{}  {}",
                                                    line.trim_end_matches(" rw"),
                                                    tr("可读写", "Read/write")
                                                )
                                            }
                                            _ => line.to_string(),
                                        };
                                        lines.push(value);
                                    }
                                }
                                d.info = lines.join(if matches!(d.page, Page::Network(_)) {
                                    "\n"
                                } else {
                                    "    "
                                });
                            }
                            Err(e) => d.info = e.to_string(),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                for _ in 0..if system { 2 } else { 15 } {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if !weak
                        .update(cx, |d, cx| {
                            cx.notify();
                            if !d.valid(cx) || !d.terminal.read(cx).is_connected() {
                                d.task = None;
                                return false;
                            }
                            true
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                }
            }
        }));
    }
}
const LIMIT: usize = 8388608;
impl Detail {
    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.valid(cx) || self.task.is_some() {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            return;
        };
        let cmd = "head -c 8388608 /dev/urandom".to_string();
        self.status = tr("正在测试下载…", "Testing download…").into();
        cx.notify();
        self.progress = Default::default();
        let progress = self.progress.clone();
        let guard = {
            let flag = self.owner.read(cx).probe_busy.clone();
            flag.set(flag.get() + 1);
            ProbeGuard(flag)
        };
        self.task = Some(cx.spawn(async move |weak, cx| {
            let _guard = guard;
            let seconds = 45;
            let timeout = cx.background_executor().timer(Duration::from_secs(seconds));

            let operation = async {
                let start = Instant::now();
                let mut stream = writer.stream_stdout(cmd)?;
                let mut count = 0;
                let limit = LIMIT;
                while let Some(chunk) = stream.recv().await {
                    let bytes = chunk?;
                    count += bytes.len();
                    if count > limit {
                        bail!(tr("超过数据上限", "Data limit exceeded"))
                    }
                    progress.store(count as u64, Ordering::Relaxed);
                }
                if count != LIMIT {
                    bail!(tr("下载不完整", "Incomplete download"))
                }
                let speed =
                    |t: Instant| LIMIT as f64 * 8. / 1e6 / t.elapsed().as_secs_f64().max(0.001);
                let down = speed(start);
                weak.update(cx, |d, cx| {
                    let label = tr("正在测试上传…", "Testing upload…");
                    d.status = format!("↓ {down:.2} Mbps   {label}");
                    cx.notify();
                })?;
                let start = Instant::now();
                writer.probe_upload(progress.clone())?.await??;
                Ok(format!("↓ {down:.2} Mbps     ↑ {:.2} Mbps", speed(start)))
            };
            let result: anyhow::Result<String> = tokio::select! {
                _ = timeout => Err(anyhow::anyhow!(tr("操作超时","Timed out"))),
                r = operation => r
            };
            let _ = weak.update(cx, |d, cx| {
                d.task = None;
                d.status = result.unwrap_or_else(|e| e.to_string());
                cx.notify();
            });
        }));
    }
}
fn network_total(id: &'static str, label: &'static str, bytes: u64) -> impl IntoElement {
    div()
        .id(id)
        .child(format!("{label}  {}", format_bytes(bytes)))
        .tooltip(|_, cx| {
            cx.new(|_| Tooltip::new(tr(
                "当前网卡自初始化以来的累计流量，通常在系统重启后清零。",
                "Traffic since this network interface was initialized. The counter usually resets when the system restarts.",
            ))).into()
        })
}

fn metric(label: &'static str, value: String, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(value)
}
fn heading(label: &'static str, value: String, color: u32) -> Div {
    h_flex()
        .gap_2()
        .child(div().rounded_full().size(px(7.)).bg(rgb(color)))
        .child(label)
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_size(px(18.))
                .child(value),
        )
}
fn axis_peak(raw: f32, unit: &str) -> f32 {
    if unit == "%" && raw <= 100. {
        return 100.;
    }
    let scale = if unit == "B/s" {
        1024f32.powi((raw.max(1.).log(1024.)).floor() as i32)
    } else {
        1.
    };
    let step = 10f32.powf((raw.max(1.) / scale).log10().floor()) * scale;
    (raw / step).ceil().max(1.) * step
}
pub(crate) fn chart(
    key: &'static str,
    values: Vec<(f32, Option<f32>)>,
    span: u64,
    unit: &'static str,
    color: u32,
    now: Instant,
    upload: Option<Vec<f32>>,
) -> Div {
    let peak = values
        .iter()
        .filter_map(|x| x.1)
        .chain(upload.iter().flatten().copied())
        .fold(1., f32::max);

    let peak = axis_peak(peak, unit);
    let width = values.first().map_or(span as f32, |x| x.0.max(1.));
    let fmt = move |n: f32| {
        if unit == "B/s" {
            format!("{}/s", format_bytes(n as u64))
        } else {
            format!("{n:.1}{unit}")
        }
    };
    let mut bins = vec![None; 90];
    let mut points = vec![];
    let stamp =
        chrono::Local::now() - chrono::Duration::from_std(now.elapsed()).unwrap_or_default();
    let mut sent = vec![];
    for (i, (age, v)) in values.into_iter().enumerate() {
        let x = (1. - age / width).clamp(0., 1.);
        points.push(v.map(|n| (x, (n / peak).clamp(0., 1.))));
        let mut label = v.map(fmt).unwrap_or_else(|| "—".into());
        if key == "disk-io" && v.is_none() {
            sent.push(None);
            continue;
        }
        if let Some(u) = upload.as_ref().and_then(|v| v.get(i)) {
            sent.push(Some((x, u / peak)));
            label = if key == "disk-io" {
                format!(
                    "{} {label}   {} {}",
                    tr("读", "Read"),
                    tr("写", "Write"),
                    fmt(*u)
                )
            } else {
                format!("↓ {label}   ↑ {}", fmt(*u))
            };
        }
        bins[(x * 89.).round() as usize] = Some(format!(
            "{}   {}",
            (stamp - chrono::Duration::milliseconds((age * 1000.) as i64)).format("%H:%M:%S"),
            label
        ));
    }
    // Sparse samples still need a usable hover target within half a sample interval.
    let radius = (225. / width).clamp(1., 45.) as usize;
    let samples = bins.clone();
    for (i, bin) in bins.iter_mut().enumerate() {
        if bin.is_none() {
            *bin = (1..=radius).find_map(|r| {
                i.checked_sub(r)
                    .and_then(|k| samples[k].clone())
                    .or_else(|| samples.get(i + r).cloned().flatten())
            });
        }
    }
    let time = |f: f32| {
        (stamp - chrono::Duration::milliseconds((width * f * 1000.) as i64))
            .format("%H:%M:%S")
            .to_string()
    };
    v_flex()
        .gap_1()
        .child(
            div()
                .relative()
                .w_full()
                .h(px(66.))
                .bg(Hsla::from(rgb(color)).opacity(0.06))
                .rounded_md()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |b, (), window, _| {
                            for fraction in [0.25, 0.5, 0.75] {
                                let y = b.top() + b.size.height * fraction;
                                let mut grid = PathBuilder::stroke(px(1.));
                                grid.move_to(point(b.left(), y));
                                grid.line_to(point(b.right(), y));
                                if let Ok(path) = grid.build() {
                                    window.paint_path(path, Hsla::from(rgb(color)).opacity(0.12));
                                }
                            }
                            for (line, tint) in [(points, color), (sent, 0x10b981)] {
                                let mut stroke = PathBuilder::stroke(px(1.6));
                                let mut area = PathBuilder::fill();
                                let mut last: Option<f32> = None;
                                for p in line.into_iter().chain([None]) {
                                    if let Some(x) = last
                                        && p.is_none_or(|(next, _)| (next - x) * width > 12.)
                                    {
                                        area.line_to(point(
                                            b.left() + b.size.width * x,
                                            b.bottom(),
                                        ));
                                        area.close();
                                        last = None;
                                    }
                                    if let Some((x, y)) = p {
                                        let pos = point(
                                            b.left() + b.size.width * x,
                                            b.bottom() - px(2.) - (b.size.height - px(4.)) * y,
                                        );
                                        if last.is_none() {
                                            stroke.move_to(point(pos.x - px(1.), pos.y));
                                            area.move_to(point(pos.x, b.bottom()));
                                        }
                                        stroke.line_to(pos);
                                        area.line_to(pos);
                                        last = Some(x);
                                    }
                                }
                                if let Ok(path) = area.build() {
                                    window.paint_path(
                                        path,
                                        gpui_kit::linear_gradient(
                                            180.,
                                            gpui_kit::linear_color_stop(
                                                Hsla::from(rgb(tint)).opacity(0.24),
                                                0.,
                                            ),
                                            gpui_kit::linear_color_stop(
                                                Hsla::from(rgb(tint)).opacity(0.02),
                                                1.,
                                            ),
                                        ),
                                    );
                                }
                                if let Ok(path) = stroke.build() {
                                    window.paint_path(path, rgb(tint));
                                }
                            }
                        },
                    )
                    .size_full(),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_1()
                        .text_xs()
                        .text_color(Hsla::from(rgb(color)).opacity(0.85))
                        .child(if unit == "%" && peak <= 100. {
                            "100%".into()
                        } else {
                            fmt(peak)
                        }),
                )
                .child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .children(bins.into_iter().enumerate().map(|(i, label)| {
                            div()
                                .id((key, i))
                                .flex_1()
                                .h_full()
                                .when_some(label, |d, l| {
                                    d.tooltip(move |_, cx| {
                                        cx.new(|_| Tooltip::new(l.clone())).into()
                                    })
                                })
                        })),
                ),
        )
        .child(
            h_flex()
                .text_xs()
                .text_color(Hsla::from(rgb(0x8591a3)))
                .justify_between()
                .child(time(1.))
                .child(time(0.5))
                .child(time(0.)),
        )
}
fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
fn share(n: u64, total: u64) -> String {
    let p = percentage(n, total);
    if n == 0 {
        "0%".into()
    } else if p < 0.1 {
        "<0.1%".into()
    } else {
        format!("{p:.1}%")
    }
}
fn bar(p: f32) -> Div {
    div()
        .w_full()
        .h(px(5.))
        .rounded_full()
        .bg(Hsla::from(rgb(0x8195af)).opacity(0.18))
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative((p / 100.).clamp(0., 1.)))
                .bg(rgb(if p > 90. { 0xf38745 } else { 0x448afa })),
        )
}
fn latency(v: &[Option<f32>]) -> String {
    let a: Vec<_> = v.iter().flatten().copied().collect();
    if v.is_empty() {
        return "—".into();
    }
    let failed = 100. * (v.len() - a.len()) as f32 / v.len() as f32;
    let mut s = format!("{} {failed:.1}%", tr("探测无响应", "No response"));
    if !a.is_empty() {
        s.push_str(&format!(
            "    {}  {:.1} / {:.1} / {:.1} ms",
            tr("最小 / 平均 / 最大", "Min / avg / max"),
            a.iter().copied().fold(f32::MAX, f32::min),
            a.iter().sum::<f32>() / a.len() as f32,
            a.iter().copied().fold(0., f32::max)
        ));
    }
    let diff: Vec<_> = v
        .windows(2)
        .filter_map(|x| Some((x[1]? - x[0]?).abs()))
        .collect();
    if !diff.is_empty() {
        s.push_str(&format!(
            "    {} {:.1} ms",
            tr("抖动", "Jitter"),
            diff.iter().sum::<f32>() / diff.len() as f32
        ));
    }
    s
}
impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.valid(cx) {
            return div()
                .child(tr(
                    "连接已变更，请重新打开",
                    "Connection changed. Reopen the monitor.",
                ))
                .into_any_element();
        }
        if let Some(report) = &self.report {
            return self.frame(report.clone().into_any_element(), cx);
        }
        let owner = self.owner.read(cx);
        let Some(metrics) = owner.metrics.as_ref() else {
            return div().child("…").into_any_element();
        };
        let (now, m, h) = self.frozen.as_ref().map(|(t, m, h)| (*t, m, h)).unwrap_or((
            Instant::now(),
            metrics,
            &owner.trends,
        ));
        let mut top = h_flex().gap_2().child(div().flex_1().truncate().child(
            if self.terminal.read(cx).is_connected() {
                String::new()
            } else {
                tr("离线快照", "Offline snapshot").to_string()
            },
        ));
        let mut body = v_flex().gap_2().pb_4();
        let span = self.span;
        if matches!(self.page, Page::Storage(_)) {
            let mut tabs = h_flex().gap_1();
            for (io, label) in [
                (false, tr("空间与目录", "Storage")),
                (true, tr("磁盘 I/O", "Disk I/O")),
            ] {
                tabs = tabs.child(
                    Button::new(label)
                        .small()
                        .outline()
                        .label(label)
                        .when(self.io.active == io, |b| b.primary())
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if d.io.active == io {
                                return;
                            }
                            d.io.active = io;
                            d.frozen = None;
                            d.refresh(cx);
                            cx.notify();
                        })),
                );
            }
            top = h_flex().gap_1().child(tabs).child(div().flex_1());
        }
        if !matches!(self.page, Page::Storage(_)) || self.io.active {
            if matches!(self.page, Page::System) {
                top = top
                    .child(
                        Button::new("monitor-diagnostics")
                            .small()
                            .ghost()
                            .icon(IconName::Activity)
                            .label(tr("系统诊断", "System diagnostics"))
                            .disabled(!self.terminal.read(cx).is_connected())
                            .on_click(cx.listener(|d, _, w, cx| {
                                if d.report.is_some()
                                    || !d.valid(cx)
                                    || !d.terminal.read(cx).is_connected()
                                {
                                    return;
                                }
                                let weak = cx.weak_entity();
                                d.report = Some(diagnostics::Report::start(
                                    d.owner.clone(),
                                    d.terminal.clone(),
                                    d.generation,
                                    move |cx| {
                                        let _ = weak.update(cx, |d, cx| {
                                            d.report = None;
                                            cx.notify();
                                        });
                                    },
                                    cx,
                                ));
                                w.refresh();
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(visual::divider(cx)));
            }
            for (s, label) in [
                (60, tr("1 分钟", "1 min")),
                (300, tr("5 分钟", "5 min")),
                (900, tr("15 分钟", "15 min")),
            ] {
                top = top.child(
                    Button::new(label)
                        .small()
                        .outline()
                        .when(span == s, |b| b.primary())
                        .label(label)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.span = s;
                            cx.notify()
                        })),
                );
            }
            top = top.child(
                Button::new("pause-monitor")
                    .small()
                    .ghost()
                    .icon(if self.frozen.is_some() {
                        IconName::Play
                    } else {
                        IconName::Pause
                    })
                    .tooltip(if self.frozen.is_some() {
                        tr("继续", "Resume")
                    } else {
                        tr("暂停", "Pause")
                    })
                    .disabled(self.task.is_some() && !self.io.active)
                    .on_click(cx.listener(|d, _, _, cx| {
                        if d.frozen.take().is_some() {
                            d.refresh(cx)
                        } else {
                            let p = d.owner.read(cx);
                            d.frozen = p
                                .metrics
                                .clone()
                                .map(|m| (Instant::now(), m, p.trends.clone()));
                            d.poll = None;
                            d.temperatures.task = None;
                            d.previous.clear();
                        }
                        cx.notify()
                    })),
            );
        }
        let muted = cx.theme().muted_foreground;
        match &self.page {
            Page::System => {
                let [a, b, c] = m.load;
                let field = |key: &str| self.extra.get(key).cloned().unwrap_or_else(|| "—".into());
                body = body.child(
                    visual::detail_section(cx).child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .flex_wrap()
                            .child(metric(
                                tr("运行时间", "Uptime"),
                                format_uptime(m.uptime, &rust_i18n::locale()),
                                cx,
                            ))
                            .child(metric(
                                tr("负载 · 1 / 5 / 15 分钟", "Load · 1 / 5 / 15 min"),
                                format!("{a:.2}  {b:.2}  {c:.2}"),
                                cx,
                            ))
                            .child(metric(tr("进程", "Processes"), field("Processes"), cx))
                            .child(metric(
                                tr("运行 / 总线程", "Running / threads"),
                                field("Threads"),
                                cx,
                            )),
                    ),
                );
                body = body.child(
                    visual::detail_section(cx)
                        .gap_2()
                        .child(
                            h_flex()
                                .justify_between()
                                .child(heading(
                                    "CPU",
                                    self.cpu
                                        .or(m.cpu)
                                        .map_or("—".into(), |p| format!("{p:.1}%")),
                                    0x408aff,
                                ))
                                .when(!self.cores.is_empty(), |v| {
                                    v.child(
                                        Button::new("cores")
                                            .small()
                                            .ghost()
                                            .label(format!(
                                                "{} {}",
                                                tr("逻辑处理器", "Logical processors"),
                                                self.cores.len()
                                            ))
                                            .icon(if self.expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .on_click(cx.listener(|d, _, _, cx| {
                                                d.expanded = !d.expanded;
                                                cx.notify()
                                            })),
                                    )
                                }),
                        )
                        .child(chart(
                            "cpu",
                            h.cpu.recent(now, span).map(|(t, x)| (t, *x)).collect(),
                            span,
                            "%",
                            0x408aff,
                            now,
                            None,
                        ))
                        .child(div().text_sm().text_color(muted).child(self.info.clone()))
                        .when(self.expanded, |v| {
                            let cols = if self.size.width >= px(700.) { 4 } else { 2 };
                            v.child(
                                v_flex()
                                    .id("cpu-cores")
                                    .max_h(px(148.))
                                    .gap_2()
                                    .overflow_y_scrollbar()
                                    .children(self.cores.chunks(cols).map(|row| {
                                        h_flex().children(row.iter().map(|(name, p)| {
                                            h_flex()
                                                .w(relative(1. / cols as f32))
                                                .pr_3()
                                                .gap_1()
                                                .text_sm()
                                                .child(name.clone())
                                                .child(div().flex_1().child(bar(*p)))
                                                .child(
                                                    div()
                                                        .w(px(52.))
                                                        .text_right()
                                                        .child(format!("{p:.1}%")),
                                                )
                                        }))
                                    })),
                            )
                        }),
                );
                let mut cards = h_flex().items_stretch().gap_2().flex_wrap();
                for (i, key, name, val, color) in [
                    (0, "memory", tr("内存", "Memory"), m.memory, 0x9565eb),
                    (1, "swap", tr("交换", "Swap"), m.swap, 0xee9942),
                ] {
                    if let Some((used, total)) = val {
                        let mut card = visual::detail_section(cx)
                            .flex_1()
                            .min_w(px(245.))
                            .gap_2()
                            .child(heading(
                                name,
                                format!("{:.1}%", percentage(used, total)),
                                color,
                            ))
                            .child(format!("{} / {}", format_bytes(used), format_bytes(total)))
                            .when(total > 0, |v| {
                                v.child(chart(
                                    key,
                                    h.ram.recent(now, span).map(|(t, x)| (t, x[i])).collect(),
                                    span,
                                    "%",
                                    color,
                                    now,
                                    None,
                                ))
                            });
                        let fields = if i == 0 {
                            vec![
                                (tr("可用", "Available"), field("MemAvailable:")),
                                (tr("缓存", "Cache"), field("Cached:")),
                                (tr("缓冲区", "Buffers"), field("Buffers:")),
                            ]
                        } else {
                            vec![(
                                tr("可用", "Available"),
                                format_bytes(total.saturating_sub(used)),
                            )]
                        };
                        for (k, value) in fields {
                            card = card.child(
                                h_flex()
                                    .justify_between()
                                    .text_sm()
                                    .child(div().text_color(muted).child(k))
                                    .child(div().whitespace_nowrap().child(value)),
                            );
                        }
                        cards = cards.child(card);
                    }
                }
                body = body.child(cards);
                if let Some(section) = self.temperature_view(now, cx) {
                    body = body.child(section);
                }
            }
            Page::Network(n) => {
                let samples: Vec<_> = h
                    .net
                    .get(n)
                    .into_iter()
                    .flat_map(|net| net.recent(now, span))
                    .collect();
                let rtt: Vec<_> = h.rtt.recent(now, span).map(|(t, v)| (t, *v)).collect();
                let latency_values: Vec<_> = rtt.iter().map(|(_, v)| *v).collect();
                let missing = latency_values
                    .iter()
                    .rev()
                    .take_while(|v| v.is_none())
                    .count();
                let last = h.rtt.0.iter().rev().find_map(|(_, v)| *v);
                let display = match (self.task.is_some(), missing, last) {
                    (true, _, v) => format!(
                        "{} · {}",
                        v.map_or("—".into(), |n| format!("{n:.1} ms")),
                        tr("测速中 · 上次值", "Testing · last value")
                    ),
                    (_, 3.., _) => tr("无响应", "No response").into(),
                    (_, 1.., Some(n)) => format!("{n:.1} ms · {}", tr("已过期", "Stale")),
                    (_, _, v) => v.map_or("—".into(), |n| format!("{n:.1} ms")),
                };
                let mut ssh = visual::detail_section(cx)
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(heading(
                                tr("SSH 往返延迟", "SSH round trip"),
                                display,
                                0x9565eb,
                            ))
                            .child(self.action(tr("测速", "Speed test"), cx)),
                    )
                    .child(chart("rtt", rtt, span, "ms", 0x9565eb, now, None))
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(latency(&latency_values)),
                    );
                if !self.status.is_empty() {
                    ssh = ssh.child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.status.clone())
                            .child(div().text_sm().text_color(muted).child(tr(
                                "本机 ↔ SSH 主机 · 双向各 8 MiB · 最长 45 秒",
                                "Local ↔ SSH host · 8 MiB each way · 45 s limit",
                            ))),
                    );
                }
                if self.task.is_some() {
                    let bytes = self.progress.load(Ordering::Relaxed) as usize;
                    let ratio = percentage((bytes.min(LIMIT * 2)) as u64, (LIMIT * 2) as u64);
                    ssh = ssh
                        .child(bar(ratio))
                        .child(div().text_sm().text_color(muted).child(format!(
                            "↓ {:.1} / 8 MiB      ↑ {:.1} / 8 MiB     {ratio:.0}%",
                            bytes.min(LIMIT) as f32 / 1048576.,
                            bytes.saturating_sub(LIMIT) as f32 / 1048576.
                        )));
                }
                body = body.child(ssh);
                let mut network =
                    visual::detail_section(cx).gap_2().child(
                        h_flex()
                            .justify_between()
                            .child(tr("网络接口", "Network interface"))
                            .when_some(self.nic.as_ref(), |v, picker| {
                                v.child(div().w(px(210.)).child(
                                    Select::new(picker).small().disabled(self.frozen.is_some()),
                                ))
                            }),
                    );
                let mut fields: Vec<_> = self.info.lines().collect();
                fields.sort_by_key(|v| {
                    if v.starts_with("IPv4") {
                        0
                    } else if v.starts_with("IPv6") {
                        2
                    } else if v.starts_with("MAC") {
                        4
                    } else if v.starts_with("MTU") {
                        3
                    } else {
                        1
                    }
                });
                for (i, pair) in fields.chunks(2).enumerate() {
                    network = network.child(h_flex().gap_2().flex_wrap().children(
                        pair.iter().enumerate().map(|(j, s)| {
                            div()
                                .w(relative(if j == 0 { 0.62 } else { 0.34 }))
                                .min_w(px(145.))
                                .text_sm()
                                .child(crate::dialog_input::selectable_text(
                                    ("nic-field", i * 2 + j),
                                    s,
                                ))
                        }),
                    ));
                }
                if let Some(nic) = m.interfaces.iter().find(|i| &i.name == n) {
                    let rx = samples.last().map_or(0, |(_, x)| x.down);
                    let tx = samples.last().map_or(0, |(_, x)| x.up);
                    network = network
                        .child(
                            h_flex()
                                .justify_between()
                                .flex_wrap()
                                .child(heading(
                                    tr("↓ 接收", "↓ Receive"),
                                    format!("{}/s", format_bytes(rx)),
                                    0x279ae5,
                                ))
                                .child(heading(
                                    tr("↑ 发送", "↑ Send"),
                                    format!("{}/s", format_bytes(tx)),
                                    0x10b981,
                                )),
                        )
                        .child(chart(
                            "traffic",
                            samples
                                .iter()
                                .map(|(t, x)| (*t, Some(x.down as f32)))
                                .collect(),
                            span,
                            "B/s",
                            0x279ae5,
                            now,
                            Some(samples.iter().map(|(_, x)| x.up as f32).collect()),
                        ))
                        .child(
                            h_flex()
                                .justify_between()
                                .text_sm()
                                .text_color(muted)
                                .child(network_total(
                                    "nic-received-total",
                                    tr("累计接收", "Received"),
                                    nic.received,
                                ))
                                .child(network_total(
                                    "nic-sent-total",
                                    tr("累计发送", "Sent"),
                                    nic.sent,
                                )),
                        );
                }
                body = body.child(network);
            }
            Page::Storage(_) if self.io.active => body = self.io_body(now, cx),
            Page::Storage(_) => {}
        }
        let content = if matches!(self.page, Page::Storage(_)) && !self.io.active {
            v_flex()
                .size_full()
                .min_h_0()
                .gap_2()
                .child(top)
                .child(div().flex_1().min_h_0().child(self.disk_view(cx)))
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .min_h_0()
                .gap_2()
                .child(top)
                .child(
                    div()
                        .id("monitor-scroll")
                        .test_support()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(body),
                )
                .into_any_element()
        };
        self.frame(content, cx)
    }
}
impl Detail {
    fn frame(&self, content: AnyElement, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .id("monitor-body")
            .test_support()
            .aria_value(format!(
                "{} s · {}",
                self.span,
                if self.frozen.is_some() {
                    tr("已暂停", "Paused")
                } else {
                    tr("实时", "Live")
                }
            ))
            .relative()
            .size_full()
            .min_h_0()
            .gap_2()
            .child(content)
            .child(
                visual::resize_corner(cx)
                    .id("detail-resize")
                    .test_support()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .on_drag(Resize, |_, _, _, cx| cx.new(|_| Empty)),
            )
            .on_drag_move(cx.listener(|d, e: &DragMoveEvent<Resize>, w, cx| {
                let p = e.event.position;
                let v = w.viewport_size();
                d.size = size(
                    (p.x * 2. - v.width + px(40.)).clamp(px(520.), v.width.max(px(520.))),
                    (p.y * 2. - v.height).clamp(px(290.), v.height.max(px(290.))),
                );
                d.surface.remember(d.size);
                w.refresh();
                cx.notify();
            }))
            .into_any_element()
    }
}
impl Detail {
    fn action(&self, label: &'static str, cx: &Context<Self>) -> Div {
        h_flex().gap_2().child(
            Button::new("task")
                .tooltip(tr(
                    "本机与 SSH 主机间双向测速，各 8 MiB，最长 45 秒",
                    "SSH speed test, 8 MiB each way, up to 45 s",
                ))
                .small()
                .primary()
                .disabled(self.frozen.is_some() || !self.terminal.read(cx).is_connected())
                .label(if self.task.is_some() {
                    tr("取消", "Cancel")
                } else {
                    label
                })
                .on_click(cx.listener(|d, _, _, cx| {
                    if d.task.take().is_some() {
                        d.status = tr("已取消", "Canceled").into();
                        cx.notify()
                    } else {
                        d.run(cx)
                    }
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_and_axes() {
        assert_eq!(group_digits(3237696), "3,237,696");
        assert_eq!(share(1, 10001), "<0.1%");
        assert_eq!(share(0, 10), "0%");
        assert_eq!(axis_peak(557.8 * 1024., "B/s"), 600. * 1024.);
        assert_eq!(axis_peak(56.5, "ms"), 60.);
        assert_eq!(axis_peak(1.73 * 1048576., "B/s"), 2. * 1048576.);
    }
    #[test]
    fn cpu_handles_resets_and_stalls() {
        assert_eq!(
            delta([0; 5], [25, 25, 25, 25, 0]),
            Some([25., 25., 25., 25., 0.])
        );
        assert!(delta([1; 5], [1; 5]).is_none());
        assert!(delta([10; 5], [1; 5]).is_none());
    }
    #[test]
    fn jitter_skips_missing_pairs() {
        let s = latency(&[Some(5.), Some(10.), None, Some(55.)]);
        assert!(s.contains("25.0%"));
        assert!(s.ends_with("5.0 ms"));
        assert!(latency(&[None]).contains("100.0%"));
    }
    #[test]
    fn window_clips_history() {
        let now = Instant::now();
        let mut series = Series::default();
        series.push(3);
        assert_eq!(series.recent(now + Duration::from_secs(61), 60).count(), 0);
        assert_eq!(series.recent(now + Duration::from_secs(61), 300).count(), 1);
    }
}
