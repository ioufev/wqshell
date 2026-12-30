//! Keep only visible line layouts. Text identifies a candidate across scrolls;
//! exact style comparison prevents reuse after a theme, font or hover change.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Metrics {
    pub font_size: Pixels,
    pub width: Pixels,
    pub outline: f32,
    pub scale: f32,
}

struct Entry {
    runs: Vec<TextRun>,
    line: Rc<background::TerminalTextLine>,
    visible: bool,
}

#[derive(Default)]
pub(super) struct LayoutCache {
    metrics: Option<Metrics>,
    rows: HashMap<gpui_kit::SharedString, Entry>,
    run_count: usize,
}

impl LayoutCache {
    pub(super) fn begin(&mut self, metrics: Metrics) {
        if self.metrics != Some(metrics) {
            self.rows.clear();
            self.run_count = 0;
            self.metrics = Some(metrics);
        }
        for entry in self.rows.values_mut() {
            entry.visible = false;
        }
    }

    pub(super) fn finish(&mut self) {
        self.rows.retain(|_, entry| {
            if !entry.visible {
                self.run_count -= entry.runs.len();
            }
            entry.visible
        });
    }

    pub(super) fn line(
        &mut self,
        window: &Window,
        text: String,
        runs: &[TextRun],
    ) -> Rc<background::TerminalTextLine> {
        if let Some(entry) = self.rows.get_mut(text.as_str())
            && entry.runs == runs
        {
            entry.visible = true;
            return entry.line.clone();
        }
        let m = self.metrics.expect("begin layout frame");
        let text: gpui_kit::SharedString = text.into();
        let line = Rc::new(background::TerminalTextLine::shape(
            window,
            text.clone(),
            m.font_size,
            runs,
            Some(m.width),
            m.outline,
        ));
        // Avoid retaining unusually long or densely styled output per session.
        if self.rows.len() < 256 && self.run_count + runs.len() <= 4096 && text.len() <= 4096 {
            self.run_count += runs.len();
            if let Some(old) = self.rows.insert(
                text,
                Entry {
                    runs: runs.to_vec(),
                    line: line.clone(),
                    visible: true,
                },
            ) {
                self.run_count -= old.runs.len();
            }
        }
        line
    }
}

pub(super) fn append(runs: &mut Vec<TextRun>, mut next: TextRun) {
    if let Some(last) = runs.last_mut() {
        let len = next.len;
        next.len = last.len;
        if *last == next {
            last.len += len;
            return;
        }
        next.len = len;
    }
    runs.push(next);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AppContext as _;
    fn metrics() -> Metrics {
        Metrics {
            font_size: px(14.),
            width: px(8.),
            outline: 1.,
            scale: 2.,
        }
    }
    fn with_window(cx: &mut gpui_kit::TestAppContext, check: impl FnOnce(&Window)) {
        cx.update(gpui_kit::init);
        let terminal = cx.new(|_| Terminal::new(120, 40));
        let handle = cx.open_window(size(px(960.), px(640.)), |_, cx| {
            TerminalView::new(Host::new("test", "localhost", "test"), terminal, cx)
        });
        cx.update_window(handle.into(), |_, w, _| check(w)).unwrap();
    }

    fn previous_outline(
        w: &Window,
        text: gpui_kit::SharedString,
        runs: &[TextRun],
        strength: f32,
    ) -> ShapedLine {
        let outline_runs = runs
            .iter()
            .map(|r| TextRun {
                len: r.len,
                font: r.font.clone(),
                color: gpui_kit::Hsla {
                    a: r.color.a * strength,
                    ..r.color
                },
                ..Default::default()
            })
            .collect::<Vec<_>>();
        w.text_system()
            .shape_line(text, px(14.), &outline_runs, Some(px(8.)))
    }

    #[gpui_kit::test]
    fn shadow_matches_original_glyphs_and_decorations(cx: &mut gpui_kit::TestAppContext) {
        with_window(cx, |w| {
            let text = "a中b";
            let mut runs = vec![
                TextRun {
                    len: 1,
                    font: font("Menlo"),
                    color: gpui_kit::rgb(0xffffff).into(),
                    ..Default::default()
                };
                3
            ];
            runs[1].len = 3;
            runs[2].color = gpui_kit::rgb(0x45eecc).into();
            runs[2].color.a = 0.6;
            runs[2].font.weight = FontWeight::BOLD;
            for decorated in [false, true] {
                if decorated {
                    runs[0].underline = Some(UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: true,
                    });
                    runs[2].strikethrough = Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    });
                }
                for strength in [0., 0.45, 1.] {
                    let line = background::TerminalTextLine::shape(
                        w,
                        text.into(),
                        px(14.),
                        &runs,
                        Some(px(8.)),
                        strength,
                    );
                    if strength == 0. {
                        assert!(line.outline_line().is_none());
                        continue;
                    }
                    let original = previous_outline(w, text.into(), &runs, strength);
                    assert_eq!(
                        format!("{original:?}"),
                        format!("{:?}", line.outline_line().unwrap())
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    #[ignore]
    fn shadow_benchmark(cx: &mut gpui_kit::TestAppContext) {
        with_window(cx, |w| {
            let runs = vec![TextRun {
                len: 120,
                font: font("Menlo"),
                color: gpui_kit::rgb(0xffffff).into(),
                ..Default::default()
            }];
            let rows = (0..40).map(|i| format!("{i:0120}")).collect::<Vec<_>>();
            for strength in [1., 0.45] {
                for reuse in [false, true] {
                    let mut samples = Vec::new();
                    for _ in 0..3 {
                        let start = std::time::Instant::now();
                        for text in rows.iter().cycle().take(2400) {
                            if reuse {
                                std::hint::black_box(background::TerminalTextLine::shape(
                                    w,
                                    text.clone().into(),
                                    px(14.),
                                    &runs,
                                    Some(px(8.)),
                                    strength,
                                ));
                            } else {
                                let shared: gpui_kit::SharedString = text.clone().into();
                                std::hint::black_box(previous_outline(
                                    w,
                                    shared.clone(),
                                    &runs,
                                    strength,
                                ));
                                std::hint::black_box(w.text_system().shape_line(
                                    shared,
                                    px(14.),
                                    &runs,
                                    Some(px(8.)),
                                ));
                            }
                        }
                        samples.push(start.elapsed().as_micros());
                    }
                    samples.sort();
                    eprintln!(
                        "shadow strength={strength} reuse={reuse} median={} us",
                        samples[1]
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    fn exact_layout_and_eviction(cx: &mut gpui_kit::TestAppContext) {
        with_window(cx, |w| {
            let mut cache = LayoutCache::default();
            let mut runs = vec![];
            for c in "a中".chars() {
                append(
                    &mut runs,
                    TextRun {
                        len: c.len_utf8(),
                        font: font("Menlo"),
                        ..Default::default()
                    },
                )
            }
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].len, 4);
            cache.begin(metrics());
            let a = cache.line(w, "a中".into(), &runs);
            cache.finish();
            cache.begin(metrics());
            assert!(Rc::ptr_eq(&a, &cache.line(w, "a中".into(), &runs)));
            runs[0].color = gpui_kit::rgb(0xff9900).into();
            let b = cache.line(w, "a中".into(), &runs);
            assert!(!Rc::ptr_eq(&a, &b));
            runs[0].font.weight = FontWeight::BOLD;
            let c = cache.line(w, "a中".into(), &runs);
            assert!(!Rc::ptr_eq(&b, &c));
            runs[0].underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
            let d = cache.line(w, "a中".into(), &runs);
            assert!(!Rc::ptr_eq(&c, &d));
            for m in [
                Metrics {
                    width: px(9.),
                    ..metrics()
                },
                Metrics {
                    outline: 0.,
                    ..metrics()
                },
                Metrics {
                    scale: 1.,
                    ..metrics()
                },
                Metrics {
                    font_size: px(18.),
                    ..metrics()
                },
            ] {
                cache.begin(m);
                assert!(cache.rows.is_empty());
                cache.line(w, "a中".into(), &runs);
            }
            cache.finish();
            cache.begin(metrics());
            cache.line(w, "a中".into(), &runs);
            cache.finish();
            cache.begin(metrics());
            cache.finish();
            assert!(cache.rows.is_empty());
            assert_eq!(cache.run_count, 0);
        });
    }

    #[gpui_kit::test]
    fn scrolling_reuses_survivors_and_bounds_retention(cx: &mut gpui_kit::TestAppContext) {
        with_window(cx, |w| {
            let mut cache = LayoutCache::default();
            let runs = [TextRun {
                len: 4,
                font: font("Menlo"),
                ..Default::default()
            }];
            cache.begin(metrics());
            cache.line(w, "0000".into(), &runs);
            let retained = cache.line(w, "0001".into(), &runs);
            cache.finish();
            cache.begin(metrics());
            assert!(Rc::ptr_eq(&retained, &cache.line(w, "0001".into(), &runs)));
            for i in 2..300 {
                cache.line(w, format!("{i:04}"), &runs);
            }
            assert_eq!(cache.rows.len(), 256);
            cache.finish();
            assert!(!cache.rows.contains_key("0000"));
            assert_eq!(cache.run_count, 255);
            cache.begin(metrics());
            cache.finish();
            assert_eq!(cache.run_count, 0);
        });
    }

    #[gpui_kit::test]
    #[ignore]
    fn terminal_layout_benchmark(cx: &mut gpui_kit::TestAppContext) {
        with_window(cx, |w| {
            let m = metrics();
            let base = TextRun {
                font: font("Menlo"),
                len: 1,
                ..Default::default()
            };
            for mode in ["static", "one", "scroll", "all"] {
                for cached in [false, true] {
                    let mut elapsed = Vec::new();
                    for _ in 0..3 {
                        let mut cache = LayoutCache::default();
                        let start = std::time::Instant::now();
                        for frame in 0..60 {
                            cache.begin(m);
                            for row in 0..40 {
                                let id = match mode {
                                    "one" if row == 39 => row + frame,
                                    "scroll" => row + frame,
                                    "all" => frame * 40 + row,
                                    _ => row,
                                };
                                let text = format!("{id:0120}");
                                let mut runs = Vec::new();
                                for _ in 0..120 {
                                    if cached {
                                        append(&mut runs, base.clone())
                                    } else {
                                        runs.push(base.clone())
                                    }
                                }
                                if cached {
                                    std::hint::black_box(cache.line(w, text, &runs));
                                } else {
                                    std::hint::black_box(background::TerminalTextLine::shape(
                                        w,
                                        text.into(),
                                        m.font_size,
                                        &runs,
                                        Some(m.width),
                                        m.outline,
                                    ));
                                }
                            }
                            cache.finish();
                        }
                        elapsed.push(start.elapsed().as_micros());
                    }
                    elapsed.sort();
                    eprintln!("layout {mode} cached={cached} median={} us", elapsed[1]);
                }
            }
        });
    }
}
