use super::*;
use std::collections::BTreeMap;

const COMMAND: &str = include_str!("io.sh");
type Identity = (u32, u64);
#[derive(Default)]
struct Sample {
    uptime: f64,
    disks: BTreeMap<String, [u64; 5]>,
    processes: HashMap<Identity, (u64, u64, String)>,
    partial: bool,
}
fn parse(text: &str) -> Option<Sample> {
    let mut sample = Sample {
        partial: true,
        ..Default::default()
    };
    for line in text.lines() {
        let mut fields = line.splitn(6, ' ');
        match fields.next()? {
            "T" => sample.uptime = fields.next()?.parse().ok()?,
            "D" => {
                let name = fields.next()?;
                let mut counters = [0; 5];
                let mut numbers = line.split_whitespace().skip(2);
                for n in &mut counters {
                    *n = numbers.next()?.parse().ok()?;
                }
                sample.disks.insert(name.into(), counters);
            }
            "P" => {
                let pid = fields.next()?.parse().ok()?;
                let start = fields.next()?.parse().ok()?;
                let read = fields.next()?.parse().ok()?;
                let write = fields.next()?.parse().ok()?;
                sample
                    .processes
                    .insert((pid, start), (read, write, fields.next()?.into()));
            }
            "M" => sample.partial = line != "M 0 0",
            _ => {}
        }
    }
    (sample.uptime.is_finite() && sample.uptime > 0.).then_some(sample)
}

#[derive(Clone, Copy, Default)]
struct Rate {
    read: u64,
    write: u64,
    iops: f64,
    busy: f64,
}
fn rate(old: [u64; 5], new: [u64; 5], secs: f64) -> Option<Rate> {
    let mut delta = [0; 5];
    for i in 0..5 {
        delta[i] = new[i].checked_sub(old[i])?;
    }
    // The kernel reports sectors in units of 512 bytes, even on 4K devices.
    Some(Rate {
        read: (delta[0] as f64 * 512. / secs) as u64,
        write: (delta[1] as f64 * 512. / secs) as u64,
        iops: (delta[2] as f64 + delta[3] as f64) / secs,
        busy: (delta[4] as f64 / 10. / secs).min(100.),
    })
}
struct Usage {
    id: Identity,
    name: String,
    read: u64,
    write: u64,
}
#[derive(Default)]
pub(super) struct Io {
    pub(super) active: bool,
    previous: Option<Sample>,
    history: BTreeMap<String, Series<Rate>>,
    device: String,
    rows: Vec<Usage>,
    sort: usize,
    selected: Option<Identity>,
    error: bool,
    ready: bool,
}
impl Io {
    fn reset(&mut self) {
        self.ready = false;
        self.previous = None;
        self.rows.clear();
        self.selected = None;
    }
    fn ingest(&mut self, next: Sample) {
        self.ready = false;
        self.error = false;
        self.rows.clear();
        if !next.disks.contains_key(&self.device) {
            self.device.clear()
        }
        let Some(old) = self.previous.replace(next) else {
            return;
        };
        let current = self.previous.as_ref().unwrap();
        let secs = current.uptime - old.uptime;
        if !(0.1..=30.).contains(&secs) {
            self.history.clear();
            return;
        }
        self.ready = true;
        self.history
            .retain(|k, _| k.is_empty() || current.disks.contains_key(k));
        let mut total = Rate::default();
        let mut devices = 0;
        for (name, counters) in &current.disks {
            let Some(value) = old
                .disks
                .get(name)
                .and_then(|prev| rate(*prev, *counters, secs))
            else {
                self.history.remove(name);
                continue;
            };
            self.history.entry(name.clone()).or_default().push(value);
            total.read = total.read.saturating_add(value.read);
            total.write = total.write.saturating_add(value.write);
            total.iops += value.iops;
            total.busy = total.busy.max(value.busy);
            devices += 1;
        }
        if devices > 0 {
            self.history.entry(String::new()).or_default().push(total)
        } else {
            self.history.remove("");
        }

        for (&id, (r, w, name)) in &current.processes {
            let Some((a, b, _)) = old.processes.get(&id) else {
                continue;
            };
            let (Some(read), Some(write)) = (r.checked_sub(*a), w.checked_sub(*b)) else {
                continue;
            };
            if read != 0 || write != 0 {
                self.rows.push(Usage {
                    id,
                    name: name.clone(),
                    read: (read as f64 / secs) as u64,
                    write: (write as f64 / secs) as u64,
                });
            }
        }
        self.order()
    }
    fn order(&mut self) {
        self.rows.sort_unstable_by_key(|p| {
            (
                std::cmp::Reverse(match self.sort {
                    1 => p.read,
                    2 => p.write,
                    _ => p.read.saturating_add(p.write),
                }),
                p.id,
            )
        });
    }
}
impl Detail {
    pub(super) fn poll_io(&mut self, cx: &mut Context<Self>) {
        self.io.reset();
        self.io.error = false;
        self.poll = Some(cx.spawn(async move |weak, cx| {
            loop {
                let Ok(Some(rx)) = weak.update(cx, |d, cx| {
                    if !d.valid(cx) || !d.io.active || !d.terminal.read(cx).is_connected() {
                        return None;
                    }
                    Some(d.terminal.read(cx).exec(COMMAND.into()))
                }) else {
                    break;
                };
                let timer = cx.background_executor().timer(Duration::from_secs(8));
                let data = if let Some(rx) = rx {
                    tokio::select! {
                        out=rx=>out.ok().and_then(Result::ok).and_then(|s|parse(&s)),
                        _=timer=>None
                    }
                } else {
                    None
                };
                let failed = data.is_none();
                if weak
                    .update(cx, |d, cx| {
                        if !d.valid(cx) || !d.io.active {
                            return;
                        }
                        if let Some(sample) = data {
                            d.io.ingest(sample)
                        } else {
                            d.io.reset();
                            d.io.error = true;
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(if failed { 10 } else { 2 }))
                    .await;
            }
        }));
    }
}
fn speed(v: u64) -> String {
    format!("{}/s", format_bytes(v))
}
impl Detail {
    pub(super) fn io_body(&self, now: Instant, cx: &Context<Self>) -> Div {
        let io = &self.io;
        let muted = cx.theme().muted_foreground;
        let hint = |text: &'static str| div().text_sm().text_color(muted).child(text);
        let mut body = v_flex().gap_2().pb_4();
        if !self.terminal.read(cx).is_connected() {
            return body.child(hint(tr("连接已断开", "Disconnected")));
        }
        if io.error {
            return body.child(hint(tr(
                "无法读取 Linux 磁盘统计，稍后重试。",
                "Cannot read Linux disk statistics. Retrying shortly.",
            )));
        }
        let Some(sample) = &io.previous else {
            return body.child(hint(tr("正在采集磁盘数据…", "Sampling disk activity…")));
        };
        let mut disk = visual::detail_section(cx).gap_2();
        if sample.disks.is_empty() {
            disk = disk.child(hint(tr("未检测到可见的块设备", "No visible block devices")));
        } else {
            let mut devices = h_flex().gap_1().flex_wrap();
            for (i, name) in std::iter::once("")
                .chain(sample.disks.keys().map(String::as_str))
                .enumerate()
            {
                let label = if name.is_empty() {
                    tr("全部设备", "All devices")
                } else {
                    name
                };
                let key = name.to_owned();
                devices = devices.child(
                    Button::new(("io-device", i))
                        .small()
                        .outline()
                        .label(label.to_owned())
                        .when(io.device == key, |b| b.primary())
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.io.device = key.clone();
                            cx.notify()
                        })),
                );
            }
            disk = disk.child(devices);
            if io.ready
                && let Some(history) = io.history.get(&io.device)
                && let Some((last, v)) = history.0.back()
                && now.saturating_duration_since(*last) < Duration::from_secs(30)
            {
                let (read, write) = (0x279ae5, 0x10b981);
                let mut samples = vec![(self.span as f32, None)];
                let mut writes = vec![0.];
                let mut previous_age = None;
                for (age, p) in history.recent(now, self.span) {
                    if previous_age.is_some_and(|prev: f32| prev - age > 5.) {
                        samples.push((age + 0.1, None));
                        writes.push(0.);
                    }
                    previous_age = Some(age);
                    samples.push((age, Some(p.read as f32)));
                    writes.push(p.write as f32);
                }
                disk = disk
                    .child(
                        h_flex()
                            .flex_wrap()
                            .justify_between()
                            .gap_2()
                            .child(heading(tr("读取", "Read"), speed(v.read), read))
                            .child(heading(tr("写入", "Write"), speed(v.write), write))
                            .child(format!("{:.1} IOPS", v.iops))
                            .child(format!(
                                "{} {:.1}%",
                                if io.device.is_empty() {
                                    tr("最高忙碌率", "Peak device busy")
                                } else {
                                    tr("忙碌率", "Busy")
                                },
                                v.busy
                            )),
                    )
                    .child(chart(
                        "disk-io",
                        samples,
                        self.span,
                        "B/s",
                        read,
                        now,
                        Some(writes),
                    ));
            } else {
                disk = disk.child(hint(tr("等待第二次采样…", "Waiting for a second sample…")));
            }
        }
        body = body.child(disk);
        let mut header = h_flex().gap_1().flex_wrap().child(
            div()
                .flex_1()
                .child(tr("进程 I/O · 所有磁盘", "Process I/O · All disks")),
        );
        for (i, label) in [tr("总量", "Total"), tr("读取", "Read"), tr("写入", "Write")]
            .into_iter()
            .enumerate()
        {
            header = header.child(
                Button::new(("io-sort", i))
                    .label(label)
                    .small()
                    .outline()
                    .when(io.sort == i, |b| b.primary())
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.io.sort = i;
                        d.io.order();
                        cx.notify()
                    })),
            );
        }
        let mut list = visual::detail_section(cx)
            .gap_1()
            .child(header)
            .child(hint(tr(
                "当前用户可见的活跃进程，按速率显示前 20 项。双击查看详情。",
                "Top 20 visible active processes by rate. Double-click for details.",
            )));
        if sample.partial {
            list = list.child(hint(tr(
                "部分进程无读取权限或超出采样上限。",
                "Some processes were inaccessible or exceeded the sampling limit.",
            )))
        }
        if io.rows.is_empty() {
            return body.child(list.child(hint(if sample.processes.is_empty() {
                tr("无可读取的进程计数", "No readable process counters")
            } else {
                tr("暂无活跃进程数据", "No active process samples yet")
            })));
        }
        let line = |name: String, pid: String, r: String, w: String| {
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(div().w(px(70.)).child(pid))
                .child(div().w(px(112.)).text_right().child(r))
                .child(div().w(px(112.)).text_right().child(w))
        };
        list = list.child(
            line(
                tr("进程", "Process").into(),
                "PID".into(),
                tr("读取", "Read").into(),
                tr("写入", "Write").into(),
            )
            .text_sm()
            .text_color(muted),
        );
        for row in io.rows.iter().take(20) {
            let id = row.id;
            list = list.child(
                line(
                    row.name.clone(),
                    id.0.to_string(),
                    speed(row.read),
                    speed(row.write),
                )
                .id(("disk-pid", id.0 as usize))
                .cursor_pointer()
                .rounded_md()
                .when(io.selected == Some(id), |r| r.bg(visual::selected(cx)))
                .hover(|r| r.bg(visual::hover(cx)))
                .on_click(cx.listener(
                    move |d, e: &gpui_kit::ClickEvent, w, cx| {
                        if !d.valid(cx) {
                            return;
                        }
                        if e.click_count() == 2 && d.io.selected == Some(id) {
                            d.owner.update(cx, |owner, cx| {
                                owner.process_action(
                                    ProcessAction::MonitorPid(
                                        d.terminal.entity_id(),
                                        id.0,
                                        Some(id.1),
                                    ),
                                    w,
                                    cx,
                                )
                            });
                        }
                        d.io.selected = Some(id);
                        cx.notify();
                    },
                )),
            );
        }
        body.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{Io, parse};
    #[test]
    fn rates_and_pid_reuse() {
        let mut io = Io::default();
        io.ingest(parse("T 4\nD sda 1 2 3 4 5\nD vdb 0 0 0 0 0\nP 1 7 0 0 worker a\nP 8 2 0 0 old\nP 2 9 100 100 db\nM 0 0").unwrap());
        assert!(io.rows.is_empty() && io.history.is_empty());
        io.ingest(parse("T 6\nD sda 5 4 5 10 505\nD vdb 2 0 1 0 3000\nP 1 7 4096 0 worker a\nP 8 3 999999 99999 new\nP 2 9 100 8292 db\nM 2 0").unwrap());
        let device = io.history["sda"].0.back().unwrap().1;
        assert_eq!(
            (device.read, device.write, device.iops, device.busy),
            (1024, 512, 4., 25.)
        );
        let all = io.history[""].0.back().unwrap().1;
        assert_eq!(
            (all.read, all.write, all.iops, all.busy),
            (1536, 512, 4.5, 100.)
        );
        assert_eq!(io.rows.len(), 2);
        assert_eq!(io.rows[0].write, 4096);
        io.sort = 1;
        io.order();
        assert_eq!(io.rows[0].name, "worker a");
        assert_eq!(io.rows[0].read, 2048);
        assert!(io.ready);
        io.reset();
        io.ingest(parse("T 50\nD sda 99 99 99 99 99\nM 1 0").unwrap());
        assert!(!io.ready && io.rows.is_empty());
        assert_eq!(io.history["sda"].0.len(), 1);
        assert!(io.previous.unwrap().partial);
    }

    #[test]
    fn reset_and_missing_devices_do_not_spike() {
        let mut io = Io::default();
        for s in [
            "T 1\nD sda 5 5 1 2 3",
            "T 2\nD sda 6 7 1 2 3",
            "T 3\nD sda 1 2 1 2 3",
        ] {
            io.ingest(parse(s).unwrap());
        }
        assert!(io.history.is_empty());
        io.device = "sda".into();
        io.ingest(parse("T 5\nM 1 0").unwrap());
        assert!(io.device.is_empty());
        assert!(parse("T NaN").is_none());
        assert!(parse("T 5\nD sda 3").is_none());
    }
}
