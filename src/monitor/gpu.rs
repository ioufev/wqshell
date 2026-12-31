use super::*;
use detail::{chart, tr};
use gpui_kit::component::scroll::ScrollableElement as _;
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

mod linux;
use linux::parse;
const QUERY: &str = concat!(
    include_str!("gpu/linux.sh"),
    r#"
timeout 4 nvidia-smi --query-gpu=index,uuid,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit,driver_version,pci.bus_id,fan.speed,pstate --format=csv,noheader,nounits || :
"#
);
const PROCESSES: &str = r#"
echo '@@APPS'
timeout 4 nvidia-smi --query-compute-apps=gpu_uuid,pid,used_gpu_memory,process_name --format=csv,noheader,nounits || { echo unavailable; exit 0; }
echo '@@USERS'
ps -e -o pid=,user:32= 2>/dev/null || :
"#;
#[derive(Default)]
struct Device {
    index: String,
    id: String,
    name: String,
    load: Option<f32>,
    used: Option<u64>,
    total: Option<u64>,
    temp: Option<f32>,
    power: Option<f32>,
    limit: Option<f32>,
    driver: String,
    bus: String,
    fan: Option<f32>,
    state: String,
}
impl Device {
    fn npu(&self) -> bool {
        self.id.starts_with("Ascend-")
    }
    fn label(&self) -> String {
        if self.id.starts_with("GPU-") {
            format!("GPU {}", self.index)
        } else {
            self.index.clone()
        }
    }
}
struct Job {
    id: String,
    pid: u32,
    name: String,
    memory: Option<u64>,
    user: String,
}
#[derive(Default)]
struct Snapshot {
    cards: Vec<Device>,
    jobs: Vec<Job>,
    apps: bool,
}
fn metric(s: &str) -> Option<f32> {
    s.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.)
}
fn mib(s: &str) -> Option<u64> {
    s.parse::<u64>().ok()?.checked_mul(1048576)
}
fn parse_nvidia(text: &str) -> Snapshot {
    let mut data = Snapshot::default();
    let (cards, rest) = text.split_once("@@APPS\n").unwrap_or((text, ""));
    for line in cards.lines().take(128) {
        let f = line.split(',').map(str::trim).collect::<Vec<_>>();
        if f.len() != 13 || f[0].parse::<u32>().is_err() || !f[1].starts_with("GPU-") {
            continue;
        }
        data.cards.push(Device {
            index: f[0].into(),
            id: f[1].into(),
            name: f[2].into(),
            load: metric(f[3]).filter(|v| *v <= 100.),
            used: mib(f[4]),
            total: mib(f[5]).filter(|v| *v > 0),
            temp: metric(f[6]),
            power: metric(f[7]),
            limit: metric(f[8]),
            driver: f[9].into(),
            bus: f[10].into(),
            fan: metric(f[11]),
            state: f[12].into(),
        });
    }
    let Some((jobs, users)) = rest.split_once("@@USERS\n") else {
        return data;
    };
    data.apps = true;
    let users: HashMap<_, _> = users
        .lines()
        .filter_map(|s| {
            let mut f = s.split_whitespace();
            Some((f.next()?, f.next()?))
        })
        .collect();
    for line in jobs.lines().take(4096) {
        let mut f = line.splitn(4, ',').map(str::trim);
        if let (Some(uuid), Some(p), Some(mem), Some(name)) =
            (f.next(), f.next(), f.next(), f.next())
            && let Ok(pid) = p.parse::<u32>()
            && pid > 0
        {
            data.jobs.push(Job {
                id: uuid.into(),
                pid,
                name: name.rsplit('/').next().unwrap_or(name).into(),
                memory: mib(mem),
                user: users.get(p).copied().unwrap_or("—").into(),
            })
        }
    }
    data.jobs.sort_by_key(|job| std::cmp::Reverse(job.memory));
    data
}
struct Point {
    at: Instant,
    load: Option<f32>,
    ram: Option<f32>,
    power: Option<f32>,
}
#[derive(Default)]
pub(super) struct Sampler {
    generation: u64,
    last: Option<Instant>,
    pending: bool,
    stopped: bool,
    failures: u8,
    failed: bool,
    snapshot: Snapshot,
    history: HashMap<String, VecDeque<Point>>,
    open: Weak<Cell<bool>>,
}
fn display(n: Option<f32>, unit: &str) -> String {
    n.map(|n| format!("{n:.0}{unit}")).unwrap_or("—".into())
}
fn size(v: Option<u64>) -> String {
    v.map(format_bytes).unwrap_or("—".into())
}
impl MonitorPanel {
    pub(super) fn poll_gpu(&mut self, term: &Entity<Terminal>, cx: &mut Context<Self>) {
        let generation = term.read(cx).session_generation();
        let s = &mut self.gpu;
        if s.generation != generation {
            *s = Sampler {
                generation,
                ..Default::default()
            }
        }
        let opened = s.open.upgrade();
        let detailed = opened.is_some();
        if s.pending
            || s.stopped
            || opened.is_some_and(|p| p.get())
            || (!detailed && self.sampling != Sampling::Full)
            || s.last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(if detailed { 3 } else { 10 }))
        {
            return;
        }
        let cmd = if detailed {
            format!("{QUERY}{PROCESSES}")
        } else {
            QUERY.into()
        };
        let Some(rx) = term.read(cx).exec(cmd) else {
            return;
        };
        s.pending = true;
        s.last = Some(Instant::now());
        let id = term.entity_id();
        let timer = cx
            .background_executor()
            .timer(Duration::from_secs(if detailed { 17 } else { 13 }));
        cx.spawn(async move |panel, cx| {
            let result = tokio::select! {
                out = rx => out.ok().and_then(Result::ok).filter(|v| v.len() <= 2097152),
                _ = timer => None,
            };
            let _ = panel.update(cx, |p, cx| {
                if !p.terminal.as_ref().is_some_and(|t| {
                    t.entity_id() == id && t.read(cx).session_generation() == generation
                }) {
                    return;
                }
                let s = &mut p.gpu;
                s.pending = false;
                if s.open.upgrade().is_some_and(|pause| pause.get()) {
                    return;
                }
                let snapshot = result.as_deref().map(parse).unwrap_or_default();
                if snapshot.cards.is_empty() {
                    s.failures = s.failures.saturating_add(1);
                    s.stopped =
                        result.as_deref().is_some_and(|v| v.trim() == "absent") || s.failures >= 3;
                    s.failed = s.stopped;
                    cx.notify();
                    return;
                }
                let now = Instant::now();
                s.history
                    .retain(|id, _| snapshot.cards.iter().any(|c| c.id == *id));
                for c in &snapshot.cards {
                    let h = s.history.entry(c.id.clone()).or_default();
                    h.retain(|v| v.at.elapsed() < Duration::from_secs(900));
                    h.push_back(Point {
                        at: now,
                        load: c.load,
                        ram: c.used.zip(c.total).map(|(u, t)| percentage(u, t)),
                        power: c.power,
                    });
                }
                s.snapshot = snapshot;
                s.failures = 0;
                s.failed = false;
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn gpu_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cards = &self.gpu.snapshot.cards;
        if cards.is_empty() {
            return None;
        }

        let mut rows = vec![];
        if self.gpu.failed {
            rows.push(
                div()
                    .text_xs()
                    .child(tr("GPU 采集已暂停", "GPU sampling stopped"))
                    .into_any_element(),
            )
        } else {
            for npu in [false, true] {
                let loads = cards
                    .iter()
                    .filter(|c| c.npu() == npu)
                    .filter_map(|c| c.load)
                    .collect::<Vec<_>>();
                if !loads.is_empty() {
                    rows.push(render_usage(
                        if npu {
                            UsageResource::Npu(loads.len())
                        } else {
                            UsageResource::Gpu(loads.len())
                        },
                        loads.iter().sum::<f32>() / loads.len() as f32,
                        None,
                        cx,
                    ));
                }
            }
            let total = cards
                .iter()
                .filter_map(|c| c.used.zip(c.total))
                .try_fold((0u64, 0u64), |(u, t), (used, total)| {
                    Some((u.checked_add(used)?, t.checked_add(total)?))
                })
                .filter(|(_, t)| *t > 0);
            if let Some((u, t)) = total {
                rows.push(render_usage(
                    UsageResource::Vram,
                    percentage(u, t),
                    total,
                    cx,
                ))
            }
            if rows.is_empty() {
                rows.push(div().child(cards[0].name.clone()).into_any_element())
            }
        }
        let tip = cards
            .iter()
            .map(|c| {
                format!(
                    "#{} {} · {} · {} / {} · {} · {}",
                    c.index,
                    c.name,
                    display(c.load, "%"),
                    size(c.used),
                    size(c.total),
                    display(c.temp, "°C"),
                    display(c.power, " W")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            v_flex()
                .id("monitor-gpu")
                .cursor_pointer()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(if self.selection == Some(Selection::Gpu) {
                    visual::selected(cx)
                } else {
                    visual::surface(cx)
                })
                .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tip.clone())).into())
                .on_click(cx.listener(|m, e: &gpui_kit::ClickEvent, w, cx| {
                    m.pick(Selection::Gpu, e.click_count() as usize, w, cx)
                }))
                .children(rows)
                .into_any_element(),
        )
    }
    pub(super) fn open_gpu(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(term) = self.terminal.clone() else {
            return;
        };
        let id = term.entity_id();
        let generation = self.gpu.generation;
        let pause = Rc::new(Cell::new(false));
        let weak = Rc::downgrade(&pause);
        let owner = cx.weak_entity();
        let source = owner.clone();
        cx.defer(move |cx| {
            let _ = source.update(cx, |m, cx| {
                m.gpu.open = weak;
                m.gpu.last = None;
                m.gpu.stopped = false;
                m.poll_gpu(&term, cx);
            });
        });
        let selected = Rc::new(std::cell::RefCell::new(String::new()));
        let span = Rc::new(Cell::new(60u64));
        w.open_dialog(cx, move |d, w, _| {
            let pause = pause.clone();
            let selected = selected.clone();
            let span = span.clone();
            let owner = owner.clone();
            let h = (w.viewport_size().height - px(148.)).clamp(px(110.), px(580.));
            crate::overlay::panel(d)
                .title(tr("GPU / NPU 监控", "GPU / NPU monitor"))
                .width(px(740.))
                .content(move |body, _, cx| {
                    let Some(m) = owner.upgrade() else {
                        return body;
                    };
                    let panel = m.read(cx);
                    let s = &panel.gpu;
                    if s.generation != generation
                        || !panel
                            .terminal
                            .as_ref()
                            .is_some_and(|t| t.entity_id() == id && t.read(cx).is_connected())
                    {
                        return body.child(t!("Disconnected"));
                    }
                    let data = &s.snapshot;
                    let Some(card) = data
                        .cards
                        .iter()
                        .find(|c| c.id == *selected.borrow())
                        .or_else(|| data.cards.first())
                    else {
                        return body;
                    };
                    let mut header = h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(div().flex_1().child(card.name.clone()));
                    for minutes in [1usize, 5, 15] {
                        let span = span.clone();
                        header = header.child(
                            Button::new(("gpu-span", minutes))
                                .small()
                                .outline()
                                .when(span.get() == minutes as u64 * 60, |b| b.primary())
                                .label(format!("{minutes} min"))
                                .on_click(move |_, w, _| {
                                    span.set(minutes as u64 * 60);
                                    w.refresh()
                                }),
                        )
                    }
                    let paused = pause.clone();
                    let resume = owner.clone();
                    header = header.child(
                        Button::new("gpu-pause")
                            .small()
                            .ghost()
                            .label(if s.failed {
                                tr("重试", "Retry")
                            } else if paused.get() {
                                tr("继续", "Resume")
                            } else {
                                tr("暂停", "Pause")
                            })
                            .on_click(move |_, w, cx| {
                                let _ = resume.update(cx, |m, cx| {
                                    paused.set(!m.gpu.failed && !paused.get());
                                    m.gpu.stopped = false;
                                    m.gpu.last = None;
                                    if let Some(t) = m.terminal.clone() {
                                        m.poll_gpu(&t, cx)
                                    }
                                });
                                w.refresh()
                            }),
                    );
                    let mut tabs = h_flex().flex_wrap().gap_1();
                    if data.cards.len() > 1 {
                        for (i, c) in data.cards.iter().enumerate() {
                            let selected = selected.clone();
                            let uuid = c.id.clone();
                            tabs = tabs.child(
                                Button::new(("gpu-card", i))
                                    .small()
                                    .outline()
                                    .when(c.id == card.id, |b| b.primary())
                                    .label(format!("{} · {}", c.label(), display(c.load, "%")))
                                    .on_click(move |_, w, _| {
                                        *selected.borrow_mut() = uuid.clone();
                                        w.refresh()
                                    }),
                            )
                        }
                    }
                    let mut rows = v_flex().gap_2().child(header).child(tabs);
                    if s.failed {
                        return body.child(rows.child(tr(
                            "采集超时或驱动不可用，已暂停。",
                            "GPU sampling stopped. Check the driver.",
                        )));
                    }
                    let history = &s.history[&card.id];
                    let now = history.back().unwrap().at;
                    let span = span.get();
                    let series = |f: fn(&Point) -> Option<f32>| {
                        let mut values = vec![(span as f32, None)];
                        values.extend(
                            history
                                .iter()
                                .map(|p| (now.duration_since(p.at).as_secs_f32(), f(p)))
                                .filter(|(a, _)| *a < span as f32),
                        );
                        values
                    };
                    rows = rows.child(
                        visual::detail_section(cx)
                            .gap_1()
                            .child(format!(
                                "{}  {}     {}  {}{}",
                                if card.npu() { "AI Core" } else { "GPU" },
                                display(card.load, "%"),
                                tr("温度", "Temperature"),
                                display(card.temp, "°C"),
                                card.fan
                                    .map(|v| format!("     {}  {v:.0}%", tr("风扇", "Fan")))
                                    .unwrap_or_default()
                            ))
                            .when(
                                history.iter().any(|p| {
                                    p.load.is_some() && now.duration_since(p.at).as_secs() < span
                                }),
                                |r| {
                                    r.child(chart(
                                        "gpu-util",
                                        series(|p| p.load),
                                        span,
                                        "%",
                                        0x14b898,
                                        now,
                                        None,
                                    ))
                                },
                            ),
                    );
                    rows = rows.child(
                        h_flex()
                            .gap_2()
                            .when(card.total.is_some(), |r| {
                                r.child(
                                    visual::detail_section(cx)
                                        .flex_1()
                                        .min_w_0()
                                        .child(format!(
                                            "{}  {} / {}",
                                            t!("VRAM"),
                                            size(card.used),
                                            size(card.total)
                                        ))
                                        .child(chart(
                                            "gpu-ram",
                                            series(|p| p.ram),
                                            span,
                                            "%",
                                            0x9565eb,
                                            now,
                                            None,
                                        )),
                                )
                            })
                            .when(card.power.is_some(), |r| {
                                r.child(
                                    visual::detail_section(cx)
                                        .flex_1()
                                        .min_w_0()
                                        .child(format!(
                                            "{}  {} / {}",
                                            tr("功耗", "Power"),
                                            display(card.power, " W"),
                                            display(card.limit, " W")
                                        ))
                                        .child(chart(
                                            "gpu-power",
                                            series(|p| p.power),
                                            span,
                                            " W",
                                            0xff9922,
                                            now,
                                            None,
                                        )),
                                )
                            }),
                    );
                    rows = rows.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{} {}  ·  PCI {}  ·  {}  ·  {}",
                                tr("驱动", "Driver"),
                                card.driver,
                                card.bus,
                                card.state,
                                card.id
                            )),
                    );
                    if !card.id.starts_with("GPU-") {
                        return body.child(rows.id("gpu-content").max_h(h).overflow_y_scrollbar());
                    }
                    rows = rows.child(div().child(tr(
                        "计算进程 · 双击查看详情",
                        "Compute processes · double-click for details",
                    )));
                    let mut count = 0;
                    for job in data.jobs.iter().filter(|job| job.id == card.id) {
                        let pid = job.pid;
                        let m = owner.clone();
                        count += 1;
                        rows = rows.child(
                            h_flex()
                                .id(("gpu-pid", pid as usize))
                                .cursor_pointer()
                                .rounded_md()
                                .hover(|r| r.bg(visual::hover(cx)))
                                .px_2()
                                .py_1()
                                .child(div().flex_1().truncate().child(job.name.clone()))
                                .child(div().w(px(115.)).truncate().child(job.user.clone()))
                                .child(div().w(px(118.)).child(format!("PID {pid}")))
                                .child(size(job.memory))
                                .on_click(move |e, w, cx| {
                                    if e.click_count() == 2 {
                                        let _ = m.update(cx, |m, cx| {
                                            m.process_action(
                                                ProcessAction::MonitorPid(id, pid, None),
                                                w,
                                                cx,
                                            )
                                        });
                                    }
                                }),
                        );
                    }
                    if count == 0 {
                        rows = rows.child(if data.apps {
                            tr("没有可见的计算进程", "No visible compute processes")
                        } else {
                            tr("暂无进程数据", "Process data unavailable")
                        })
                    }
                    body.child(rows.id("gpu-content").max_h(h).overflow_y_scrollbar())
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    #[test]
    fn multiple_devices_and_partial_telemetry() {
        let d = parse(
            "0, GPU-a, A, 12, 1024, 8192, 40, 30, 90, 1, 2, N/A, P0\n1, GPU-b, B, [N/A], N/A, 0, N/A, 23, 50, 1, 3, 20, P2\n@@APPS\nGPU-b, 34, 200, /bin/a,b\n@@USERS\n34 tom\n",
        );
        assert_eq!(d.cards.len(), 2);
        assert!(d.cards[1].load.is_none() && d.cards[1].total.is_none());
        assert_eq!(d.jobs[0].name, "a,b");
        assert_eq!(d.jobs[0].user, "tom");
        assert_eq!(d.jobs[0].id, d.cards[1].id);
        assert!(!parse("absent").apps);
    }
}
