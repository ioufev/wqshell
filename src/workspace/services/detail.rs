use super::*;
use gpui_kit::component::scroll::ScrollableElement as _;
#[derive(Clone)]
struct Resize;
pub(super) fn details(panel: WeakEntity<Panel>, unit: Unit, w: &mut Window, cx: &mut App) {
    let Some(p) = panel.upgrade() else { return };
    let v = p.read(cx);
    let user = v.user;
    let owner = v.owner.clone();
    let tab = v.tab;
    let term = v.term.clone();
    let unit_name = shell_quote(unit.id());
    let flag = if user { "--user" } else { "" };
    let cmd = format!(
        r#"export LC_ALL=C
{ctl} show --property={PROPS},Result,ExecMainCode -- {unit_name} || exit 1
echo '@@SOCKETS'
ss -H -lntup 2>/dev/null || :
echo '@@JOURNAL'
journalctl {flag} -u {unit_name} -n 8 --no-pager 2>&1 || :"#,
        ctl = ctl(user)
    );
    let info = cx.new(|_| {
        (
            unit,
            Vec::<NetworkGroup>::new(),
            tr("正在读取…", "Loading…").to_owned(),
        )
    });
    let rx = term.read(cx).exec(cmd);
    if let Some(rx) = rx {
        let weak = info.downgrade();
        let handle = w.window_handle();
        let timer = cx.background_executor().timer(Duration::from_secs(10));
        cx.spawn(async move |cx| {
            let text = await_remote_output(rx, timer).await.unwrap_or_default();
            let _ = weak.update(cx, |data, _| {
                let Some((header, rest)) = text.split_once("@@SOCKETS\n") else {
                    data.2 = tr(
                        "读取失败，请检查权限。",
                        "Could not read details. Check permissions.",
                    )
                    .into();
                    return;
                };
                if let Some(u) = parse(header).into_iter().find(|u| u.id() == data.0.id()) {
                    data.0 = u
                }
                if let Some((sockets, logs)) = rest.split_once("@@JOURNAL\n") {
                    data.2 = logs.trim().to_owned();
                    if let Some(pid) = data.0.pid() {
                        for line in sockets
                            .lines()
                            .filter(|l| l.contains(&format!("pid={pid},")))
                        {
                            let fields = line.split_whitespace().collect::<Vec<_>>();
                            if fields.len() < 6 {
                                continue;
                            }
                            let mut group = NetworkGroup {
                                pid,
                                protocol: fields[0].to_lowercase(),
                                local: fields[4].to_string(),
                                process: data.0.cell(0),
                                listening: true,
                                ..Default::default()
                            };
                            group.listeners.insert(group.local.clone());
                            data.1.push(group);
                        }
                    }
                }
            });
            let _ = handle.update(cx, |_, w, _| w.refresh());
        })
        .detach();
    } else {
        info.update(cx, |data, _| {
            data.2 = tr("连接不可用", "Connection unavailable").into()
        });
    }
    let dimensions = Rc::new(Cell::new((690., 530.)));
    w.open_dialog(cx, move |d, w, cx| {
        let (width, height) = dimensions.get();
        let width = px(width).min((w.viewport_size().width - px(44.)).max(px(100.)));
        let height = px(height).min((w.viewport_size().height - px(170.)).max(px(108.)));
        let resize = dimensions.clone();
        let info = info.clone();
        let panel = panel.clone();
        let owner = owner.clone();
        crate::overlay::panel(d)
            .centered()
            .title(tr("服务详情", "Service details"))
            .bg(visual::detail_canvas(cx))
            .width(width)
            .content(move |body, _, cx| {
                if !panel
                    .upgrade()
                    .is_some_and(|p| p.read(cx).valid(cx) && p.read(cx).user == user)
                {
                    return body.child(tr(
                        "连接已更改，请重新打开详情",
                        "Connection changed. Reopen details.",
                    ));
                }
                let (unit, groups, logs) = info.read(cx);
                let link = |verb, label: &'static str| {
                    let p = panel.clone();
                    let u = unit.clone();
                    Button::new(verb)
                        .small()
                        .ghost()
                        .label(label)
                        .on_click(move |_, w, cx| dispatch(&p, u.clone(), verb, w, cx))
                };
                let muted = cx.theme().muted_foreground;
                let section = |icon, title: &'static str| {
                    visual::detail_section(cx)
                        .gap_2()
                        .child(visual::detail_heading(icon, title, cx))
                };
                let (status, color) = state(unit, cx);
                let scope = if user {
                    tr("用户服务", "User service")
                } else {
                    tr("系统服务", "System service")
                };
                let mut header = visual::detail_section(cx)
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Settings).text_color(cx.theme().primary))
                            .child(
                                line("service-name", unit.id())
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_base(),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .px_2()
                                    .py_1()
                                    .rounded_full()
                                    .bg(color.opacity(0.12))
                                    .text_color(color)
                                    .child(format!("● {status}")),
                            ),
                    )
                    .child(div().child(unit.cell(5)))
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{scope}   ·   {}  {}",
                        tr("自启动", "Startup"),
                        unit.cell(2)
                    )));
                if let Some(reason) = failure(unit) {
                    header = header.child(
                        div()
                            .rounded_md()
                            .p_2()
                            .bg(cx.theme().danger.opacity(0.08))
                            .text_color(cx.theme().danger)
                            .child(reason),
                    );
                }
                let metric = |key: &'static str, value: AnyElement| {
                    v_flex()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_xs().text_color(muted).child(key))
                        .child(value)
                };
                let pair = |left: Div, right: Div| h_flex().gap_3().child(left).child(right);
                let pid = if unit.pid().is_some() {
                    link("pid", "")
                        .label(format!("{} ↗", unit.cell(3)))
                        .tooltip(tr("查看主进程", "Main process"))
                        .into_any_element()
                } else {
                    div().child("—").into_any_element()
                };
                let mut runtime = section(IconName::Activity, tr("运行信息", "Runtime"))
                    .child(pair(
                        metric(tr("主进程", "Main process"), pid),
                        metric(
                            tr("内存", "Memory"),
                            div().child(unit.cell(4)).into_any_element(),
                        ),
                    ))
                    .child(pair(
                        metric(tr("任务数", "Tasks"), counter(unit, "TasksCurrent")),
                        metric(tr("重启次数", "Restarts"), counter(unit, "NRestarts")),
                    ));
                let started = unit.get("ActiveEnterTimestamp");
                if !started.is_empty() && started != "n/a" {
                    runtime = runtime.child(metric(
                        tr("上次启动", "Last started"),
                        div().child(started.to_owned()).into_any_element(),
                    ));
                }
                let mut content = v_flex()
                    .id("service-body")
                    .h(height)
                    .gap_2()
                    .text_sm()
                    .overflow_y_scrollbar()
                    .child(header);
                let journal = section(IconName::FileText, tr("最近日志", "Recent logs"))
                    .child(
                        div()
                            .id("service-log-lines")
                            .overflow_x_scroll()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .text_xs()
                            .children(
                                logs.lines()
                                    .map(|l| div().whitespace_nowrap().child(l.to_owned())),
                            ),
                    )
                    .child(h_flex().child(link("logs", tr("查看完整日志 ↗", "View full logs ↗"))));
                let failed = unit.get("ActiveState") == "failed";
                let mut journal = Some(journal);
                if failed {
                    content = content.children(journal.take());
                }
                content = content.child(runtime);
                if !groups.is_empty() {
                    let mut ports = section(IconName::Network, tr("网络监听", "Listening ports"));
                    for (i, g) in groups.iter().enumerate() {
                        let owner = owner.clone();
                        let g = g.clone();
                        ports = ports.child(
                            h_flex().child(
                                Button::new(("service-port", i))
                                    .small()
                                    .ghost()
                                    .label(format!("{}  {} ↗", g.protocol.to_uppercase(), g.local))
                                    .on_click(move |_, w, cx| {
                                        if let Ok(f) = owner.update(cx, |_, cx| {
                                            Workspace::forwarding_shortcut(tab, cx)
                                        }) {
                                            network_detail::open(
                                                owner.clone(),
                                                tab,
                                                g.clone(),
                                                f,
                                                w,
                                                cx,
                                            )
                                        }
                                    }),
                            ),
                        );
                    }
                    content = content.child(ports);
                }
                let path = unit.get("FragmentPath");
                let group = unit.get("ControlGroup");
                if !path.is_empty() || !group.is_empty() {
                    let mut config = section(IconName::FolderOpen, tr("服务配置", "Configuration"));
                    if !path.is_empty() {
                        config = config
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(tr("服务文件", "Unit file")),
                                    )
                                    .when(path.starts_with('/'), |r| {
                                        r.child(link(
                                            "file",
                                            tr("在文件中打开 ↗", "Show in files ↗"),
                                        ))
                                    }),
                            )
                            .child(line("service-path", path));
                    }
                    if !group.is_empty() {
                        config = config
                            .child(div().text_xs().text_color(muted).child("cgroup"))
                            .child(line("service-cgroup", group));
                    }
                    content = content.child(config);
                }
                let footer = controls(unit, &panel);
                let resize = resize.clone();
                body.child(
                    v_flex()
                        .id("service-details")
                        .test_support()
                        .relative()
                        .gap_3()
                        .child(content.children(journal))
                        .child(footer)
                        .child(
                            visual::resize_corner(cx)
                                .id("service-resize")
                                .test_support()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .on_drag(Resize, |_, _, _, cx| cx.new(|_| Empty)),
                        )
                        .on_drag_move(move |event: &DragMoveEvent<Resize>, w, _| {
                            let pos = event.event.position;
                            resize.set((
                                (2. * pos.x.as_f32() - w.viewport_size().width.as_f32() + 48.)
                                    .max(480.),
                                (height + pos.y - event.bounds.bottom()).as_f32().max(220.),
                            ));
                            w.refresh();
                        }),
                )
            })
    });
}

fn line(id: &'static str, text: &str) -> impl IntoElement + Styled {
    div()
        .id(id)
        .test_support()
        .min_w_0()
        .flex_none()
        .overflow_x_scroll()
        .child(div().whitespace_nowrap().child(text.to_owned()))
}
fn counter(unit: &Unit, k: &str) -> AnyElement {
    div()
        .child(
            unit.get(k)
                .parse::<u64>()
                .ok()
                .filter(|n| *n != u64::MAX)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".into()),
        )
        .into_any_element()
}
fn state(unit: &Unit, cx: &App) -> (String, Hsla) {
    let theme = cx.theme();
    match (unit.get("ActiveState"), unit.get("SubState")) {
        ("failed", _) => (unit.cell(1), theme.danger),
        ("activating", "auto-restart") => (tr("等待重启", "Auto-restart").into(), theme.warning),
        ("activating", _) => (tr("启动中", "Starting").into(), theme.primary),
        ("deactivating", _) => (tr("停止中", "Stopping").into(), theme.warning),
        ("reloading", _) => (tr("重新加载中", "Reloading").into(), theme.primary),
        ("active", _) => (unit.cell(1), theme.success),
        _ => (unit.cell(1), theme.muted_foreground),
    }
}
fn failure(unit: &Unit) -> Option<String> {
    if unit.get("ActiveState") != "failed" {
        return None;
    }
    let mut parts = vec![];
    let result = unit.get("Result");
    if !result.is_empty() && result != "success" {
        parts.push(format!("{}  {result}", tr("失败原因", "Result")));
    }
    let status = unit.get("ExecMainStatus");
    let label = match unit.get("ExecMainCode") {
        "1" => tr("退出码", "Exit code"),
        "2" | "3" => tr("信号", "Signal"),
        _ => return (!parts.is_empty()).then(|| parts.join(" · ")),
    };
    if !status.is_empty() {
        parts.push(format!("{label}  {status}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}
fn controls(unit: &Unit, panel: &WeakEntity<Panel>) -> Div {
    let p = panel.clone();
    let u = unit.clone();
    let more = Button::new("service-more")
        .small()
        .ghost()
        .label(tr("更多", "More"))
        .icon(IconName::ChevronDown)
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
            let mut ops = vec![("copy", tr("复制服务名", "Copy unit name"))];
            if u.timer().is_some() {
                ops.push(("timer", tr("关联定时器", "Linked timer")));
            }
            ops.extend(
                u.actions()
                    .into_iter()
                    .filter(|(v, _)| matches!(*v, "reload" | "enable" | "disable")),
            );
            for (verb, label) in ops {
                let p = p.clone();
                let u = u.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, w, cx| {
                    if verb != "copy" {
                        w.close_dialog(cx);
                    }
                    dispatch(&p, u.clone(), verb, w, cx)
                }));
            }
            menu
        });
    let mut buttons = h_flex().gap_2();
    for (verb, label) in unit
        .actions()
        .into_iter()
        .rev()
        .filter(|(v, _)| matches!(*v, "start" | "stop" | "restart"))
    {
        let p = panel.clone();
        let u = unit.clone();
        buttons = buttons.child(
            Button::new(verb)
                .small()
                .label(label)
                .when(verb != "stop", |b| b.primary())
                .on_click(move |_, w, cx| {
                    w.close_dialog(cx);
                    dispatch(&p, u.clone(), verb, w, cx)
                }),
        );
    }
    h_flex()
        .flex_none()
        .justify_between()
        .pr_6()
        .child(more)
        .child(buttons)
}

#[cfg(test)]
mod tests {
    use super::{
        AppContext as _, Arc, Root, Store, Terminal, TestAppContext, Workspace, details, failure,
        parse, point, px, size,
    };
    use gpui_kit::test::TestWindowExt as _;
    use wqshell_hosts::MemorySecretStore;

    #[test]
    fn failures_do_not_report_stale_exit_codes() {
        let mut unit = parse(
            "Id=app.service\nActiveState=failed\nResult=signal\nExecMainCode=2\nExecMainStatus=9",
        )
        .pop()
        .unwrap();
        assert!(failure(&unit).unwrap().ends_with("  9"));
        unit.fields.insert("ExecMainCode".into(), "0".into());
        assert!(!failure(&unit).unwrap().contains('9'));
        unit.fields.insert("ActiveState".into(), "active".into());
        assert_eq!(failure(&unit), None);
    }

    #[gpui_kit::test]
    fn service_detail_resizes_and_preserves_long_paths(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(1024.), px(860.)), |w, cx| {
            let view = cx.new(|cx| {
                Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    w,
                    cx,
                )
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        cx.update_window(handle.into(),|_,w,cx|{
            w.render_frame(cx);
            let term=cx.new(|_|Terminal::new(80,24));
            let panel=super::super::create(workspace.unwrap().downgrade(),0,term,false,false,w,cx);
            let unit=parse(&format!("Id=test.service\nActiveState=active\nSubState=running\nMainPID=23\nUnitFileState=enabled\nFragmentPath=/etc/{}/test.service","long/".repeat(60))).pop().unwrap();
            details(panel.downgrade(),unit,w,cx);
            w.render_frame(cx);
            let path=w.find("service-path").bounds();
            let before=w.find("service-details").bounds();
            assert!(path.size.height>px(0.) && path.size.width<=before.size.width);
            let start=w.find("service-resize").bounds().center();
            w.drag(start,point(start.x-px(65.),start.y-px(30.)),cx);
            w.render_frame(cx);
            assert!(w.find("service-details").bounds().size.width<before.size.width);
            assert!(w.find("service-more").visible());
        }).unwrap();
    }
}
