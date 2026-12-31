use super::*;
use std::collections::BTreeMap;

const QUERY: &str = include_str!("temperature.sh");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Cpu,
    Disk,
    Board,
    Other,
}
impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Disk => tr("硬盘", "Drive"),
            Self::Board => tr("主板", "Board"),
            Self::Other => tr("其他", "Other"),
        }
    }
}
struct Reading {
    name: String,
    value: f32,
    max: Option<f32>,
    critical: Option<f32>,
}
impl Reading {
    fn severity(&self) -> u8 {
        if self.critical.is_some_and(|n| self.value >= n) {
            2
        } else if self.max.is_some_and(|n| self.value >= n) {
            1
        } else {
            0
        }
    }
}
type Groups = BTreeMap<Kind, Vec<Reading>>;
fn temperature(raw: &str) -> Option<f32> {
    raw.parse::<i32>()
        .ok()
        .filter(|n| (-40000..=150000).contains(n))
        .map(|n| n as f32 / 1000.)
}
fn classify(chip: &str, label: &str) -> Kind {
    let chip = chip.to_ascii_lowercase();
    let label = label.to_ascii_lowercase();
    if matches!(chip.as_str(), "nvme" | "drivetemp") {
        Kind::Disk
    } else if matches!(
        chip.as_str(),
        "coretemp"
            | "k10temp"
            | "zenpower"
            | "k8temp"
            | "x86_pkg_temp"
            | "cpu_thermal"
            | "cpu-thermal"
    ) || chip.starts_with("cpu")
        || label.starts_with("cpu")
    {
        Kind::Cpu
    } else if [
        "nct",
        "it87",
        "w83",
        "asus",
        "gigabyte",
        "asrock",
        "motherboard",
        "pch_",
    ]
    .iter()
    .any(|p| chip.starts_with(p))
        || label.starts_with("system")
        || label.starts_with("motherboard")
    {
        Kind::Board
    } else {
        Kind::Other
    }
}
fn parse(text: &str) -> Groups {
    let mut groups = Groups::new();
    let mut zones = Vec::new();
    for line in text.lines().take(256) {
        let fields = line.split('\t').collect::<Vec<_>>();
        let [source, chip, device, raw, max, crit, label] = fields.as_slice() else {
            continue;
        };
        let Some(value) = temperature(raw) else {
            continue;
        };
        let kind = classify(chip, label);
        let reading = Reading {
            name: if *source == "Z" {
                format!("{chip} · {device}")
            } else {
                format!("{chip} · {device} · {label}")
            },
            value,
            max: temperature(max).filter(|n| *n > 0.),
            critical: temperature(crit).filter(|n| *n > 0.),
        };
        match *source {
            "H" => groups.entry(kind).or_default().push(reading),
            "Z" => zones.push((kind, reading)),
            _ => {}
        }
    }
    // Thermal zones often expose the very same CPU package as hwmon.
    let has_cpu = groups.contains_key(&Kind::Cpu);
    for (kind, r) in zones {
        if kind == Kind::Cpu && has_cpu {
            continue;
        }
        if !groups
            .values()
            .flatten()
            .any(|v| v.name.split(" · ").next() == r.name.split(" · ").next() && v.value == r.value)
        {
            groups.entry(kind).or_default().push(r);
        }
    }
    groups
}
#[derive(Default)]
pub(super) struct Sensors {
    pub(super) task: Option<Task<()>>,
    groups: Groups,
    trend: BTreeMap<Kind, Series<Option<f32>>>,
    expanded: bool,
    selected: Option<Kind>,
}
impl Sensors {
    fn record(&mut self, groups: Groups) {
        for kind in groups.keys() {
            self.trend.entry(*kind).or_default();
        }
        for (kind, series) in &mut self.trend {
            series.push(
                groups
                    .get(kind)
                    .and_then(|r| r.iter().map(|r| r.value).reduce(f32::max)),
            );
        }
        self.groups = groups;
    }
}
impl Detail {
    pub(super) fn poll_temperatures(&mut self, cx: &mut Context<Self>) {
        self.temperatures.task = Some(cx.spawn(async move |weak, cx| {
            loop {
                let Ok(Some(rx)) = weak.update(cx, |d, cx| {
                    if !d.valid(cx) || !d.terminal.read(cx).is_connected() {
                        return None;
                    }
                    Some(d.terminal.read(cx).exec(QUERY.into()))
                }) else {
                    break;
                };
                let timeout = cx.background_executor().timer(Duration::from_secs(8));
                let data = if let Some(rx) = rx {
                    tokio::select! {
                        r=rx=>r.ok().and_then(Result::ok),
                        _=timeout=>None
                    }
                } else {
                    None
                };
                let groups = data.as_deref().map(parse).unwrap_or_default();
                let missing = groups.is_empty();
                if weak
                    .update(cx, |d, cx| {
                        if d.valid(cx) {
                            d.temperatures.record(groups);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                if missing && data.as_deref().is_some_and(|v| v.trim().is_empty()) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(if missing { 30 } else { 10 }))
                    .await;
            }
        }));
    }
    pub(super) fn temperature_view(&self, now: Instant, cx: &Context<Self>) -> Option<Div> {
        let sensors = &self.temperatures;
        let active = sensors
            .selected
            .filter(|k| sensors.groups.contains_key(k))
            .or_else(|| sensors.groups.keys().next().copied())?;
        let mut top = h_flex()
            .flex_wrap()
            .gap_2()
            .child(div().flex_1().child(tr("硬件温度", "Temperatures")));
        for (&kind, rows) in &sensors.groups {
            let peak = rows.iter().map(|r| r.value).reduce(f32::max)?;
            let severity = rows.iter().map(Reading::severity).max()?;
            top = top.child(
                Button::new(("sensor", kind as usize))
                    .small()
                    .outline()
                    .when(active == kind, |b| b.primary())
                    .label(format!(
                        "{}{} {peak:.1}°C",
                        if severity > 0 { "⚠ " } else { "" },
                        kind.label()
                    ))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.temperatures.selected = Some(kind);
                        cx.notify()
                    })),
            );
        }
        let readings = &sensors.groups[&active];
        let mut values = vec![(self.span as f32, None)];
        values.extend(
            sensors.trend[&active]
                .recent(now, self.span)
                .map(|(age, v)| (age, *v)),
        );
        let mut panel = visual::detail_section(cx)
            .gap_2()
            .child(top)
            .child(chart(
                "hardware-temperature",
                values,
                self.span,
                "°C",
                0xef943c,
                now,
                None,
            ))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr("同类传感器最高温度", "Highest temperature in group")),
                    )
                    .child(
                        Button::new("sensor-list")
                            .small()
                            .ghost()
                            .label(format!("{} · {}", tr("传感器", "Sensors"), readings.len()))
                            .icon(if sensors.expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.temperatures.expanded = !d.temperatures.expanded;
                                cx.notify()
                            })),
                    ),
            );
        if sensors.expanded {
            for r in readings {
                let mut limits = String::new();
                for (label, v) in [
                    (tr("上限", "Max"), r.max),
                    (tr("临界", "Critical"), r.critical),
                ] {
                    if let Some(v) = v {
                        limits.push_str(&format!("{label} {v:.1}°C  "));
                    }
                }
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(div().flex_1().truncate().child(r.name.clone()))
                        .child(div().text_color(cx.theme().muted_foreground).child(limits))
                        .child(
                            div()
                                .when(r.severity() == 2, |v| v.text_color(cx.theme().danger))
                                .when(r.severity() == 1, |v| v.text_color(cx.theme().warning))
                                .child(format!("{:.1}°C", r.value)),
                        ),
                );
            }
        }
        Some(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, QUERY, Sensors, parse};

    #[test]
    fn groups_limits_and_gaps() {
        let groups = parse(
            "H\tcoretemp\thwmon0\t85000\t80000\t95000\tPackage id 0\nH\tcoretemp\thwmon0\t74000\t-\t-\tCore 0\nZ\tx86_pkg_temp\tthermal_zone0\t84000\t-\t-\tthermal_zone0\nH\tnct6798\thwmon1\t46000\t-\t45000\tSystem\nH\tnvme\tnvme0\t999999\t-\t-\tComposite\n",
        );
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[&Kind::Cpu].len(), 2);
        assert_eq!(groups[&Kind::Cpu][0].severity(), 1);
        assert_eq!(groups[&Kind::Board][0].severity(), 2);
        let mut sensors = Sensors::default();
        sensors.record(groups);
        sensors.record(parse(""));
        let history = &sensors.trend[&Kind::Cpu].0;
        assert_eq!(history[0].1, Some(85.));
        assert_eq!(history[1].1, None);
    }
    #[cfg(unix)]
    #[test]
    fn sysfs_drives_and_cpu_fallback() {
        use std::{fs, process::Command};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sample = || {
            let out = Command::new("sh")
                .args(["-c", &QUERY.replace("/sys/class", "\"$ROOT\"")])
                .env("ROOT", root)
                .output()
                .unwrap();
            assert!(out.status.success());
            parse(&String::from_utf8(out.stdout).unwrap())
        };
        assert!(sample().is_empty());
        for (dir, name, raw) in [
            ("hwmon/hwmon0", "nvme", "41250"),
            ("hwmon/hwmon1", "drivetemp", "31000"),
            ("hwmon/hwmon2", "amdgpu", "48000"),
        ] {
            let path = root.join(dir);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("name"), format!("{name}\n")).unwrap();
            fs::write(path.join("temp1_input"), format!("{raw}\n")).unwrap();
            fs::write(path.join("temp2_input"), "130000\n").unwrap();
            fs::write(path.join("temp2_fault"), "1\n").unwrap();
        }
        fs::create_dir_all(root.join("hwmon/hwmon0/device/nvme0n1")).unwrap();
        fs::create_dir_all(root.join("hwmon/hwmon1/device/block/sda")).unwrap();
        let zone = root.join("thermal/thermal_zone2");
        fs::create_dir_all(&zone).unwrap();
        fs::write(zone.join("type"), "cpu-thermal\n").unwrap();
        fs::write(zone.join("temp"), "61250\n").unwrap();
        let groups = sample();
        assert_eq!(groups.len(), 2);
        let disks = &groups[&Kind::Disk];
        assert_eq!(disks.len(), 2);
        assert!(disks[0].name.contains("nvme0n1"));
        assert!(disks[1].name.contains("sda"));
        assert_eq!(groups[&Kind::Cpu][0].value, 61.25);
    }
}
