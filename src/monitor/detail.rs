use super::*;
use crate::workspace::shell_quote;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{Div, PathBuilder, Pixels, Size, canvas, point, size};

fn tr(a: &'static str, b: &'static str) -> &'static str {
    if rust_i18n::locale().starts_with("zh") {
        a
    } else {
        b
    }
}
#[derive(Clone, Default)]
pub(super) struct Trends {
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
    fn recent(&self, now: Instant, span: u64) -> impl Iterator<Item = (f32, &T)> {
        self.0.iter().filter_map(move |(t, v)| {
            let age = now.saturating_duration_since(*t).as_secs_f32();
            (age <= span as f32).then_some((age, v))
        })
    }
}
pub(super) enum Page {
    System,
    Network(String),
    Storage(MountUsage),
}
#[derive(Clone)]
struct Resize;
struct Detail {
    owner: Entity<MonitorPanel>,
    terminal: Entity<Terminal>,
    generation: u64,
    page: Page,
    size: Size<Pixels>,
    span: u64,
    frozen: Option<(Instant, SystemMetrics, Trends)>,
    poll: Option<Task<()>>,
    task: Option<Task<()>>,
    info: String,
    previous: HashMap<String, [u64; 5]>,
    cores: Vec<String>,
    expanded: bool,
    status: String,
    path: String,
    entries: Vec<(u64, String)>,
    sudo: bool,
}
impl MonitorPanel {
    pub(super) fn show_detail(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.terminal.clone() else {
            return;
        };
        let generation = terminal.read(cx).session_generation();
        let owner = cx.entity();
        let (title, path) = match &page {
            Page::System => (tr("系统监控", "System monitor"), String::new()),
            Page::Network(_) => (tr("网络与延迟", "Network and latency"), String::new()),
            Page::Storage(m) => (
                tr("文件系统与目录占用", "Filesystem and directory usage"),
                m.path.clone(),
            ),
        };
        let detail = cx.new(|cx| {
            let mut d = Detail {
                owner,
                terminal,
                generation,
                page,
                size: size(px(750.), px(520.)),
                span: 60,
                frozen: None,
                poll: None,
                task: None,
                info: String::new(),
                previous: HashMap::new(),
                cores: vec![],
                expanded: false,
                status: String::new(),
                path,
                entries: vec![],
                sudo: false,
            };
            d.refresh(cx);
            d
        });
        window.open_dialog(cx, move |dialog, w, cx| {
            let dim = detail.read(cx).size;
            let view = detail.clone();
            let close = view.clone();
            dialog
                .title(title)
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
                    })
                })
                .content(move |body, w, _| {
                    body.h(dim
                        .height
                        .min((w.viewport_size().height - px(140.)).max(px(120.))))
                        .child(view.clone())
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
        self.cores.clear();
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
                        self.cores
                            .push(format!("{}  {:.1}%", k, 100. - p[2] - p[3]));
                    }
                }
            } else if let Some(v) = words.next() {
                stats.push(match k {
                    "Threads" => format!(
                        "{} {}",
                        tr("运行线程 / 总线程", "Running / total threads"),
                        v
                    ),
                    "Processes" => format!("{} {}", tr("进程", "Processes"), v),
                    _ => format!(
                        "{} {}",
                        match k {
                            "Cached:" => tr("缓存", "Cached"),
                            "Buffers:" => tr("缓冲", "Buffers"),
                            _ => tr("可用", "Available"),
                        },
                        format_bytes(v.parse::<u64>().unwrap_or(0).saturating_mul(1024))
                    ),
                });
            }
        }
        self.info = stats.join("     ");
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let cmd = match &self.page {
            Page::System => SYSTEM.into(),
            Page::Network(n) => format!(
                r#"n={}
for f in operstate address mtu; do printf '%s  ' "$f"; cat "/sys/class/net/$n/$f" || echo —; done
ip -o addr show dev "$n" 2>/dev/null | awk '{{print $3,$4}}'"#,
                shell_quote(n)
            ),
            Page::Storage(m) => format!(
                r#"p={}
LC_ALL=C; export LC_ALL
if command -v findmnt >/dev/null; then
  findmnt -n -T "$p" -o SOURCE,FSTYPE,VFS-OPTIONS | awk '{{split($NF,a,","); print $1,"  ",$2,"  ",a[1]}}'
else
  df -PT "$p" | awk 'END{{print $1,"  ",$2}}'
fi
df -Pi "$p" | awk 'END{{print "Inodes  "$3" / "$2"   "$5}}'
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
                                for line in s.lines() {
                                    if let (Page::Storage(m), Some(nums)) =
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
                                            Some(("operstate", v)) => {
                                                format!("{}  {v}", tr("状态", "State"))
                                            }
                                            Some(("address", v)) => format!("MAC  {v}"),
                                            Some(("mtu", v)) => format!("MTU  {v}"),
                                            _ if line.ends_with(" ro") => {
                                                format!("{}  {}", line, tr("只读", "Read only"))
                                            }
                                            _ if line.ends_with(" rw") => {
                                                format!("{}  {}", line, tr("可读写", "Read/write"))
                                            }
                                            _ => line.to_string(),
                                        };
                                        lines.push(value);
                                    }
                                }
                                d.info = lines.join("     ");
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
fn parse_du(data: &[u8], path: &str) -> (Vec<(u64, String)>, bool) {
    let mut rows = vec![];
    let mut complete = true;
    let mut total = false;
    // BusyBox du lacks --null and byte units. Keep its format explicit.
    let (data, separator, unit) = match data.strip_prefix(b"KiB\n") {
        Some(rest) => (rest, '\n', 1024),
        None => (data, '\0', 1),
    };
    for line in data.split_inclusive(|b| *b == separator as u8) {
        let Some((size, name)) = std::str::from_utf8(line)
            .ok()
            .and_then(|s| s.strip_suffix(separator))
            .and_then(|s| s.split_once('\t'))
            .and_then(|(s, n)| Some((s.parse::<u64>().ok()?.checked_mul(unit)?, n)))
        else {
            complete = false;
            continue;
        };
        if name == path {
            total = true;
            continue;
        }
        if std::path::Path::new(name).parent() != Some(std::path::Path::new(path))
            || name.chars().any(char::is_control)
            || name.ends_with("/.")
            || name.ends_with("/..")
        {
            complete = false;
            continue;
        }
        rows.push((size, name.to_owned()));
    }
    rows.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    (rows, complete && total)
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
        let scan = matches!(self.page, Page::Storage(_));
        let path = self.path.clone();
        let cmd = if scan {
            format!(
                r#"LC_ALL=C; export LC_ALL
if du --version 2>/dev/null | grep -q GNU; then
    {0}du -x -B1 --max-depth=1 --null -- {1}
else
    echo KiB
    {0}du -x -k -d 1 -- {1}
fi"#,
                if self.sudo { "sudo -n -- " } else { "" },
                shell_quote(&path)
            )
        } else {
            "head -c 8388608 /dev/urandom".to_string()
        };
        self.entries.clear();
        self.status = if scan {
            tr("正在分析当前目录…", "Scanning directory…")
        } else {
            tr("正在测试下载…", "Testing download…")
        }
        .into();
        cx.notify();
        self.task = Some(cx.spawn(async move |weak, cx| {
            let seconds = if scan { 120 } else { 45 };
            let timeout = cx.background_executor().timer(Duration::from_secs(seconds));
            let mut data = vec![];
            let operation = async {
                let start = Instant::now();
                let mut stream = writer.stream_stdout(cmd)?;
                let mut count = 0;
                let limit = if scan { 4 * 1024 * 1024 } else { LIMIT };
                while let Some(chunk) = stream.recv().await {
                    let bytes = chunk?;
                    count += bytes.len();
                    if count > limit {
                        bail!(tr("超过数据上限", "Data limit exceeded"))
                    }
                    if scan {
                        data.extend_from_slice(&bytes);
                    }
                }
                if scan {
                    return Ok(String::new());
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
                writer.probe_upload()?.await??;
                Ok(format!("↓ {down:.2} Mbps     ↑ {:.2} Mbps", speed(start)))
            };
            let result: anyhow::Result<String> = tokio::select! {
                _ = timeout => Err(anyhow::anyhow!(tr("操作超时","Timed out"))),
                r = operation => r
            };
            let _ = weak.update(cx, |d, cx| {
                d.task = None;
                d.status = result.unwrap_or_else(|e| e.to_string());
                if scan {
                    let (rows, ok) = parse_du(&data, &path);
                    d.entries = rows;
                    d.status = if ok && d.status.is_empty() {
                        format!("{} {}", d.entries.len(), tr("个子目录", "subdirectories"))
                    } else {
                        let hint = tr(
                            "结果不完整，请检查权限和 du 支持",
                            "Partial result. Check permissions and du support.",
                        );
                        format!("{}  {}", hint, d.status)
                    };
                }
                cx.notify();
            });
        }));
    }
}
fn chart(
    key: &'static str,
    values: Vec<(f32, Option<f32>)>,
    span: u64,
    unit: &'static str,
    color: u32,
    now: Instant,
) -> Div {
    let peak = if unit == "%" {
        100.
    } else {
        values.iter().filter_map(|x| x.1).fold(1., f32::max)
    };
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
    for (age, v) in values {
        let x = (1. - age / span as f32).clamp(0., 1.);
        points.push(v.map(|n| (x, (n / peak).clamp(0., 1.))));
        let label = v.map(fmt).unwrap_or_else(|| "—".into());
        bins[(x * 89.).round() as usize] = Some(format!(
            "{}   {}",
            (stamp - chrono::Duration::milliseconds((age * 1000.) as i64)).format("%H:%M:%S"),
            label
        ));
    }
    // Sparse samples still need a usable hover target within half a sample interval.
    let radius = (225 / span).min(4) as usize;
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
    div()
        .relative()
        .w_full()
        .h(px(68.))
        .bg(Hsla::from(rgb(color)).opacity(0.06))
        .rounded_md()
        .child(
            canvas(
                |_, _, _| (),
                move |b, (), window, _| {
                    let mut path = PathBuilder::stroke(px(1.6));
                    let mut prev = None;
                    for p in points {
                        if let Some((x, y)) = p {
                            let pos = point(
                                b.left() + b.size.width * x,
                                b.bottom() - px(2.) - (b.size.height - px(4.)) * y,
                            );
                            if prev.is_none_or(|v| (x - v) * span as f32 > 12.) {
                                path.move_to(pos);
                                path.line_to(point(pos.x - px(1.), pos.y));
                            }
                            path.line_to(pos);
                            prev = Some(x);
                        } else {
                            prev = None
                        }
                    }
                    if let Ok(p) = path.build() {
                        window.paint_path(p, rgb(color));
                    }
                },
            )
            .size_full(),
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
                            d.tooltip(move |_, cx| cx.new(|_| Tooltip::new(l.clone())).into())
                        })
                })),
        )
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
                m.hostname.clone()
            } else {
                format!("{} · {}", m.hostname, tr("离线快照", "Offline snapshot"))
            },
        ));
        let mut body = v_flex().gap_2().pb_4();
        let span = self.span;
        if !matches!(self.page, Page::Storage(_)) {
            for (s, label) in [(60, "60 s"), (300, "5 min"), (900, "15 min")] {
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
                    .outline()
                    .label(if self.frozen.is_some() {
                        tr("继续", "Resume")
                    } else {
                        tr("暂停", "Pause")
                    })
                    .disabled(self.task.is_some())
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
                            d.previous.clear();
                        }
                        cx.notify()
                    })),
            );
        }
        match &self.page {
            Page::System => {
                let [a, b, c] = m.load;
                body = body.child(
                    visual::detail_section(cx)
                        .gap_2()
                        .child(format!(
                            "{}  {}        {}  {a:.2}   {b:.2}   {c:.2}",
                            tr("运行时间", "Uptime"),
                            format_uptime(m.uptime, &rust_i18n::locale()),
                            tr("负载 (1 / 5 / 15 分钟)", "Load (1 / 5 / 15 min)")
                        ))
                        .child(format!(
                            "CPU   {}",
                            m.cpu.map_or("—".into(), |p| format!("{p:.1}%"))
                        ))
                        .child(chart(
                            "cpu",
                            h.cpu.recent(now, span).map(|(t, x)| (t, *x)).collect(),
                            span,
                            "%",
                            0x408aff,
                            now,
                        ))
                        .child(self.info.clone())
                        .when(!self.cores.is_empty(), |v| {
                            v.child(
                                Button::new("cores")
                                    .small()
                                    .outline()
                                    .label(format!(
                                        "{}  {}  {}",
                                        if self.expanded { "▾" } else { "▸" },
                                        tr("逻辑处理器", "Logical processors"),
                                        self.cores.len()
                                    ))
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.expanded = !d.expanded;
                                        cx.notify()
                                    })),
                            )
                        })
                        .when(self.expanded, |v| {
                            v.children(self.cores.chunks(4).map(|row| {
                                h_flex().children(
                                    row.iter().map(|s| div().w(relative(0.25)).child(s.clone())),
                                )
                            }))
                        }),
                );
                for (i, key, name, val, color) in [
                    (0, "memory", tr("内存", "Memory"), m.memory, 0x9565eb),
                    (1, "swap", tr("交换", "Swap"), m.swap, 0xee9942),
                ] {
                    if let Some((used, total)) = val {
                        body = body.child(
                            visual::detail_section(cx)
                                .gap_2()
                                .child(format!(
                                    "{name}     {} / {}     {:.1}%",
                                    format_bytes(used),
                                    format_bytes(total),
                                    percentage(used, total)
                                ))
                                .when(total > 0, |v| {
                                    v.child(chart(
                                        key,
                                        h.ram.recent(now, span).map(|(t, x)| (t, x[i])).collect(),
                                        span,
                                        "%",
                                        color,
                                        now,
                                    ))
                                }),
                        );
                    }
                }
            }
            Page::Network(n) => {
                let mut picker = h_flex().flex_wrap().gap_1();
                for (i, nic) in m.interfaces.iter().enumerate() {
                    let name = nic.name.clone();
                    picker = picker.child(
                        Button::new(("nic", i))
                            .small()
                            .outline()
                            .when(&name == n, |b| b.primary())
                            .label(name.clone())
                            .disabled(self.frozen.is_some())
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.page = Page::Network(name.clone());
                                d.info.clear();
                                d.refresh(cx);
                                cx.notify()
                            })),
                    );
                }
                body = body.child(
                    visual::detail_section(cx)
                        .gap_2()
                        .child(picker)
                        .child(self.info.clone()),
                );
                if let Some(net) = h.net.get(n) {
                    let samples: Vec<_> = net.recent(now, span).collect();
                    body = body.child(
                        visual::detail_section(cx)
                            .gap_2()
                            .child(format!(
                                "{}    {}",
                                tr("SSH 往返延迟", "SSH round trip"),
                                m.latency.map_or("—".into(), |l| format!("{l:.1} ms"))
                            ))
                            .child(chart(
                                "rtt",
                                samples.iter().map(|(t, x)| (*t, x.latency)).collect(),
                                span,
                                "ms",
                                0x9565eb,
                                now,
                            ))
                            .child(latency(
                                &samples.iter().map(|(_, x)| x.latency).collect::<Vec<_>>(),
                            )),
                    );
                    if let Some(nic) = m.interfaces.iter().find(|i| &i.name == n) {
                        for (key, title, total, color, down) in [
                            (
                                "rx",
                                tr("↓ 接收", "↓ Receive"),
                                nic.received,
                                0x279ae5,
                                true,
                            ),
                            ("tx", tr("↑ 发送", "↑ Send"), nic.sent, 0x10b981, false),
                        ] {
                            let rate = |x: &NetworkSample| if down { x.down } else { x.up };
                            body = body.child(
                                visual::detail_section(cx)
                                    .gap_1()
                                    .child(format!(
                                        "{title}   {}/s      {} {}",
                                        format_bytes(samples.last().map_or(0, |(_, x)| rate(x))),
                                        tr("累计", "Total"),
                                        format_bytes(total)
                                    ))
                                    .child(chart(
                                        key,
                                        samples
                                            .iter()
                                            .map(|(t, x)| (*t, Some(rate(x) as f32)))
                                            .collect(),
                                        span,
                                        "B/s",
                                        color,
                                        now,
                                    )),
                            );
                        }
                    }
                }
                let hint = tr(
                    "本机 ↔ 当前 SSH 主机，每个方向 8 MiB，最长 45 秒。测速和延迟均与所选网卡无关。",
                    "Local ↔ SSH host, 8 MiB each way, 45 s limit. Speed and latency are independent of the selected interface.",
                );
                body = body.child(
                    visual::detail_section(cx)
                        .gap_2()
                        .child(self.action(tr("SSH 测速", "SSH speed test"), cx))
                        .child(hint),
                );
            }
            Page::Storage(mount) => {
                let used = mount.total.saturating_sub(mount.available);
                let p = percentage(used, mount.total);
                top = top.child(
                    Button::new("refresh-disk")
                        .small()
                        .outline()
                        .label(tr("刷新容量", "Refresh capacity"))
                        .on_click(cx.listener(|d, _, _, cx| d.refresh(cx))),
                );
                body = body.child(
                    visual::detail_section(cx)
                        .gap_2()
                        .child(mount.path.clone())
                        .child(self.info.clone())
                        .child(format!(
                            "{} {}    {} {}    {} {}    {p:.1}%",
                            tr("总量", "Total"),
                            format_bytes(mount.total),
                            tr("已用及保留", "Used + reserved"),
                            format_bytes(used),
                            tr("可用", "Available"),
                            format_bytes(mount.available)
                        ))
                        .child(bar(p)),
                );
                let busy = self.task.is_some();
                let tools = h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("parent")
                            .small()
                            .outline()
                            .disabled(busy || self.path == mount.path)
                            .label(tr("上一级", "Parent"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                if let Some(p) = std::path::Path::new(&d.path).parent() {
                                    d.path = p.display().to_string();
                                    d.sudo = false;
                                    d.run(cx)
                                }
                            })),
                    )
                    .child(
                        Button::new("files")
                            .small()
                            .outline()
                            .label(tr("在文件中打开", "Open in Files"))
                            .on_click(cx.listener(|d, _, w, cx| {
                                let action =
                                    ProcessAction::Files(d.terminal.entity_id(), d.path.clone());
                                let owner = d.owner.clone();
                                w.defer(cx, move |w, cx| {
                                    w.close_dialog(cx);
                                    owner.update(cx, |p, cx| p.process_action(action, w, cx));
                                });
                            })),
                    )
                    .child(
                        Button::new("sudo-du")
                            .small()
                            .outline()
                            .when(self.sudo, |b| b.primary())
                            .disabled(busy)
                            .label(if self.sudo { "✓ sudo -n" } else { "sudo -n" })
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.sudo = !d.sudo;
                                cx.notify()
                            })),
                    );
                let hint = tr(
                    "仅列出同一文件系统的直接子目录，按占用排序。双击深入，最长分析 120 秒。",
                    "Immediate subdirectories on this filesystem, largest first. Double-click to drill down. 120 s limit.",
                );
                let mut list = visual::detail_section(cx)
                    .gap_2()
                    .child(self.path.clone())
                    .child(tools)
                    .child(self.action(tr("分析目录", "Analyze directory"), cx))
                    .child(hint);
                let max = self.entries.first().map_or(1, |e| e.0);
                for (i, (bytes, name)) in self.entries.iter().take(500).enumerate() {
                    let target = name.clone();
                    list = list.child(
                        v_flex()
                            .id(("dir", i))
                            .gap_1()
                            .cursor_pointer()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().flex_1().truncate().child(name.clone()))
                                    .child(format_bytes(*bytes)),
                            )
                            .child(bar(percentage(*bytes, max)))
                            .on_click(cx.listener(move |d, e: &gpui_kit::ClickEvent, _, cx| {
                                if e.click_count() == 2 {
                                    d.path = target.clone();
                                    d.sudo = false;
                                    d.run(cx)
                                }
                            })),
                    );
                }
                if self.entries.len() > 500 {
                    list = list.child(tr("仅展示最大的 500 项", "Showing 500 largest entries"));
                }
                body = body.child(list);
            }
        }
        v_flex()
            .id("monitor-body")
            .test_support()
            .relative()
            .size_full()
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
            .child(
                visual::resize_corner(cx)
                    .id("detail-resize")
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
                w.refresh();
                cx.notify();
            }))
            .into_any_element()
    }
}
impl Detail {
    fn action(&self, label: &'static str, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_2()
            .child(
                Button::new("task")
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
            .child(div().flex_1().child(self.status.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn directory_output_is_scoped_and_sorted() {
        let (busybox, ok) = parse_du(b"KiB\n4\t/tmp/name with space\n8\t/tmp\n", "/tmp");
        assert!(ok);
        assert_eq!(busybox, vec![(4096, "/tmp/name with space".to_string())]);
        let (v, ok) = parse_du(b"10\t/var/a b\0Twenty\t/var/b\0\xff\0\0", "/var");
        assert!(!ok);
        assert_eq!(v, vec![(10, "/var/a b".to_owned())]);
        let (v, ok) = parse_du(b"1\t/a\x0032\t/b\x0040\t/\0", "/");
        assert!(ok);
        assert_eq!(v[0].1, "/b");
        let (v, ok) = parse_du(b"9\t/foo/../etc\x008\t/foo/a\x002\t/foo/c", "/foo");
        assert!(!ok);
        assert_eq!(v.len(), 1);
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
