//! Visible-view sampling. A timer only invalidates the view, never starts a remote job.
use super::*;
use crate::monitor::{detail::chart, format_bytes};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

#[derive(Default, Clone, Debug)]
pub(super) struct Sample {
    cpu: Option<f64>,
    memory: Option<u64>,
    counters: [Option<u64>; 4],
    tasks: Option<u64>,
    hot: [u8; 2],
}
fn bytes(s: &str) -> Option<u64> {
    let s = s.trim();
    let n = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let v = s[..n].trim().parse::<f64>().ok()?;
    let unit = s[n..].to_ascii_lowercase();
    let pow = match unit.as_str() {
        "" | "b" => 0,
        "kb" | "kib" => 1,
        "mb" | "mib" => 2,
        "gb" | "gib" => 3,
        "tb" | "tib" => 4,
        "pb" | "pib" => 5,
        _ => return None,
    };
    let n = v * if unit.contains('i') {
        1024_f64
    } else {
        1000_f64
    }
    .powi(pow);
    (n.is_finite() && n >= 0.).then_some(n as u64)
}
fn pair(v: &Value) -> [Option<u64>; 2] {
    let mut fields = v.as_str().unwrap_or_default().split('/');
    [fields.next().and_then(bytes), fields.next().and_then(bytes)]
}
pub(super) fn parse(line: &str) -> Option<(String, Sample)> {
    let row: Value = serde_json::from_str(line).ok()?;
    let id = row["ID"]
        .as_str()
        .filter(|s| s.len() == 64)
        .or_else(|| row["Container"].as_str())?;
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [rx, tx] = pair(&row["NetIO"]);
    let [read, write] = pair(&row["BlockIO"]);
    let cpu = row["CPUPerc"]
        .as_str()
        .and_then(|s| s.trim().strip_suffix('%')?.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.);
    let memory = pair(&row["MemUsage"])[0];
    let percent = row["MemPerc"]
        .as_str()
        .and_then(|s| s.strip_suffix('%')?.parse::<f64>().ok());
    Some((
        id.into(),
        Sample {
            cpu,
            memory,
            counters: [rx, tx, read, write],
            tasks: row["PIDs"].as_str().and_then(|v| v.parse().ok()),
            hot: [
                u8::from(cpu.is_some_and(|v| v >= 100.)),
                u8::from(percent.is_some_and(|v| v >= 85.)),
            ],
        },
    ))
}

#[derive(PartialEq, Clone)]
pub(super) struct Source {
    pub engine: Engine,
    pub instance: String,
    pub id: Option<String>,
    pub local: bool,
    pub elevated: bool,
}
impl Source {
    pub(super) fn command(&self) -> String {
        let docker = self.engine.command();
        let id = shell_quote(self.id.as_deref().unwrap_or_default());
        let mut cmd = format!(
            r#"exec 2>/dev/null
[ "$({docker} info --format '{{{{.ID}}}}')" = {} ] || exit 1
{docker} stats --no-stream --no-trunc --format '{{{{json .}}}}' {} || exit 1
"#,
            shell_quote(&self.instance),
            if self.id.is_some() {
                id.clone()
            } else {
                String::new()
            }
        );
        if self.local && self.id.is_some() {
            cmd.push_str(&format!(
                "id={id}\npid=$({docker} inspect --format '{{{{.State.Pid}}}}' \"$id\") || exit 0\n"
            ));
            cmd.push_str(include_str!("cgroup.sh"));
        }
        format!("sh -c {}", shell_quote(&cmd))
    }
}

#[derive(Default)]
pub(super) struct Samples {
    key: Option<(Source, u64, u64)>,
    pending: bool,
    paused: bool,
    expanded: bool,
    epoch: u64,
    rows: HashMap<String, Sample>,
    history: VecDeque<(Instant, Sample)>,
    extra: HashMap<String, u64>,
    failed: bool,
}
impl Samples {
    fn ingest(&mut self, text: &str, now: Instant) {
        let mut rows = HashMap::new();
        self.extra.clear();
        for line in text.lines() {
            if let Some((id, mut sample)) = parse(line) {
                if let Some(prev) = self.rows.get(&id) {
                    for (n, last) in sample.hot.iter_mut().zip(prev.hot) {
                        if *n != 0 {
                            *n = last.saturating_add(1)
                        }
                    }
                }
                rows.insert(id, sample);
            } else if let Some((k, v)) = line.split_once(' ')
                && let Ok(value) = v.parse()
            {
                self.extra.insert(k.into(), value);
            }
        }
        self.rows = rows;
        if let Some(id) = self.key.as_ref().and_then(|k| k.0.id.as_ref()) {
            self.failed = !self.rows.contains_key(id);
            if let Some(row) = self.rows.get(id) {
                self.history
                    .retain(|(ts, _)| now.duration_since(*ts) <= Duration::from_secs(60));
                self.history.push_back((now, row.clone()));
            } else {
                self.history.clear();
            }
        }
    }
    pub fn poll(
        view: &Entity<Self>,
        access: &Entity<DockerAccess>,
        source: Source,
        w: &mut Window,
        cx: &mut App,
    ) {
        let Some((generation, epoch)) = access.read(cx).sample_key(source.elevated, cx) else {
            if view.read(cx).key.is_some() || !view.read(cx).failed {
                view.update(cx, |s, _| {
                    *s = Self {
                        epoch: s.epoch + 1,
                        failed: true,
                        ..Default::default()
                    }
                })
            }
            return;
        };
        let detail = source.id.is_some();
        let key = (source, generation, epoch);
        if view.read(cx).key.as_ref() != Some(&key) {
            view.update(cx, |s, _| {
                *s = Self {
                    epoch: s.epoch + 1,
                    key: Some(key.clone()),
                    ..Default::default()
                }
            });
        }
        let s = view.read(cx);
        let token = s.epoch;
        if s.pending || s.paused || !w.is_window_active() || (!detail && w.has_active_dialog(cx)) {
            return;
        }
        let rx = access.read(cx).exec(key.0.command(), key.0.elevated, cx);
        view.update(cx, |s, _| s.pending = true);
        let weak = view.downgrade();
        let access = access.downgrade();
        let window = w.window_handle();
        let timeout = cx.background_executor().timer(Duration::from_secs(10));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let output = if let Some(rx) = rx {
                tokio::select! {
                r=rx=>r.ok().and_then(Result::ok).filter(|out|out.len()<=RESULT_LIMIT),
                _=timeout=>None
                }
            } else {
                None
            };
            let valid = weak
                .update(cx, |s, cx| {
                    if s.epoch != token {
                        return false;
                    }
                    if !s.paused
                        && access
                            .upgrade()
                            .and_then(|a| a.read(cx).sample_key(key.0.elevated, cx))
                            == Some((generation, epoch))
                    {
                        s.ingest(output.as_deref().unwrap_or_default(), Instant::now());
                    }
                    true
                })
                .unwrap_or(false);
            if !valid {
                return;
            }
            let _ = window.update(cx, |_, w, _| w.refresh());
            executor
                .timer(Duration::from_millis(if detail && output.is_some() {
                    500
                } else {
                    3000
                }))
                .await;
            if weak
                .update(cx, |s, _| {
                    if s.epoch == token {
                        s.pending = false
                    }
                })
                .is_ok()
            {
                let _ = window.update(cx, |_, w, _| w.refresh());
            }
        })
        .detach();
    }
    pub fn value(&self, row: &Summary, column: usize) -> Option<f64> {
        if row.container.state != "running" {
            return None;
        }
        let s = self.rows.get(&row.container.id)?;
        if column == 2 {
            s.cpu
        } else {
            s.memory.map(|n| n as f64)
        }
    }
    pub fn cell(&self, row: &Summary, col: usize, width: f32) -> Div {
        let v = self.value(row, col);
        let text = match v {
            None => "—".to_owned(),
            Some(n) if col == 2 => format!("{n:.1}%"),
            Some(n) => format_bytes(n as u64),
        };
        DockerOverview::table_cell(width, text).when(
            v.is_some()
                && self
                    .rows
                    .get(&row.container.id)
                    .is_some_and(|s| s.hot[col - 2] >= 3),
            |cell| {
                cell.text_color(rgb(if col == 2 && v.unwrap_or_default() >= 200. {
                    0xe65442
                } else {
                    0xe58925
                }))
            },
        )
    }
}
pub fn cpu_limit(container: &Value) -> Option<f64> {
    container["nano_cpu"]
        .as_u64()
        .filter(|cpus| *cpus > 0)
        .map(|cpus| cpus as f64 / 1_000_000_000.)
        .or_else(|| {
            let quota = container["cpu_quota"].as_u64().filter(|quota| *quota > 0)?;
            let period = container["cpu_period"]
                .as_u64()
                .filter(|period| *period > 0)
                .unwrap_or(100_000);
            Some(quota as f64 / period as f64)
        })
}

fn rate(prev: Option<u64>, current: Option<u64>, secs: f64) -> Option<u64> {
    if !(0.1..=12.).contains(&secs) {
        return None;
    }
    Some((current?.checked_sub(prev?)? as f64 / secs) as u64)
}
pub(super) fn panel(view: &Entity<Samples>, config: &Value, id: &str, cx: &App) -> Div {
    let s = view.read(cx);
    let pause = view.clone();
    let toggle = view.clone();
    let mut body = visual::detail_section(cx).gap_2().child(
        h_flex()
            .justify_between()
            .child(visual::detail_heading(
                IconName::Activity,
                t!("Resources · 1 min"),
                cx,
            ))
            .child(
                Button::new("stats-pause")
                    .small()
                    .ghost()
                    .label(if s.paused { t!("Resume") } else { t!("Pause") })
                    .on_click(move |_, w, cx| {
                        pause.update(cx, |s, _| s.paused = !s.paused);
                        w.refresh()
                    }),
            ),
    );
    let Some(row) = s.rows.get(id) else {
        return body.child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(if s.failed {
                    t!("Resource metrics unavailable")
                } else {
                    t!("Sampling…")
                }),
        );
    };
    let now = s.history.back().expect("detail sample has a timestamp").0;
    let series = |get: fn(&Sample) -> Option<f32>| {
        let mut values = vec![(60., None)];
        values.extend(
            s.history
                .iter()
                .map(|(ts, r)| (now.duration_since(*ts).as_secs_f32(), get(r))),
        );
        values
    };
    let cpu = row
        .cpu
        .map(|v| format!("{v:.1}% · {:.2} {}", v / 100., t!("cores")))
        .unwrap_or("—".into());
    let mut memory = row.memory.map(format_bytes).unwrap_or("—".into());
    if let Some(limit) = config["memory"].as_u64().filter(|n| *n > 0) {
        memory.push_str(&format!(" / {}", format_bytes(limit)));
        if let Some(n) = row.memory {
            memory.push_str(&format!(" · {:.1}%", 100. * n as f64 / limit as f64))
        }
    }
    let mut limits = Vec::new();
    if let Some(limit) = cpu_limit(config) {
        limits.push(format!("CPU ≤ {limit:.2} {}", t!("cores")))
    }
    if let Some(set) = config["cpuset"].as_str().filter(|v| !v.is_empty()) {
        limits.push(format!("CPU set {set}"))
    }
    if let Some(tasks) = row.tasks {
        limits.push(format!("{} {tasks}", t!("Tasks")))
    }
    body = body.child(
        h_flex()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(format!("CPU  {cpu}"))
                    .child(chart(
                        "container-cpu",
                        series(|r| r.cpu.map(|v| v as f32)),
                        60,
                        "%",
                        0x438aff,
                        now,
                        None,
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(format!("{}  {memory}", t!("Memory")))
                    .child(chart(
                        "container-memory",
                        series(|r| r.memory.map(|v| v as f32 / 1048576.)),
                        60,
                        " MiB",
                        0x9565eb,
                        now,
                        None,
                    )),
            ),
    );
    let speed = |i: usize| {
        s.history
            .iter()
            .rev()
            .nth(1)
            .and_then(|(ts, r)| {
                rate(
                    r.counters[i],
                    row.counters[i],
                    now.duration_since(*ts).as_secs_f64(),
                )
            })
            .map(|v| format!("{}/s", format_bytes(v)))
            .unwrap_or("—".into())
    };
    body = body.child(
        h_flex()
            .flex_wrap()
            .gap_3()
            .text_sm()
            .child(format!(
                "{}  ↓ {}   ↑ {}",
                t!("Network"),
                speed(0),
                speed(1)
            ))
            .child(format!(
                "{}  {}   {}  {}",
                t!("Read"),
                speed(2),
                t!("Write"),
                speed(3)
            )),
    );
    body = body.child(
        h_flex()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(limits.join("  ·  ")),
            )
            .when(!s.extra.is_empty(), |v| {
                v.child(
                    Button::new("stats-extra")
                        .small()
                        .ghost()
                        .label(if s.expanded {
                            "▴ cgroup"
                        } else {
                            "▾ cgroup"
                        })
                        .on_click(move |_, w, cx| {
                            toggle.update(cx, |s, _| s.expanded = !s.expanded);
                            w.refresh()
                        }),
                )
            }),
    );
    if s.expanded {
        let mut fields = Vec::new();
        for (key, label) in [
            ("cache", t!("Cache")),
            ("swap", t!("Swap")),
            ("oom_kill", t!("OOM kills")),
            ("nr_throttled", t!("Throttled periods")),
            ("throttled_usec", t!("Throttled time")),
        ] {
            if let Some(&n) = s.extra.get(key) {
                let value = match key {
                    "cache" | "swap" => format_bytes(n),
                    "throttled_usec" => format!("{:.2} s", n as f64 / 1e6),
                    _ => n.to_string(),
                };
                fields.push(format!("{label}  {value}"))
            }
        }
        body = body.child(h_flex().gap_3().flex_wrap().text_sm().children(fields));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn docker_units_and_reset() {
        assert_eq!(bytes("1.5 GiB"), Some(1610612736));
        assert_eq!(bytes("1.5MB"), Some(1500000));
        assert_eq!(bytes("--"), None);
        assert_eq!(rate(Some(200), Some(100), 1.), None);
        assert_eq!(rate(Some(200), Some(500), 2.), Some(150));
        assert_eq!(rate(None, Some(500), 2.), None);
        assert_eq!(
            cpu_limit(&serde_json::json!({"cpu_quota":150000,"cpu_period":100000})),
            Some(1.5)
        );
    }
    #[::core::prelude::v1::test]
    fn sustained_pressure_and_missing_data() {
        let id = "b".repeat(64);
        let data=serde_json::json!({"ID":id,"CPUPerc":"212.5%","MemUsage":"512MiB / 1GiB","MemPerc":"50%","NetIO":"1kB / 2MB","BlockIO":"0B / 1GB","PIDs":"6"}).to_string();
        let mut samples = Samples::default();
        for _ in 0..3 {
            samples.ingest(&data, Instant::now());
        }
        let r = &samples.rows[&id];
        assert_eq!(r.hot, [3, 0]);
        assert_eq!(r.tasks, Some(6));
        assert_eq!(r.memory, Some(512 << 20));
        assert_eq!(
            r.counters,
            [Some(1000), Some(2000000), Some(0), Some(1000000000)]
        );
        samples.ingest("", Instant::now());
        assert!(samples.rows.is_empty());
    }
}

#[cfg(all(test, unix))]
#[::core::prelude::v1::test]
fn kernel_metrics_require_matching_container() {
    use std::{fs, process::Command};
    let root = tempfile::tempdir().unwrap();
    let id = "a".repeat(64);
    let read = |cg: String| {
        fs::write(root.path().join("membership"), cg).unwrap();
        let script = include_str!("cgroup.sh")
            .replace("/proc/$pid/cgroup", "membership")
            .replace("/sys/fs/cgroup", "./sys");
        let out = Command::new("sh")
            .args(["-c", &script])
            .env("id", &id)
            .env("pid", "42")
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let mut s = Samples::default();
        s.ingest(&String::from_utf8(out.stdout).unwrap(), Instant::now());
        s.extra
    };
    let group = format!("user.slice/docker-{id}.scope");
    let dir = root.path().join("sys").join(&group);
    fs::create_dir_all(&dir).unwrap();
    for (key, value) in [
        ("memory.events", "oom_kill 3"),
        ("memory.stat", "file 42"),
        ("memory.swap.current", "8"),
        ("cpu.stat", "nr_throttled 9\nthrottled_usec 123"),
    ] {
        fs::write(dir.join(key), value).unwrap();
    }
    let stats = read(format!("0::/{group}\n"));
    assert_eq!(stats["cache"], 42);
    assert_eq!(stats["swap"], 8);
    assert_eq!(stats["oom_kill"], 3);
    assert_eq!(stats["nr_throttled"], 9);
    assert_eq!(stats["throttled_usec"], 123);
    assert!(read("0::/\n".into()).is_empty());
    assert!(read(format!("0::/{}\n", group.replace(&id, &"b".repeat(64)))).is_empty());
    let dir = root.path().join("sys/memory/docker").join(&id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("memory.stat"), "cache 16").unwrap();
    fs::write(dir.join("memory.memsw.usage_in_bytes"), "4096").unwrap();
    fs::write(dir.join("memory.usage_in_bytes"), "1024").unwrap();
    let stats = read(format!("4:memory:/docker/{id}\n"));
    assert_eq!(stats["cache"], 16);
    assert_eq!(stats["swap"], 3072);
    assert!(!stats.contains_key("oom_kill"));
}
