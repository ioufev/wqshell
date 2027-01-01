use super::*;
use crate::monitor::detail::tr;
use SettingsSection::*;
type Entry = (
    SettingsSection,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
const ITEMS: &[Entry] = &[
    (
        Transfers,
        "Download directory",
        "传输 · 下载目录",
        "Transfers · Download directory",
        "下载位置 folder location",
    ),
    (
        General,
        "Language",
        "常规 · 界面语言",
        "General · Language",
        "中文 English",
    ),
    (
        General,
        "Appearance",
        "常规 · 外观",
        "General · Appearance",
        "深色 浅色 dark light theme",
    ),
    (
        General,
        "Preview multiline paste",
        "常规 · 多行粘贴预览",
        "General · Preview multiline paste",
        "",
    ),
    (
        General,
        "On startup",
        "常规 · 启动",
        "General · On startup",
        "工作区 workspace",
    ),
    (
        General,
        "When closing the main window",
        "常规 · 关闭主窗口",
        "General · When closing the main window",
        "最小化 托盘 minimize tray close",
    ),
    (
        Appearance,
        "Interface font size",
        "外观 · 界面字体大小",
        "Appearance · Interface font size",
        "字号",
    ),
    (
        Appearance,
        "Bottom tabs",
        "外观 · 底部标签",
        "Appearance · Bottom tabs",
        "进程 网络 容器 服务 Docker services",
    ),
    (
        Hosts,
        "Show host address",
        "主机 · 显示主机地址",
        "Hosts · Show host address",
        "IP",
    ),
    (
        Hosts,
        "Host icons",
        "主机 · 主机图标",
        "Hosts · Host icons",
        "系统 ubuntu",
    ),
    (
        Hosts,
        "Host fingerprints",
        "主机 · 主机指纹",
        "Hosts · Host fingerprints",
        "SSH known_hosts",
    ),
    (
        Network,
        "Proxy",
        "连接与网络 · 代理",
        "Connection & network · Proxy",
        "终端 HTTP SOCKS terminal",
    ),
    (
        Transfers,
        "Transfers",
        "传输 · 上传与下载",
        "Transfers · Upload and download",
        "智能 打包 smart archive",
    ),
    (
        PortForwarding,
        "Manager",
        "端口转发 · 管理",
        "Port forwarding · Manager",
        "TCP",
    ),
    (
        PortForwarding,
        "Shortcut",
        "端口转发 · 快捷方式",
        "Port forwarding · Shortcut",
        "工具栏 toolbar",
    ),
    (
        PortForwarding,
        "HTTP mapping",
        "端口转发 · HTTP 映射",
        "Port forwarding · HTTP mapping",
        "监听 本地 localhost",
    ),
    (
        ShellIntegration,
        "Shell",
        "终端 · Shell 集成",
        "Terminal · Shell integration",
        "Bash Zsh",
    ),
    (
        TerminalInteraction,
        "Interaction",
        "终端 · 交互",
        "Terminal · Interaction",
        "光标 cursor mouse 鼠标",
    ),
    (
        TerminalFont,
        "Primary font",
        "终端 · 字体",
        "Terminal · Font",
        "等宽 monospace",
    ),
    (
        TerminalColors,
        "Colors",
        "终端 · 配色",
        "Terminal · Colors",
        "主题 scheme theme",
    ),
    (
        TerminalBackground,
        "Background",
        "终端 · 背景图片",
        "Terminal · Background image",
        "透明度 opacity",
    ),
    (
        KeywordHighlighting,
        "Keywords",
        "终端 · 关键字高亮",
        "Terminal · Keyword highlighting",
        "关键词 regex",
    ),
    (
        KeyboardShortcuts,
        "Shortcuts",
        "终端 · 键盘快捷键",
        "Terminal · Keyboard shortcuts",
        "hotkey",
    ),
    (
        Sync,
        "Sync",
        "同步",
        "Sync",
        "坚果云 WebDAV GitHub Gist Google Drive S3",
    ),
    (
        About,
        "Updates",
        "关于 · 软件更新",
        "About · Updates",
        "版本 下载渠道 version download",
    ),
    (
        TerminalFont,
        "Chinese font",
        "终端 · 中文字体",
        "Terminal · Chinese font",
        "fallback",
    ),
    (
        TerminalFont,
        "Font size",
        "终端 · 字号",
        "Terminal · Font size",
        "字体大小",
    ),
    (
        TerminalFont,
        "Line height",
        "终端 · 行高",
        "Terminal · Line height",
        "行距",
    ),
    (
        About,
        "License",
        "关于 · 开源许可证",
        "About · License",
        "GPL 协议",
    ),
];
fn matches(q: &str) -> Vec<Entry> {
    let q = q.to_lowercase();
    ITEMS
        .iter()
        .copied()
        .filter(|(_, _, a, b, k)| {
            let text = format!("{a} {b} {k}").to_lowercase();
            q.split_whitespace().all(|word| text.contains(word))
        })
        .collect()
}
#[derive(Clone)]
pub(super) struct Finder {
    input: Entity<InputState>,
    section: Rc<Cell<SettingsSection>>,
    expanded: Rc<Cell<bool>>,
    index: Rc<Cell<usize>>,
    target: Rc<Cell<Option<Entry>>>,
    pub scroll: ScrollHandle,
    anchor: ScrollAnchor,
    results: ScrollHandle,
    _watch: Rc<Subscription>,
}
impl Finder {
    pub fn new(
        section: Rc<Cell<SettingsSection>>,
        expanded: Rc<Cell<bool>>,
        w: &mut Window,
        cx: &mut App,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(w, cx).placeholder(tr("搜索设置", "Search settings")));
        let scroll = ScrollHandle::new();
        let index = Rc::new(Cell::new(0));
        let selected = index.clone();
        let results = ScrollHandle::new();
        let list = results.clone();
        let watch = cx.subscribe(&input, move |_, e, cx| {
            if matches!(e, InputEvent::Change) {
                selected.set(0);
                list.set_offset(Default::default());
                cx.refresh_windows()
            }
        });
        Self {
            input,
            section,
            expanded,
            index,
            target: Default::default(),
            anchor: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            results,
            _watch: Rc::new(watch),
        }
    }
    pub fn reset(&self, w: &mut Window, cx: &mut App) {
        self.target.set(None);
        self.scroll.set_offset(Default::default());
        if !self.input.read(cx).value().is_empty() {
            self.input.update(cx, |s, cx| s.set_value("", w, cx));
            w.blur(cx);
        }
    }
    fn choose(&self, e: Entry, w: &mut Window, cx: &mut App) {
        self.section.set(e.0);
        self.expanded.set(true);
        self.input.update(cx, |s, cx| s.set_value("", w, cx));
        w.blur(cx);
        self.scroll.set_offset(Default::default());
        self.target.set(Some(e));
        let target = self.target.clone();
        w.on_next_frame({
            let anchor = self.anchor.clone();
            let pending = self.target.clone();
            move |w, cx| {
                if pending.get() == Some(e)
                    && !matches!(
                        e.0,
                        TerminalColors
                            | KeyboardShortcuts
                            | KeywordHighlighting
                            | ShellIntegration
                            | TerminalInteraction
                            | TerminalBackground
                    )
                {
                    anchor.scroll_to(w, cx);
                    w.request_animation_frame();
                }
            }
        });
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            if target.get() == Some(e) {
                target.set(None);
                let _ = cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
        cx.refresh_windows()
    }
    pub fn mark(&self, row: Div, name: &'static str, cx: &App) -> impl IntoElement + use<> {
        row.id(name).when(
            self.target
                .get()
                .is_some_and(|e| e.1 == name && self.section.get() == e.0),
            |d| {
                d.anchor_scroll(Some(self.anchor.clone()))
                    .rounded_md()
                    .bg(cx.theme().primary.opacity(0.12))
            },
        )
    }
    pub fn field(&self, cx: &App) -> impl IntoElement {
        let f = self.clone();
        crate::dialog_input::search_keys(
            crate::dialog_input::tool_search(&self.input, "settings-search", cx).flex_none(),
            move |key, w, cx| {
                let q = f.input.read(cx).value();
                if q.is_empty() {
                    return;
                }
                let list = matches(&q);
                let n = list.len();
                let i = f.index.get();
                match key {
                    "escape" => f.input.update(cx, |s, cx| s.set_value("", w, cx)),
                    "enter" if i < n => f.choose(list[i], w, cx),
                    "up" | "down" if n > 0 => {
                        let next = if key == "up" {
                            (i + n - 1) % n
                        } else {
                            (i + 1) % n
                        };
                        f.index.set(next);
                        f.results.scroll_to_item(next);
                        w.refresh();
                    }
                    _ => return,
                }
                cx.stop_propagation()
            },
        )
    }
    pub fn results(&self, cx: &App) -> Option<AnyElement> {
        let q = self.input.read(cx).value();
        if q.trim().is_empty() {
            return None;
        }
        let list = matches(&q);
        Some(
            v_flex()
                .size_full()
                .p_5()
                .gap_2()
                .child(tr("搜索结果", "Search results"))
                .when(list.is_empty(), |d| {
                    d.child(tr("未找到匹配的设置", "No matching settings"))
                })
                .child(
                    v_flex()
                        .id("settings-hits")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.results)
                        .children(list.into_iter().enumerate().map(|(i, e)| {
                            let f = self.clone();
                            let color = cx.theme().primary.opacity(0.12);
                            div()
                                .id(("setting-hit", i))
                                .flex_none()
                                .p_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(self.index.get() == i, |d| d.bg(color))
                                .hover(move |d| d.bg(color))
                                .child(tr(e.2, e.3))
                                .on_click(move |_, w, cx| f.choose(e, w, cx))
                        }))
                        .vertical_scrollbar(&self.results),
                )
                .into_any_element(),
        )
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn bilingual_search() {
    assert!(matches("SSH 指纹")[0].0 == Hosts);
    assert_eq!(matches("FONT 终端").len(), 3);
    assert_eq!(matches("行高")[0].1, "Line height");
    assert_eq!(matches("GPL")[0].1, "License");
    assert!(matches("zzzzzz").is_empty());
}
