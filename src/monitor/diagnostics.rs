use super::*;
use detail::{Page, tr};

// Only on explicit request. A missing probe is not a successful check.
const CHECK: &str = r#"
export LC_ALL=C
if [ -r /proc/pressure/io ]; then
  awk '/^some / {split($2,a,"="); print "io",a[2]}' /proc/pressure/io
fi
if [ -d /run/systemd/system ] && units=$(systemctl --system list-units --type=service --state=failed --plain --no-legend --no-pager 2>/dev/null); then
  echo services
  printf '%s\n' "$units" | awk '$1 ~ /\.service$/ {print "failed",$1}'
fi
exit 0
"#;

#[derive(Clone)]
enum Target {
    System,
    Network(String),
    Disk(MountUsage),
    Io,
    Process(u32, u64),
    Journal(String),
}
type Finding = (String, Target);

fn sustained(samples: impl Iterator<Item = (f32, Option<f32>)>, limit: f32) -> bool {
    let mut count = 0;
    let mut oldest = 0.;
    let mut last = None;
    for (age, value) in samples {
        if last.unwrap_or(age) - age > 8. {
            count = 0;
        }
        if value.is_some_and(|v| v.is_finite() && v >= limit) {
            if count == 0 {
                oldest = age;
            }
            count += 1;
        } else {
            count = 0;
        }
        last = Some(age);
    }
    count >= 3 && last.is_some_and(|age| age <= 8. && oldest - age >= 10.)
}

fn findings(m: &SystemMetrics, h: &detail::Trends, now: Instant, probe: bool) -> Vec<Finding> {
    let mut rows = vec![];
    if now.saturating_duration_since(m.sampled_at) > Duration::from_secs(30) {
        return rows;
    }
    if sustained(h.cpu.recent(now, 30).map(|(a, v)| (a, *v)), 90.) {
        rows.push((
            tr("CPU 持续 ≥ 90%", "Sustained CPU ≥ 90%").into(),
            Target::System,
        ));
    }
    if let Some(n) = m.cores.filter(|n| *n > 0 && m.load[1] >= *n as f32 * 1.5) {
        rows.push((
            format!(
                "{} {:.2} · {} {}",
                tr("5 分钟负载", "5 min load"),
                m.load[1],
                n,
                tr("核", "cores")
            ),
            Target::System,
        ));
    }
    if sustained(h.ram.recent(now, 30).map(|(a, v)| (a, v[0])), 90.) {
        rows.push((
            tr("内存持续 ≥ 90%", "Sustained memory ≥ 90%").into(),
            Target::System,
        ));
    }
    for p in &m.processes {
        if let (Some(id), Some(hint)) = (&p.counter, p.pressure.hint()) {
            rows.push((
                format!("{} · PID {} · CPU {:.1}% · {}", p.name, id.pid, p.cpu, hint),
                Target::Process(id.pid, id.start),
            ));
        }
    }
    for disk in &m.mounts {
        let used = percentage(disk.total.saturating_sub(disk.available), disk.total);
        if used >= 90. {
            rows.push((
                format!(
                    "{} · {} {:.1}%",
                    disk.path,
                    tr("已用及保留", "Used + reserved"),
                    used
                ),
                Target::Disk(disk.clone()),
            ));
        }
    }
    if !probe && sustained(h.rtt.recent(now, 30).map(|(a, v)| (a, *v)), 250.) {
        rows.push((
            tr("SSH 往返延迟持续 ≥ 250 ms", "Sustained SSH RTT ≥ 250 ms").into(),
            Target::Network(
                m.interfaces
                    .first()
                    .map(|i| i.name.clone())
                    .unwrap_or_default(),
            ),
        ));
    }
    rows
}

fn probes(text: &str, rows: &mut Vec<Finding>) -> (bool, bool) {
    let mut io = false;
    let mut services = false;
    for line in text.lines() {
        if line == "services" {
            services = true;
        }
        if let Some(v) = line
            .strip_prefix("io ")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| (0.0..=100.).contains(v))
        {
            io = true;
            if v >= 20. {
                rows.push((
                    format!(
                        "{} {v:.1}%",
                        tr("I/O 等待压力（10 秒）", "I/O pressure (10 s)")
                    ),
                    Target::Io,
                ));
            }
        }
        if let Some(unit) = line.strip_prefix("failed ").filter(|u| {
            u.ends_with(".service") && !u.starts_with('-') && !u.contains(char::is_whitespace)
        }) {
            rows.push((
                format!("{} · {unit}", tr("服务失败", "Failed service")),
                Target::Journal(unit.into()),
            ));
        }
    }
    (io, services)
}

impl MonitorPanel {
    pub(super) fn diagnostic_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let available = self
            .terminal
            .as_ref()
            .is_some_and(|t| t.read(cx).is_connected())
            && self.metrics.is_some();
        Button::new("monitor-diagnostics")
            .auxiliary_tool()
            .xsmall()
            .icon(IconName::Activity)
            .tooltip(tr("系统诊断", "System diagnostics"))
            .disabled(!available)
            .on_click(cx.listener(|m, _, w, cx| {
                let Some(term) = m.terminal.clone() else {
                    return;
                };
                let generation = term.read(cx).session_generation();
                let owner = cx.entity();
                let title = format!(
                    "{} · {}",
                    tr("系统诊断", "System diagnostics"),
                    m.metrics.as_ref().map_or("", |m| &m.hostname)
                );
                let panel = cx.new(|_| Report {
                    owner,
                    term,
                    generation,
                    rows: vec![],
                    note: String::new(),
                    busy: false,
                });
                let initial = panel.clone();
                cx.defer(move |cx| initial.update(cx, |d, cx| d.scan(cx)));
                w.open_dialog(cx, move |d, w, cx| {
                    let view = panel.clone();
                    crate::overlay::panel(d)
                        .title(title.clone())
                        .centered()
                        .bg(visual::detail_canvas(cx))
                        .width(px(620.).min(w.viewport_size().width - px(40.)))
                        .content(move |body, _, _| body.child(view.clone()))
                });
            }))
    }
}
struct Report {
    owner: Entity<MonitorPanel>,
    term: Entity<Terminal>,
    generation: u64,
    rows: Vec<Finding>,
    note: String,
    busy: bool,
}
impl Report {
    fn valid(&self, cx: &App) -> bool {
        let t = self.term.read(cx);
        let m = self.owner.read(cx);
        t.is_connected()
            && t.session_generation() == self.generation
            && m.terminal.as_ref() == Some(&self.term)
            && m.session == Some(self.generation)
    }
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.valid(cx) {
            return;
        }
        let m = self.owner.read(cx);
        let Some(data) = m.metrics.as_ref() else {
            return;
        };
        self.rows = findings(data, &m.trends, Instant::now(), m.probe_busy.get() % 2 != 0);
        let mut missing = vec![];
        if data.sampled_at.elapsed() > Duration::from_secs(30) {
            missing.push(tr("监控数据已过期", "Stale metrics"));
        } else {
            let now = Instant::now();
            if !sustained(m.trends.ram.recent(now, 30).map(|(age, v)| (age, v[0])), 0.) {
                missing.push(tr("内存", "Memory"));
            }
            if data.mounts.is_empty() {
                missing.push(tr("磁盘", "Disk"));
            }
            if !sustained(m.trends.rtt.recent(now, 30).map(|(age, v)| (age, *v)), 0.)
                || m.probe_busy.get() % 2 != 0
            {
                missing.push("SSH RTT");
            }
            if data.cores.unwrap_or_default() == 0 {
                missing.push(tr("负载", "Load"));
            }
            if !data.processes.iter().any(|p| p.counter.is_some()) {
                missing.push(tr("进程", "Processes"));
            }
            if !sustained(m.trends.cpu.recent(now, 30).map(|(age, v)| (age, *v)), 0.) {
                missing.push("CPU");
            }
        }
        self.busy = true;
        self.note = tr("正在检查系统服务和 I/O…", "Checking services and I/O…").into();
        cx.notify();
        let rx = self.term.read(cx).exec(CHECK.into());
        let timer = cx.background_executor().timer(Duration::from_secs(8));
        cx.spawn(async move |weak, cx| {
            let out = if let Some(rx) = rx {
                tokio::select! {r=rx=>r.ok().and_then(Result::ok),_=timer=>None}
            } else {
                None
            };
            let _ = weak.update(cx, |d, cx| {
                d.busy = false;
                if d.valid(cx) {
                    let (io, services) = probes(out.as_deref().unwrap_or_default(), &mut d.rows);
                    if !io {
                        missing.push("I/O PSI");
                    }
                    if !services {
                        missing.push("systemd");
                    }
                    d.note = if missing.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "{} {}",
                            tr("未检查或不可用", "Unchecked or unavailable"),
                            missing.join(" · ")
                        )
                    };
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn open(&self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if !self.valid(cx) {
            cx.notify();
            return;
        }
        w.close_dialog(cx);
        if let Target::Journal(unit) = target {
            if let Err(e) =
                crate::docker_session::remote_logs(self.term.clone(), unit, Some(false), cx)
            {
                w.push_notification(Notification::error(e.to_string()), cx);
            }
            return;
        }
        self.owner.update(cx, |m, cx| match target {
            Target::Process(pid, start) => m.process_action(
                ProcessAction::MonitorPid(self.term.entity_id(), pid, Some(start)),
                w,
                cx,
            ),
            Target::Io => m.open_monitor(Page::Storage(None), true, w, cx),
            Target::Disk(d) => m.show_detail(Page::Storage(Some(d)), w, cx),
            Target::Network(n) => m.show_detail(Page::Network(n), w, cx),
            Target::System => m.show_detail(Page::System, w, cx),
            Target::Journal(_) => unreachable!(),
        });
    }
}
impl Render for Report {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.valid(cx) {
            return div()
                .child(tr(
                    "连接已更改，请重新打开诊断",
                    "Session changed. Reopen diagnostics.",
                ))
                .into_any_element();
        }
        let summary = if self.busy {
            tr("正在诊断…", "Checking…").to_string()
        } else if self.rows.is_empty() {
            tr("已有样本中未发现异常", "No issues in available samples").to_string()
        } else {
            format!(
                "{} · {}",
                tr("需要关注", "Needs attention"),
                self.rows.len()
            )
        };
        let check = Button::new("check-again")
            .small()
            .outline()
            .label(tr("重新检查", "Recheck"))
            .disabled(self.busy)
            .on_click(cx.listener(|d, _, _, cx| d.scan(cx)));
        let rows = self.rows.iter().enumerate().map(|(i, (msg, target))| {
            let label = match target {
                Target::System => tr("系统监控", "System"),
                Target::Process(..) => tr("进程详情", "Process"),
                Target::Network(_) => tr("网络监控", "Network"),
                Target::Disk(_) => tr("磁盘空间", "Disk"),
                Target::Io => "I/O",
                Target::Journal(_) => tr("服务日志", "Logs"),
            };
            let target = target.clone();
            let action = Button::new(("diagnostic", i))
                .small()
                .outline()
                .label(label)
                .on_click(cx.listener(move |d, _, w, cx| d.open(target.clone(), w, cx)));
            let icon = Icon::new(IconName::TriangleAlert)
                .small()
                .text_color(cx.theme().warning);
            visual::detail_section(cx).child(
                h_flex()
                    .gap_2()
                    .child(icon)
                    .child(div().flex_1().min_w_0().child(msg.clone()))
                    .child(action),
            )
        });
        let results = v_flex()
            .id("diagnostic-results")
            .max_h((w.viewport_size().height - px(240.)).max(px(120.)))
            .overflow_y_scroll()
            .gap_2()
            .children(rows);
        let help = tr(
            "按当前快照检查。CPU、内存与延迟需要至少 10 秒连续样本。",
            "Snapshot check. CPU, memory and latency require at least 10 s of continuous samples.",
        );
        let caption = || div().text_xs().text_color(cx.theme().muted_foreground);
        v_flex()
            .gap_2()
            .text_sm()
            .child(h_flex().justify_between().child(summary).child(check))
            .child(results)
            .child(caption().child(help))
            .when(!self.note.is_empty(), |v| {
                v.child(caption().child(self.note.clone()))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{super::parse_metrics, Target, detail, findings, probes, sustained};
    use std::time::Duration;
    #[test]
    fn rejects_spikes_gaps_missing_and_stale_samples() {
        let check =
            |ages: [f32; 3], values: [Option<f32>; 3]| sustained(ages.into_iter().zip(values), 90.);
        let hot = [Some(90.); 3];
        assert!(check([10., 5., 0.], hot));
        assert!(!check([10., 5., 0.], [Some(95.), None, Some(99.)]));
        assert!(!check([10., 5., 0.], [Some(95.), Some(40.), Some(99.)]));
        assert!(!check([15., 5., 0.], hot));
        assert!(!check([20., 15., 10.], hot));
        assert!(!check([2., 1., 0.], hot));
    }
    #[test]
    fn missing_probes_are_distinct_from_clean_results() {
        let mut rows = vec![];
        assert_eq!(
            probes("io NaN\nfailed -bad.service", &mut rows),
            (false, false)
        );
        assert_eq!(probes("io 19.99\nservices", &mut rows), (true, true));
        assert!(rows.is_empty());
        probes("io 20\nservices\nfailed backup@1.service", &mut rows);
        assert!(matches!(&rows[0].1, Target::Io));
        assert!(matches!(&rows[1].1,Target::Journal(s) if s=="backup@1.service"));
    }
    #[test]
    fn load_is_core_relative_and_disk_target_preserved() {
        let mut m=parse_metrics("hostname=nas\nos=Linux\nuptime=60\ncores=4\nload=9 6 2\nmount=10\t100\t/home dir\nmount=0\t0\t/zero\n").unwrap();
        let h = detail::Trends::default();
        let rows = findings(&m, &h, m.sampled_at, false);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0].1, Target::System));
        assert!(matches!(&rows[1].1,Target::Disk(d) if d.path=="/home dir"));
        m.cores = Some(8);
        assert_eq!(findings(&m, &h, m.sampled_at, false).len(), 1);
        assert!(findings(&m, &h, m.sampled_at + Duration::from_secs(31), false).is_empty());
    }
}
