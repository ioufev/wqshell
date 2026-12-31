use super::*;
use crate::monitor::detail::tr;
use gpui_kit::component::{
    input::Input,
    table::{Column, DataTable, TableDelegate, TableEvent, TableState},
};

pub(super) fn probe(tab: usize, term: &Entity<Terminal>, cx: &mut Context<Workspace>) {
    let generation = term.read(cx).session_generation();
    let id = term.entity_id();
    let Some(rx)=term.read(cx).exec("if command -v crontab >/dev/null 2>&1; then echo cron; fi; if systemctl --no-pager show -p Version 2>/dev/null | grep -q '^Version='; then echo system; elif systemctl --user --no-pager show -p Version 2>/dev/null | grep -q '^Version='; then echo user; fi".into()) else{return};
    let timer = cx.background_executor().timer(Duration::from_secs(6));
    cx.spawn(async move |owner, cx| {
        let Ok(out) = await_remote_output(rx, timer).await else {
            return;
        };
        let user = out.lines().find_map(|l| match l.trim() {
            "system" => Some(false),
            "user" => Some(true),
            _ => None,
        });
        let _ = owner.update(cx, |ws, cx| {
            if let Some(state) = ws.tool_states.get_mut(&tab)
                && state.terminal.as_ref().is_some_and(|t| {
                    t.entity_id() == id && t.read(cx).session_generation() == generation
                })
            {
                state.cron = out.lines().any(|l| l.trim() == "cron");
                state.service_scope = user;
                cx.notify()
            }
        });
    })
    .detach();
}

#[derive(Clone, Default, PartialEq)]
struct Unit {
    fields: BTreeMap<String, String>,
}
impl Unit {
    fn get(&self, k: &str) -> &str {
        self.fields.get(k).map(String::as_str).unwrap_or("")
    }
    fn id(&self) -> &str {
        self.get("Id")
    }
    fn active(&self) -> bool {
        matches!(
            self.get("ActiveState"),
            "active" | "reloading" | "activating"
        )
    }
    fn custom(&self) -> bool {
        self.get("FragmentPath").starts_with("/etc/systemd/system/")
            || self.get("FragmentPath").contains("/.config/systemd/user/")
    }
    fn pid(&self) -> Option<u32> {
        self.get("MainPID").parse().ok().filter(|&v| v > 0)
    }
    fn memory(&self) -> Option<u64> {
        self.get("MemoryCurrent")
            .parse()
            .ok()
            .filter(|&v| v < i64::MAX as u64)
    }
    fn cell(&self, i: usize) -> String {
        let text = match i {
            0 => self.id().trim_end_matches(".service"),
            1 => match self.get("ActiveState") {
                "active" if self.get("SubState") == "running" => tr("运行中", "Running"),
                "failed" => tr("失败", "Failed"),
                "inactive" => tr("已停止", "Stopped"),
                _ => self.get("SubState"),
            },
            2 => match self.get("UnitFileState") {
                "enabled" => tr("已启用", "Enabled"),
                "disabled" => tr("已禁用", "Disabled"),
                v => v,
            },
            3 => return self.pid().map(|v| v.to_string()).unwrap_or("—".into()),
            4 => return self.memory().map(format_bytes).unwrap_or("—".into()),
            _ => self.get("Description"),
        };
        if text.is_empty() {
            "—".into()
        } else {
            text.to_owned()
        }
    }
    fn actions(&self) -> Vec<(&'static str, &'static str)> {
        let mut list = vec![];
        if self.active() {
            list.push(("restart", tr("重启", "Restart")));
            if self.get("CanReload") == "yes" {
                list.push(("reload", tr("重新加载", "Reload")))
            }
            list.push(("stop", tr("停止", "Stop")))
        } else if self.get("LoadState") == "loaded" {
            list.push(("start", tr("启动", "Start")))
        }
        match self.get("UnitFileState") {
            "enabled" => list.push(("disable", tr("禁用自启动", "Disable at startup"))),
            "disabled" => list.push(("enable", tr("启用自启动", "Enable at startup"))),
            _ => {}
        }
        list
    }
}
fn parse(text: &str) -> Vec<Unit> {
    text.split("\n\n")
        .filter_map(|block| {
            let u = Unit {
                fields: block
                    .lines()
                    .filter_map(|l| l.split_once('=').map(|(k, v)| (k.into(), v.into())))
                    .collect(),
            };
            let id = u.id();
            (id.ends_with(".service")
                && !id.starts_with('-')
                && id.len() <= 255
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.@:-\\.".contains(&c)))
            .then(|| (u.id().to_owned(), u))
        })
        .collect::<BTreeMapById>()
        .into_values()
        .collect()
}
type BTreeMapById = BTreeMap<String, Unit>;
const PROPS: &str = "Id,Description,LoadState,ActiveState,SubState,UnitFileState,MainPID,MemoryCurrent,TasksCurrent,NRestarts,ExecMainStatus,ActiveEnterTimestamp,FragmentPath,CanReload,ControlGroup";
pub(super) fn ctl(user: bool) -> &'static str {
    if user {
        "systemctl --user --no-pager --no-ask-password"
    } else {
        "systemctl --no-pager --no-ask-password"
    }
}
fn list(user: bool) -> String {
    unit_list(user, "service", PROPS)
}
pub(super) fn unit_list(user: bool, kind: &str, props: &str) -> String {
    let c = ctl(user);
    format!(
        r#"export LC_ALL=C
set -f
{c} show -p Version >/dev/null || exit 1
names=$({{ {c} list-unit-files --type={kind} --no-legend; {c} list-units --all --type={kind} --no-legend --plain; }} | awk '$1 ~ /[.]{kind}$/ && $1 !~ /@[.]{kind}$/ {{print $1}}' | sort -u)
[ -n "$names" ] || exit 0
set --
for name in $names; do
 set -- "$@" "$name"
 if [ "$#" -ge 100 ]; then {c} show --property={props} -- "$@"; echo; set --; fi
done
if [ "$#" -gt 0 ]; then {c} show --property={props} -- "$@"; fi
"#
    )
}
type State = TableState<Model>;
struct Model {
    items: Vec<Unit>,
    panel: WeakEntity<Panel>,
    widths: [f32; 6],
}
impl TableDelegate for Model {
    fn columns_count(&self, _: &App) -> usize {
        6
    }
    fn rows_count(&self, _: &App) -> usize {
        self.items.len()
    }
    fn column(&self, i: usize, _: &App) -> Column {
        Column::new(format!("svc-{i}"), "")
            .width(px(self.widths[i]))
            .min_width(px(62.))
            .movable(false)
    }
    fn render_th(&mut self, i: usize, _: &mut Window, cx: &mut Context<State>) -> impl IntoElement {
        let p = self.panel.clone();
        let order = p
            .upgrade()
            .and_then(|v| v.read(cx).sort.filter(|(k, _)| *k == i));
        div()
            .id(("service-sort", i))
            .cursor_pointer()
            .child(
                [
                    tr("名称", "Name"),
                    tr("状态", "State"),
                    tr("自启动", "Startup"),
                    "PID",
                    tr("内存", "Memory"),
                    tr("描述", "Description"),
                ][i],
            )
            .when_some(order, |b, (_, desc)| {
                b.child(if desc { " ↓" } else { " ↑" })
            })
            .on_click(move |_, _, cx| {
                let _ = p.update(cx, |p, cx| {
                    p.sort = Some((i, order.map_or(i >= 3, |(_, d)| !d)));
                    cx.notify()
                });
            })
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<State>,
    ) -> impl IntoElement {
        let u = &self.items[row];
        div()
            .truncate()
            .when(col == 1 && u.get("ActiveState") == "failed", |v| {
                v.text_color(rgb(0xe45449))
            })
            .when(col == 1 && u.active(), |v| v.text_color(rgb(0x18a36b)))
            .child(u.cell(col))
    }
    fn context_menu(
        &mut self,
        row: usize,
        mut menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<State>,
    ) -> PopupMenu {
        let Some(u) = self.items.get(row) else {
            return menu;
        };
        let mut ops = vec![
            ("detail", tr("查看详情", "Details")),
            ("logs", tr("查看日志", "Logs")),
        ];
        if u.pid().is_some() {
            ops.push(("pid", tr("查看主进程", "Main process")))
        }
        if !u.get("FragmentPath").is_empty() {
            ops.push(("file", tr("在文件中打开", "Show in files")))
        }
        ops.push(("copy", tr("复制服务名", "Copy unit name")));
        ops.extend(u.actions());
        for (verb, label) in ops {
            let p = self.panel.clone();
            let unit = u.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .on_click(move |_, w, cx| dispatch(&p, unit.clone(), verb, w, cx)),
            )
        }
        menu
    }
}

pub(super) struct Panel {
    owner: WeakEntity<Workspace>,
    tab: usize,
    term: Entity<Terminal>,
    generation: u64,
    table: Entity<State>,
    input: Entity<InputState>,
    _sub: Subscription,
    user: bool,
    busy: bool,
    filter: usize,
    sort: Option<(usize, bool)>,
    rows: Vec<Unit>,
    status: String,
    sudo: bool,
}
pub(super) fn create(
    owner: WeakEntity<Workspace>,
    tab: usize,
    term: Entity<Terminal>,
    user: bool,
    w: &mut Window,
    cx: &mut App,
) -> Entity<Panel> {
    cx.new(|cx: &mut Context<Panel>| {
        let panel = cx.weak_entity();
        let table = cx.new(|cx| {
            TableState::new(
                Model {
                    items: vec![],
                    panel: panel.clone(),
                    widths: crate::columns::load("services", [200., 96., 100., 80., 110., 340.]),
                },
                w,
                cx,
            )
            .col_resizable(true)
            .row_header(false)
        });
        w.subscribe(&table, cx, move |table, e, w, cx| match e {
            TableEvent::DoubleClickedRow(i) => {
                let u = table.read(cx).delegate().items.get(*i).cloned();
                if let Some(u) = u {
                    dispatch(&panel, u, "detail", w, cx)
                }
            }
            TableEvent::ColumnWidthsChanged(v) => {
                crate::columns::save("services", v.iter().map(|x| x.as_f32()).collect())
            }
            _ => {}
        })
        .detach();
        let input = cx
            .new(|cx| InputState::new(w, cx).placeholder(tr("搜索服务或描述", "Search services")));
        let sub = cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify());
        Panel {
            owner,
            tab,
            generation: term.read(cx).session_generation(),
            term,
            table,
            input,
            _sub: sub,
            user,
            busy: false,
            filter: 0,
            sort: None,
            rows: vec![],
            status: String::new(),
            sudo: false,
        }
    })
}
impl Panel {
    fn valid(&self, cx: &App) -> bool {
        let t = self.term.read(cx);
        t.is_connected() && t.session_generation() == self.generation
    }
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.execute(None, None, cx)
    }
    fn execute(
        &mut self,
        action: Option<String>,
        password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy || !self.valid(cx) {
            return;
        }
        let cmd = action.clone().unwrap_or_else(|| list(self.user));
        let rx = if let Some(pass) = password {
            self.term.read(cx).session_writer().and_then(|w| {
                w.exec_sudo(
                    crate::docker_session::sudo_command(&cmd),
                    (!pass.is_empty()).then_some(pass),
                )
                .ok()
            })
        } else {
            self.term.read(cx).exec(cmd)
        };
        let Some(rx) = rx else { return };
        self.status = tr("正在处理…", "Working…").into();
        self.busy = true;
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(20));
        cx.spawn(async move |p, cx| {
            let result = await_remote_output(rx, timer).await;
            let _ = p.update(cx, |p, cx| {
                p.busy = false;
                if !p.valid(cx) {
                    return;
                }
                match result {
                    Ok(_) if action.is_some() => p.load(cx),
                    Ok(text) => {
                        p.rows = parse(&text);
                        p.status = if p.rows.is_empty() {
                            tr(
                                "未找到服务，请检查当前用户会话。",
                                "No units. Check the selected session.",
                            )
                            .into()
                        } else {
                            String::new()
                        };
                    }
                    Err(e) => {
                        p.status = format!(
                            "{} · {e}",
                            if p.user {
                                tr(
                                    "用户服务不可用或操作失败",
                                    "User service unavailable or action failed",
                                )
                            } else {
                                tr(
                                    "查询或操作失败，请检查权限",
                                    "Query or action failed. Check permissions",
                                )
                            }
                        )
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search = self.input.read(cx).value().to_lowercase();
        let filters: [fn(&Unit) -> bool; 4] = [
            |_| true,
            |u| u.get("SubState") == "running",
            |u| u.get("ActiveState") == "failed",
            Unit::custom,
        ];
        let mut rows = self
            .rows
            .iter()
            .filter(|u| {
                filters[self.filter](u)
                    && format!("{} {}", u.id(), u.get("Description"))
                        .to_lowercase()
                        .contains(&search)
            })
            .cloned()
            .collect::<Vec<_>>();
        if let Some((i, desc)) = self.sort {
            rows.sort_by(|a, b| {
                let cmp = match i {
                    3 => a.pid().cmp(&b.pid()),
                    4 => a.memory().cmp(&b.memory()),
                    _ => a.cell(i).cmp(&b.cell(i)),
                };
                if desc { cmp.reverse() } else { cmp }
            })
        }
        self.table.update(cx, |t, cx| {
            if t.delegate().items != rows {
                let sel = t
                    .selected_row()
                    .and_then(|i| t.delegate().items.get(i))
                    .and_then(|old| rows.iter().position(|u| u.id() == old.id()));
                t.delegate_mut().items = rows;
                if let Some(i) = sel {
                    t.set_selected_row(i, cx)
                } else {
                    t.clear_selection(cx)
                }
                cx.notify();
            }
        });
        let mut bar = h_flex().flex_wrap().px_2().gap_1().child(
            crate::dialog_input::field_input(&self.input, cx, Input::new(&self.input).small())
                .w(px(195.)),
        );
        for (i, label) in [
            tr("全部", "All"),
            tr("运行中", "Running"),
            tr("异常", "Failed"),
            tr("本机配置", "Local"),
        ]
        .into_iter()
        .enumerate()
        {
            let n = self.rows.iter().filter(|u| filters[i](u)).count();
            bar = bar.child(
                Button::new(("svc-filter", i))
                    .small()
                    .ghost()
                    .label(format!("{label} {n}"))
                    .when(i == self.filter, |b| b.primary())
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.filter = i;
                        cx.notify()
                    })),
            )
        }
        v_flex()
            .size_full()
            .gap_1()
            .py_1()
            .child(
                bar.child(div().flex_1())
                    .child(
                        Button::new("scope")
                            .small()
                            .outline()
                            .disabled(self.busy)
                            .label(if self.user {
                                tr("用户服务", "User")
                            } else {
                                tr("系统服务", "System")
                            })
                            .on_click(cx.listener(|p, _, _, cx| {
                                p.user = !p.user;
                                p.sudo = false;
                                p.rows.clear();
                                p.load(cx)
                            })),
                    )
                    .when(!self.user, |b| {
                        b.child(
                            Button::new("svc-sudo")
                                .small()
                                .ghost()
                                .label("sudo")
                                .when(self.sudo, |b| b.primary())
                                .on_click(cx.listener(|p, _, _, cx| {
                                    p.sudo = !p.sudo;
                                    cx.notify()
                                })),
                        )
                    })
                    .child(
                        Button::new("svc-refresh")
                            .small()
                            .ghost()
                            .disabled(self.busy)
                            .label(t!("Refresh"))
                            .on_click(cx.listener(|p, _, _, cx| p.load(cx))),
                    ),
            )
            .when(!self.status.is_empty(), |b| {
                b.child(div().px_2().text_xs().child(self.status.clone()))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&self.table).small().bordered(false)),
            )
    }
}

fn dispatch(
    panel: &WeakEntity<Panel>,
    unit: Unit,
    verb: &'static str,
    w: &mut Window,
    cx: &mut App,
) {
    let Some(p) = panel.upgrade() else { return };
    let v = p.read(cx);
    if !v.valid(cx) || v.busy {
        return;
    }
    let user = v.user;
    let term = v.term.clone();
    let owner = v.owner.clone();
    let tab = v.tab;
    let id = unit.id().to_owned();
    match verb {
        "detail" => details(panel.clone(), unit, w, cx),
        "logs" => {
            if let Err(e) = crate::docker_session::remote_logs(term, id, Some(user), cx) {
                p.update(cx, |p, cx| {
                    p.status = e.to_string();
                    cx.notify()
                })
            }
        }
        "pid" => {
            if let Some(pid) = unit.pid() {
                show_pid(owner, tab, term, pid, None, w, cx)
            }
        }
        "file" => {
            let path = unit.get("FragmentPath");
            if path.starts_with('/') {
                w.close_dialog(cx);
                let _ = owner.update(cx, |ws, cx| {
                    ws.reveal_host_entry(tab, path.into(), Some((false, w.window_handle())), w, cx)
                });
            }
        }
        "copy" => cx.write_to_clipboard(ClipboardItem::new_string(id)),
        _ => {
            let Some((verb, label)) = unit.actions().into_iter().find(|(a, _)| *a == verb) else {
                return;
            };
            let sudo = v.sudo && !user;
            let cmd = format!("{} {verb} -- {}", ctl(user), shell_quote(&id));
            let weak = panel.clone();
            let scope = if user {
                tr("用户服务", "User service")
            } else if sudo {
                "sudo"
            } else {
                tr("系统服务", "System service")
            };
            w.open_alert_dialog(cx, move |alert, _, _| {
                let weak = weak.clone();
                let cmd = cmd.clone();
                crate::overlay::alert(alert)
                    .title(format!("{label} {id} ?"))
                    .description(format!(
                        "{scope} · {}",
                        tr(
                            "操作可能中断 SSH、网络或依赖该服务的应用。",
                            "This may interrupt SSH, networking or dependent applications."
                        )
                    ))
                    .button_props(DialogButtonProps::default().ok_text(label).on_ok(
                        move |_, w, cx| {
                            let weak = weak.clone();
                            let cmd = cmd.clone();
                            let run = move |password: Option<String>, cx: &mut App| {
                                let _ = weak.update(cx, |p, cx| {
                                    if p.user == user {
                                        p.execute(Some(cmd.clone()), password, cx)
                                    }
                                });
                            };
                            if sudo {
                                w.defer(cx, move |w, cx| {
                                    crate::docker_session::sudo_prompt(w, cx, move |pass, cx| {
                                        run(Some(pass), cx)
                                    })
                                })
                            } else {
                                run(None, cx)
                            }
                            true
                        },
                    ))
            });
        }
    }
}

pub(super) fn show_pid(
    owner: WeakEntity<Workspace>,
    tab: usize,
    term: Entity<Terminal>,
    pid: u32,
    started: Option<u64>,
    w: &mut Window,
    cx: &mut App,
) {
    let generation = term.read(cx).session_generation();
    let Some(rx) = term.read(cx).exec(process_snapshot_command(Some(pid))) else {
        return;
    };
    let handle = w.window_handle();
    let timer = cx.background_executor().timer(Duration::from_secs(8));
    cx.spawn(async move |cx| {
        let result = await_remote_output(rx, timer).await.ok().and_then(|text| {
            parse_processes(&text).into_iter().find(|p| {
                p.pid == pid && started.is_none_or(|s| p.started.parse::<u64>().ok() == Some(s))
            })
        });
        let _ = handle.update(cx, |_, w, cx| {
            let _ = owner.update(cx, |ws, cx| {
                if term.read(cx).session_generation() != generation
                    || ws.tool_states.get(&tab).and_then(|s| s.terminal.as_ref()) != Some(&term)
                {
                    return;
                }
                if let Some(process) = result {
                    ws.open_process_detail(tab, process, w, cx)
                } else {
                    w.open_alert_dialog(cx, |a, _, _| {
                        crate::overlay::alert(a)
                            .title(tr("进程已退出或不可访问", "Process exited or unavailable"))
                    });
                }
            });
        });
    })
    .detach();
}

fn details(panel: WeakEntity<Panel>, unit: Unit, w: &mut Window, cx: &mut App) {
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
{ctl} show --property={PROPS} -- {unit_name} || exit 1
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
    if let Some(rx) = term.read(cx).exec(cmd) {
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
    }
    w.open_dialog(cx, move |d, w, cx| {
        let data = info.read(cx);
        let unit = data.0.clone();
        let groups = data.1.clone();
        let logs = data.2.clone();
        let panel = panel.clone();
        let owner = owner.clone();
        let height = (w.viewport_size().height - px(152.)).clamp(px(120.), px(570.));
        crate::overlay::panel(d)
            .title(unit.id().to_owned())
            .width(px(670.))
            .content(move |body, _, cx| {
                use gpui_kit::component::scroll::ScrollableElement as _;
                let mut ops = h_flex().gap_2().flex_wrap();
                let mut actions = vec![("logs", tr("查看日志", "Logs"))];
                if unit.pid().is_some() {
                    actions.push(("pid", tr("主进程", "Process")))
                }
                if unit.get("FragmentPath").starts_with('/') {
                    actions.push(("file", tr("在文件中打开", "Show in files")))
                }
                actions.extend(unit.actions());
                for (verb, label) in actions {
                    let p = panel.clone();
                    let u = unit.clone();
                    ops = ops.child(Button::new(verb).small().outline().label(label).on_click(
                        move |_, w, cx| {
                            if !matches!(verb, "pid" | "logs" | "file") {
                                w.close_dialog(cx)
                            }
                            dispatch(&p, u.clone(), verb, w, cx)
                        },
                    ))
                }
                let mut content = v_flex().gap_2().child(unit.cell(5)).child(ops);
                let mut card = visual::detail_section(cx).gap_2();
                for (name, value) in [
                    (tr("运行状态", "Status"), unit.cell(1)),
                    (tr("自启动", "Startup"), unit.cell(2)),
                    ("PID", unit.cell(3)),
                    (tr("内存", "Memory"), unit.cell(4)),
                    (
                        tr("启动时间", "Started"),
                        unit.get("ActiveEnterTimestamp").into(),
                    ),
                    (tr("任务数", "Tasks"), unit.get("TasksCurrent").into()),
                    (tr("重启次数", "Restarts"), unit.get("NRestarts").into()),
                    (
                        tr("退出状态", "Exit status"),
                        unit.get("ExecMainStatus").into(),
                    ),
                    (tr("服务文件", "Unit file"), unit.get("FragmentPath").into()),
                    ("cgroup", unit.get("ControlGroup").into()),
                ] {
                    if !value.is_empty() {
                        card = card.child(
                            h_flex()
                                .child(
                                    div()
                                        .w(px(128.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(name),
                                )
                                .child(div().flex_1().child(value)),
                        )
                    }
                }
                content = content.child(card);
                for (i, g) in groups.iter().enumerate() {
                    let owner = owner.clone();
                    let g = g.clone();
                    content = content.child(
                        h_flex().child(
                            Button::new(("service-port", i))
                                .small()
                                .ghost()
                                .label(format!("{}  {} ↗", g.protocol, g.local))
                                .on_click(move |_, w, cx| {
                                    if let Ok(f) = owner
                                        .update(cx, |_, cx| Workspace::forwarding_shortcut(tab, cx))
                                    {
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
                    )
                }
                body.child(
                    content
                        .child(
                            visual::detail_section(cx)
                                .child(tr("最近日志", "Recent logs"))
                                .child(div().text_xs().child(logs.clone())),
                        )
                        .id("service-body")
                        .max_h(height)
                        .overflow_y_scrollbar(),
                )
            })
    });
}

#[cfg(test)]
mod tests {
    use super::{list, parse};
    #[test]
    fn states() {
        let rows = parse(
            "Id=web@1.service\nMainPID=43\nActiveState=active\nSubState=running\nCanReload=yes\nFragmentPath=/etc/systemd/system/web.service\n\nId=-evil.service\n\nId=a.service;id\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid(), Some(43));
        assert!(rows[0].custom());
        assert!(rows[0].actions().iter().any(|a| a.0 == "reload"));
        assert!(list(true).contains("--user"));
        assert!(!list(false).contains("--user"));
    }
}
