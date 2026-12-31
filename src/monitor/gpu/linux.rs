use super::{Device, Snapshot, metric, mib};

pub(super) fn parse(text: &str) -> Snapshot {
    let (other, nv) = text.split_once("@@NV\n").unwrap_or_else(|| {
        if text.starts_with("@@") {
            (text, "")
        } else {
            ("", text)
        }
    });
    let mut data = super::parse_nvidia(nv);
    let (drm, npu) = other.split_once("@@ASCEND\n").unwrap_or((other, ""));
    data.cards
        .extend(drm.split("@@DRM\n").skip(1).filter_map(parse_drm).take(128));
    data.cards.extend(ascend(npu));
    data
}

// intel_gpu_top can be interrupted mid-sample. Keep the newest complete object.
fn intel_busy(text: &str) -> Option<f32> {
    let mut input = text.trim_start().trim_start_matches('[');
    let mut last = None;
    loop {
        let mut stream = serde_json::Deserializer::from_str(input).into_iter::<serde_json::Value>();
        let Some(Ok(sample)) = stream.next() else {
            break;
        };
        if let Some(engines) = sample["engines"].as_object() {
            last = engines
                .values()
                .filter_map(|engine| engine["busy"].as_f64())
                .filter(|v| (0.0..=100.0).contains(v))
                .map(|v| v as f32)
                .reduce(f32::max);
        }
        input = input[stream.byte_offset()..]
            .trim_start()
            .trim_start_matches(',');
    }
    last
}

fn parse_drm(section: &str) -> Option<Device> {
    let (line, extra) = section.split_once('\n').unwrap_or((section, ""));
    let f = line.split_whitespace().collect::<Vec<_>>();
    if f.len() != 12 {
        return None;
    }
    let vendor = match f[1] {
        "0x8086" => "Intel",
        "0x1002" => "AMD",
        _ => return None,
    };
    let mut load = metric(f[5]).filter(|v| *v <= 100.);
    let mut state = String::new();
    if vendor == "Intel" && load.is_none() {
        load = intel_busy(extra);
        if load.is_some() {
            state = super::tr("最忙引擎", "Busiest engine").into()
        }
    }
    if let Some(freq) = metric(f[11]) {
        state.push_str(&format!(" {freq:.0} MHz"))
    }
    let total = f[7].parse::<u64>().ok().filter(|v| *v > 0);
    Some(Device {
        id: format!("{vendor}-{}", f[3]),
        index: format!("{vendor} {}", f[0].trim_start_matches("card")),
        name: format!("{vendor} {}", f[2]),
        bus: f[3].into(),
        driver: f[4].into(),
        state,
        load,
        total,
        used: total.and_then(|t| f[6].parse().ok().filter(|v| *v <= t)),
        temp: metric(f[8]).map(|v| v / 1000.),
        power: metric(f[9]).map(|v| v / 1e6),
        limit: metric(f[10]).map(|v| v / 1e6),
        ..Default::default()
    })
}

// npu-smi info prints a board summary followed by the chip and PCI address.
// Ignore the later process table, which has no PCI address in its second column.
fn ascend(text: &str) -> Vec<Device> {
    let mut out = Vec::new();
    let mut board = None;
    for line in text.lines() {
        let columns = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect::<Vec<_>>();
        if columns.len() < 3 {
            continue;
        }
        let mut head = columns[0].split_whitespace();
        let Some(index) = head.next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        if let Some(model) = head.next() {
            let mut stats = columns[2].split_whitespace();
            board = Some((
                index,
                model,
                columns[1],
                stats.next().and_then(metric),
                stats.next().and_then(metric),
            ));
            continue;
        }
        let Some((n, model, health, power, temp)) = board else {
            continue;
        };
        let bus = columns[1];
        if !bus.contains(':') || !bus.contains('.') {
            continue;
        }
        let Some(load) = columns[2].split_whitespace().next() else {
            continue;
        };
        let (used, total) = columns
            .iter()
            .skip(2)
            .rev()
            .find_map(|col| {
                let (left, right) = col.split_once('/')?;
                let total = mib(right.trim()).filter(|v| *v > 0)?;
                Some((
                    left.split_whitespace()
                        .last()
                        .and_then(mib)
                        .filter(|v| *v <= total),
                    Some(total),
                ))
            })
            .unwrap_or_default();
        out.push(Device {
            id: format!("Ascend-{bus}-{index}"),
            index: format!("NPU {n}.{index}"),
            name: format!("Ascend {model}"),
            state: health.into(),
            driver: "npu-smi".into(),
            bus: bus.into(),
            power,
            temp,
            load: metric(load).filter(|v| *v <= 100.),
            used,
            total,
            ..Default::default()
        });
        if out.len() >= 128 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{intel_busy, parse};

    #[test]
    fn mixed_devices_and_incomplete_intel_sample() {
        let text = r#"@@DRM
card0 0x8086 0x1234 0000:00:02.0 i915 - - - - - - 450
[{"engines":{"Render":{"busy":1}}},{"engines":{"Render":{"busy":32},"Copy":{"busy":7}}},{"engines":
@@ASCEND
| 0 910B1 | OK | 96.5 42 | 0 / 0 |
| 0 | 0000:81:00.0 | 23 0 / 0 | 1024 / 65536 |
| 1 | 0000:81:00.0 | N/A 0 / 0 | N/A / 65536 |
| 0 0 | 1234 | python | 250 |
@@NV
0, GPU-a, A, 12, 1024, 8192, 40, 30, 90, 1, 2, N/A, P0
"#;
        let d = parse(text);
        assert_eq!(d.cards.len(), 4);
        assert_eq!(d.cards[0].id, "GPU-a");
        assert_eq!(d.cards[1].load, Some(32.));
        assert!(d.cards[1].total.is_none());
        assert_eq!(d.cards[2].temp, Some(42.));
        assert_eq!(d.cards[2].load, Some(23.));
        assert_eq!(d.cards[2].used, Some(1 << 30));
        assert_ne!(d.cards[2].id, d.cards[3].id);
        assert!(d.cards[3].load.is_none() && d.cards[3].used.is_none());
        assert!(intel_busy("permission denied").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn drm_survives_vendor_tool_failures() {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dev = root.join("card1/device");
        fs::create_dir_all(dev.join("hwmon/hwmon3")).unwrap();
        for (key, val) in [
            ("vendor", "0x1002"),
            ("device", "0x1234"),
            ("gpu_busy_percent", "79"),
            ("hwmon/hwmon3/temp1_input", "58750"),
            ("hwmon/hwmon3/power1_average", "123000000"),
            ("mem_info_vram_used", "100"),
            ("mem_info_vram_total", "300"),
        ] {
            fs::write(dev.join(key), format!("{val}\n")).unwrap();
        }
        for name in ["nvidia-smi", "npu-smi", "timeout"] {
            let file = root.join(name);
            fs::write(&file, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let out = Command::new("sh")
            .args([
                "-c",
                &super::super::QUERY.replace("/sys/class/drm", "\"$TEST_DRM\""),
            ])
            .env("TEST_DRM", root)
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .output()
            .unwrap();
        assert!(out.status.success());
        let data = parse(&String::from_utf8(out.stdout).unwrap());
        assert_eq!(data.cards.len(), 1);
        let c = &data.cards[0];
        assert_eq!(c.load, Some(79.));
        assert_eq!(c.temp, Some(58.75));
        assert_eq!(c.power, Some(123.));
        assert_eq!(c.used.zip(c.total), Some((100, 300)));
    }
}
