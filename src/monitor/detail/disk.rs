use super::*;
use gpui_kit::{ScrollStrategy, UniformListScrollHandle, uniform_list};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Coverage {
    #[default]
    Normal,
    Denied,
    Partial,
    Failed,
    Mount,
    Empty,
}
#[derive(Clone, Debug)]
struct Entry {
    path: String,
    kind: u8,
    bytes: Option<u64>,
    coverage: Coverage,
}
impl Entry {
    fn size_label(&self, busy: bool) -> String {
        match self.coverage {
            Coverage::Denied => tr("无权限", "No access").into(),
            Coverage::Mount => tr("独立挂载", "Mount point").into(),
            Coverage::Failed => tr("获取失败", "Unavailable").into(),
            Coverage::Empty => format_bytes(0),
            Coverage::Partial => self
                .bytes
                .map(|b| format!("≥ {}", format_bytes(b)))
                .unwrap_or_else(|| tr("统计不完整", "Incomplete").into()),
            Coverage::Normal if busy && self.dir() => "…".into(),
            Coverage::Normal => self.bytes.map(format_bytes).unwrap_or_else(|| "—".into()),
        }
    }
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }
    fn dir(&self) -> bool {
        self.kind == b'd'
    }
}
#[derive(Default)]
struct Listing {
    rows: Vec<Entry>,
    index: HashMap<String, usize>,
    total: Option<u64>,
    partial: bool,
    device: Option<String>,
    denied: bool,
    measured: std::collections::HashSet<usize>,
    inodes: std::collections::HashSet<String>,
}
impl Listing {
    fn record(&mut self, record: &[u8], parent: &str, unit: u64) {
        if !self.parse(record, parent, unit) {
            self.partial = true
        }
    }
    fn parse(&mut self, record: &[u8], parent: &str, unit: u64) -> bool {
        let Ok(line) = std::str::from_utf8(record) else {
            return false;
        };
        if line == "!started" {
            return true;
        }
        if line == "!denied" {
            self.denied = true;
            self.partial = true;
            return true;
        }
        let mut coverage = Coverage::Normal;
        let (kind, line) = if let Some(rest) = line.strip_prefix('@') {
            let Some((k, value)) = rest.split_once('\t') else {
                return false;
            };
            let k = if let Some((kind, dev)) = k.split_once('/') {
                if value
                    .split_once('\t')
                    .is_some_and(|(_, path)| path == parent)
                {
                    self.device = Some(dev.to_owned());
                    return true;
                }
                if self.device.as_deref() != Some(dev) {
                    coverage = Coverage::Mount;
                }
                kind
            } else {
                k
            };
            if let Some((_, inode)) = k.split_once(':')
                && !self.inodes.insert(inode.to_string())
            {
                // Keep the name visible, without adding a second copy of its blocks.
                return self.parse(
                    format!("@f\t0\t{}", value.split_once('\t').map_or("", |x| x.1)).as_bytes(),
                    parent,
                    unit,
                );
            }
            let kind = match k.as_bytes().first().copied() {
                Some(b'!' | b'e' | b'm') => {
                    if coverage != Coverage::Mount {
                        coverage = match k.as_bytes()[0] {
                            b'!' => Coverage::Denied,
                            b'm' => Coverage::Mount,
                            _ => Coverage::Empty,
                        };
                    }
                    Some(b'd')
                }
                other => other,
            };
            (kind, value)
        } else {
            (None, line)
        };
        let Some((n, path)) = line.split_once('\t') else {
            return false;
        };
        let Some(bytes) = n
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_mul(if kind.is_some() { 512 } else { unit }))
        else {
            return false;
        };
        if path == parent && kind.is_none() {
            self.total = Some(bytes);
            return true;
        }
        let Some(name) = path
            .strip_prefix(parent.trim_end_matches('/'))
            .and_then(|s| s.strip_prefix('/'))
        else {
            return false;
        };
        if matches!(name, "" | "." | "..")
            || name.contains('/')
            || name.chars().any(char::is_control)
        {
            return false;
        }
        if let Some(kind) = kind {
            if self.index.contains_key(path) {
                return false;
            }
            if coverage == Coverage::Denied {
                self.partial = true;
            }
            self.index.insert(path.to_owned(), self.rows.len());
            self.rows.push(Entry {
                path: path.into(),
                kind,
                bytes: (kind != b'd' && coverage != Coverage::Mount).then_some(bytes),
                coverage,
            });
        } else if let Some(&i) = self.index.get(path) {
            let row = &mut self.rows[i];
            match row.coverage {
                Coverage::Denied | Coverage::Mount => (),
                Coverage::Empty => row.bytes = Some(0),
                _ => row.bytes = Some(bytes),
            }
            self.measured.insert(i);
        } else {
            return false;
        }
        true
    }
    fn counted_bytes(&self) -> Option<u64> {
        if self.partial {
            // A failed du can include the inode of an unreadable directory in the
            // parent total. Only add entries for which we can show a measurement.
            self.rows
                .iter()
                .filter_map(|r| r.bytes)
                .reduce(u64::saturating_add)
        } else if self.rows.is_empty() {
            self.total.map(|_| 0)
        } else {
            self.total
        }
    }
    fn shares(&self, busy: bool) -> bool {
        !busy && !self.partial && self.counted_bytes().is_some_and(|n| n > 0)
    }
    // GNU, BSD and BusyBox use different diagnostic prefixes. Unattributed
    // failures must never make a directory look completely measured.
    fn error(&mut self, parent: &str, message: &str) {
        self.partial = true;
        let mut unknown = message.is_empty() || message.len() >= 8192;
        for line in message.lines() {
            let Some((path, reason)) = line.rsplit_once(": ") else {
                unknown = true;
                continue;
            };
            let Some(start) = path.find(parent) else {
                unknown = true;
                continue;
            };
            let path = path[start..]
                .strip_suffix('\'')
                .filter(|_| path[..start].ends_with('\''))
                .unwrap_or(&path[start..]);
            let denied = matches!(reason, "Permission denied" | "Operation not permitted");
            if path == parent {
                self.denied |= denied;
                unknown = true;
                continue;
            }
            let Some(relative) = path
                .strip_prefix(parent.trim_end_matches('/'))
                .and_then(|s| s.strip_prefix('/'))
            else {
                unknown = true;
                continue;
            };
            let direct =
                &path[..path.len() - relative.len() + relative.split('/').next().unwrap().len()];
            let Some(&i) = self.index.get(direct) else {
                unknown = true;
                continue;
            };
            let r = &mut self.rows[i];
            if direct == path {
                r.coverage = if denied {
                    Coverage::Denied
                } else {
                    Coverage::Failed
                };
                r.bytes = None;
            } else if r.coverage == Coverage::Normal {
                r.coverage = Coverage::Partial;
            }
        }
        if unknown {
            for r in &mut self.rows {
                if r.dir() && r.coverage == Coverage::Normal {
                    r.coverage = Coverage::Partial;
                }
            }
        }
    }
    fn finish(&mut self, directories_only: bool) {
        if self.total.is_none() {
            self.partial = true;
        }
        for (i, r) in self.rows.iter_mut().enumerate() {
            if !self.measured.contains(&i) && (!directories_only || r.dir()) {
                // du reports a hard-linked inode only once. Never count the stat estimate again.
                r.bytes = None;
                if r.dir() && !matches!(r.coverage, Coverage::Mount | Coverage::Denied) {
                    r.coverage = Coverage::Failed;
                    self.partial = true;
                }
            }
        }
        self.inodes = Default::default();
        self.index = Default::default();
        self.measured = Default::default();
    }
}
fn command(path: &str, sudo: bool) -> String {
    // Run both phases under the same identity. Pass paths as positional arguments.
    let script = r#"export LC_ALL=C
exec </dev/null
printf '!started\0'
p=$1
if test -L "$p" || ! test -d "$p"; then exit 1; fi
if ! test -r "$p" || ! test -x "$p"; then printf '!denied\0'; exit 0; fi
if du --version 2>/dev/null | grep -q GNU && find --version 2>/dev/null | grep -q GNU; then
  find "$p" -maxdepth 1 -xdev \
    \( -type d \( ! -readable -o ! -executable \) -printf '@!/%D\t%b\t%p\0' \) -o \
    \( -type d -empty -printf '@e/%D\t%b\t%p\0' \) -o -printf '@%y/%D\t%b\t%p\0' || exit 1
  exec du -ax -B1 --max-depth=1 --null -- "$p"
else
  cd "$p" || exit 1
  case "$(uname -s)" in Darwin|*BSD) bsd=1;; *) bsd=0;; esac
  if test "$bsd" = 1; then dev=$(stat -f %d .) || exit 1; else dev=$(stat -c %d .) || exit 1; fi
  for f in .[!.]* ..?* *; do
    test -e "$f" || test -L "$f" || continue
    case "$f" in *[[:cntrl:]]*) exit 1;; esac
    if test -L "$f"; then t=l; elif test -d "$f"; then t=d; elif test -f "$f"; then t=f; else t=o; fi
    if test "$bsd" = 1; then
      b=$(stat -f "%b %d:%i" "./$f") || exit 1
    else
      b=$(stat -c "%b %d:%i" "./$f") || exit 1
    fi
    if test "$t" = d; then
      case "$b" in
        *" $dev:"*) if ! test -r "./$f" || ! test -x "./$f"; then t='!'
          else
            t=e
            for child in "./$f"/.[!.]* "./$f"/..?* "./$f"/*; do
              if test -e "$child" || test -L "$child"; then t=d; break; fi
            done
          fi;;
        *) t=m;;
      esac
    fi
    printf '@%s:%s\t%s\t%s/%s\0' "$t" "${b#* }" "${b%% *}" "${p%/}" "$f"
  done
  printf 'KiB\0'
  exec du -x -k -d 1 "$p"
fi"#;
    format!(
        "{}sh -c {} sh {}",
        if sudo {
            format!(
                "exec sudo -S -p {} -u root -- ",
                shell_quote(wqshell_ssh::SUDO_PROMPT)
            )
        } else {
            String::new()
        },
        shell_quote(script),
        shell_quote(path)
    )
}
#[derive(Default)]
pub(super) struct Browser {
    data: Rc<RefCell<Listing>>,
    scroll: UniformListScrollHandle,
    cache: VecDeque<(
        String,
        Rc<RefCell<Listing>>,
        UniformListScrollHandle,
        Option<String>,
    )>,
    overview: gpui_kit::ScrollHandle,
}
const COLORS: [u32; 6] = [0x4189ee, 0x835edc, 0x15ac94, 0xed9950, 0xd16291, 0x96a5ba];
fn risk(p: f32) -> u32 {
    if p >= 90. {
        0xe34e58
    } else if p >= 80. {
        0xea962d
    } else {
        COLORS[0]
    }
}
fn meter(p: f32, color: u32) -> Div {
    div()
        .w_full()
        .rounded_full()
        .h(px(6.))
        .bg(Hsla::from(rgb(0x8195af)).opacity(0.16))
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative((p / 100.).clamp(0., 1.)))
                .bg(rgb(color)),
        )
}
fn sort(data: &mut Listing, name: bool, reverse: bool) {
    data.rows.sort_unstable_by(|a, b| {
        let cmp = if name {
            a.path.cmp(&b.path)
        } else {
            b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path))
        };
        if reverse { cmp.reverse() } else { cmp }
    });
}
impl Detail {
    fn visit(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.valid(cx) {
            return;
        }
        let cacheable = self.task.is_none() && !self.path.is_empty() && {
            let data = self.disk.data.borrow();
            data.total.is_some() && !data.partial && data.rows.len() <= 20000
        };
        self.task = None;
        if cacheable {
            self.disk.cache.push_back((
                self.path.clone(),
                self.disk.data.clone(),
                self.disk.scroll.clone(),
                self.selected.take(),
            ));
            while self.disk.cache.len() > 12 {
                self.disk.cache.pop_front();
            }
        }
        // Crossing into another filesystem must also change the capacity and breadcrumbs.
        let mount = self
            .owner
            .read(cx)
            .metrics
            .as_ref()
            .and_then(|m| m.mounts.iter().find(|m| m.path == path))
            .cloned();
        if let Some(mount) = mount
            && !matches!(&self.page,Page::Storage(Some(current)) if current.path==path)
        {
            self.page = Page::Storage(Some(mount));
            self.inode.clear();
            self.info.clear();
            self.refresh(cx);
        }
        self.path = path;
        self.selected = None;
        self.status.clear();
        self.disk.scroll = UniformListScrollHandle::new();
        self.disk.data = Default::default();
        if self.path.is_empty() {
            self.page = Page::Storage(None);
            self.poll = None;
            self.expanded = false;
        } else if let Some(i) = self.disk.cache.iter().position(|(p, ..)| p == &self.path) {
            let (_, data, scroll, selected) = self.disk.cache.remove(i).unwrap();
            self.disk.data = data;
            self.selected = selected;
            self.disk.scroll = scroll;
            sort(&mut self.disk.data.borrow_mut(), self.by_name, self.reverse);
        } else {
            self.scan(cx);
        }
        cx.notify();
    }
    pub(super) fn scan(&mut self, cx: &mut Context<Self>) {
        self.start_scan(self.sudo, None, cx)
    }
    fn prompt_scan(&self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::{
            dialog::{DialogAction, DialogButtonProps, DialogClose},
            input::{InputContentType, InputState},
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("远程 sudo 密码", "Remote sudo password"))
        });
        let focus = input.clone();
        let view = cx.weak_entity();
        let path = self.path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let field = input.clone();
            let view = view.clone();
            let path = path.clone();
            crate::overlay::form(dialog)
                .title(tr("使用 sudo 分析目录", "Scan directory with sudo"))
                .width(px(410.))
                .content(move |body, w, cx| {
                    body.child(tr(
                        "输入当前登录用户的密码，仅用于本次扫描。",
                        "Enter the login user's password for this scan only.",
                    ))
                    .child(crate::dialog_input::form_input(&field, w, cx, |input| {
                        input
                            .id("disk-password")
                            .content_type(InputContentType::Password)
                    }))
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(tr("取消", "Cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("scan-auth")
                                    .primary()
                                    .label(tr("重新扫描", "Rescan")),
                            ),
                        ),
                )
                .button_props(DialogButtonProps::default().on_ok(move |_, w, cx| {
                    if input.read(cx).value().is_empty() {
                        return false;
                    }
                    let _ = view.update(cx, |d, cx| {
                        if d.path == path && d.valid(cx) && d.task.is_none() {
                            let password = input.read(cx).value().to_string();
                            input.update(cx, |i, cx| i.set_value("", w, cx));
                            d.start_scan(true, Some(password), cx);
                        }
                    });
                    true
                }))
        });
        crate::dialog_input::focus_name_on_open(&focus, None, window, cx);
    }
    fn start_scan(&mut self, elevated: bool, password: Option<String>, cx: &mut Context<Self>) {
        self.task = None;
        if !self.valid(cx) || self.path.is_empty() {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            self.status = tr("连接不可用", "Disconnected").into();
            return;
        };
        let cmd = command(&self.path, elevated);
        let stream = if elevated {
            writer.stream_sudo_stdout(cmd, password)
        } else {
            writer.stream_stdout(cmd)
        };
        let authorizing = elevated && !self.sudo;
        if !elevated {
            self.sudo = false;
        }
        let path = self.path.clone();
        let data = Rc::new(RefCell::new(Listing::default()));
        if !authorizing {
            self.disk.data = data.clone();
        }
        self.selected = None;
        self.status = tr("正在统计…", "Scanning…").into();
        cx.notify();
        self.task = Some(cx.spawn(async move |weak, cx| {
            let timeout = cx.background_executor().timer(Duration::from_secs(120));
            let mut unit = 1;
            let operation = async {
                let mut stream = stream?;
                let mut pending = Vec::new();
                let mut received = 0;
                let mut last = None;
                while let Some(chunk) = stream.recv().await {
                    let bytes = chunk?;
                    received += bytes.len();
                    if received > 32 * 1024 * 1024 {
                        bail!(tr("超过数据上限", "Data limit exceeded"))
                    }
                    let mut changed = false;
                    for byte in bytes {
                        let separator = if unit == 1 { 0 } else { b'\n' };
                        if byte != separator {
                            pending.push(byte);
                            continue;
                        }
                        if pending == b"KiB" {
                            unit = 1024;
                        } else {
                            data.borrow_mut().record(&pending, &path, unit);
                            changed = true;
                        }
                        pending.clear();
                    }
                    if changed
                        && last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(160))
                    {
                        weak.update(cx, |d, cx| {
                            if Rc::ptr_eq(&data, &d.disk.data) {
                                cx.notify();
                            }
                        })?;
                        last = Some(Instant::now());
                        cx.background_executor()
                            .timer(Duration::from_millis(1))
                            .await;
                    }
                }
                if !pending.is_empty() {
                    data.borrow_mut().partial = true;
                }
                Ok::<_, anyhow::Error>(())
            };
            let result = tokio::select! {
                _ = timeout => Err(anyhow::anyhow!(tr("操作超时","Timed out"))),
                r = operation => r
            };
            let _ = weak.update(cx, |d, cx| {
                d.task = None;
                if !d.valid(cx) || path != d.path {
                    return;
                }
                if elevated
                    && result
                        .as_ref()
                        .is_err_and(|e| e.is::<wqshell_ssh::SudoPasswordRequired>())
                {
                    d.status = tr("需要 sudo 授权", "sudo authentication required").into();
                    d.sudo = false;
                    d.disk.cache.clear();
                    if !authorizing {
                        d.disk.data.borrow_mut().partial = true;
                    }
                    let window = d.window;
                    let view = cx.weak_entity();
                    cx.defer(move |cx| {
                        let _ = cx.update_window(window, |_, window, cx| {
                            let _ = view.update(cx, |d, cx| {
                                if d.valid(cx) && d.path == path && d.task.is_none() {
                                    d.prompt_scan(window, cx)
                                }
                            });
                        });
                    });
                    cx.notify();
                    return;
                }
                let mut list = data.borrow_mut();
                if let Err(e) = &result {
                    list.error(&path, &e.to_string());
                }
                list.finish(unit == 1024);
                sort(&mut list, d.by_name, d.reverse);
                let failed = list.rows.is_empty() && list.total.is_none() && !list.denied;
                if d.sudo != elevated || failed {
                    d.disk.cache.clear();
                }
                d.sudo = elevated && !failed;
                let restricted = list
                    .rows
                    .iter()
                    .filter(|r| r.coverage == Coverage::Denied)
                    .count();
                let root = d
                    .owner
                    .read(cx)
                    .host
                    .as_ref()
                    .is_some_and(|h| h.username == "root");
                d.status = if failed {
                    let reason = result.err().map(|e| e.to_string()).unwrap_or_default();
                    if reason.contains("sudo rejected") || reason.contains("incorrect password") {
                        tr(
                            "sudo 密码错误，请重试",
                            "Incorrect sudo password. Try again.",
                        )
                        .into()
                    } else {
                        format!("{} {reason}", tr("扫描失败", "Scan failed"))
                    }
                } else if list.partial {
                    let mut text = if list.denied {
                        tr("无权访问此目录", "Access denied").into()
                    } else if restricted > 0 {
                        format!(
                            "{restricted} {}",
                            tr(
                                "个目录无权限，统计不完整",
                                "inaccessible folders · Incomplete scan"
                            )
                        )
                    } else {
                        tr("统计不完整", "Incomplete scan").into()
                    };
                    if !elevated
                        && !root
                        && (list.denied
                            || restricted > 0
                            || result
                                .as_ref()
                                .is_err_and(|e| e.to_string().contains("Permission denied")))
                    {
                        text.push_str(tr(" · 可使用 sudo 重新扫描", " · Rescan with sudo"));
                    } else if let Err(err) = result {
                        text.push_str(&format!(" · {err}"));
                    }
                    text
                } else {
                    String::new()
                };
                if !failed || !authorizing {
                    d.disk.data = data.clone();
                }
                cx.notify();
            });
        }));
    }
    fn pick_disk(&mut self, entry: &Entry, double: bool, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.selected = Some(entry.path.clone());
        if double {
            if entry.dir() {
                self.visit(entry.path.clone(), cx)
            } else {
                self.disk_action(0, entry.path.clone(), w, cx);
            }
        }
        cx.notify()
    }
    fn disk_action(&self, which: usize, path: String, w: &mut Window, cx: &mut Context<Self>) {
        if !self.valid(cx) {
            return;
        }
        let id = self.terminal.entity_id();
        let action = match which {
            0 => ProcessAction::Files(id, path),
            1 => ProcessAction::TerminalDir(id, path),
            2 => {
                cx.write_to_clipboard(ClipboardItem::new_string(path));
                return;
            }
            _ => ProcessAction::DiskFile(id, path, which == 4),
        };
        let owner = self.owner.clone();
        w.close_dialog(cx);
        owner.update(cx, |p, cx| p.process_action(action, w, cx));
    }
    pub(super) fn disk_view(&self, cx: &Context<Self>) -> Div {
        let owner = self.owner.read(cx);
        let muted = cx.theme().muted_foreground;
        let busy = self.task.is_some();
        let mut panel = v_flex().size_full().min_h_0().gap_2().text_sm().pb_3();
        let mut tools = h_flex().gap_2().items_center();
        let Page::Storage(Some(mount)) = &self.page else {
            let mut mounts = owner
                .metrics
                .as_ref()
                .map(|m| m.mounts.clone())
                .unwrap_or_default();
            mounts.sort_by(|a, b| {
                (b.path == "/").cmp(&(a.path == "/")).then_with(|| {
                    percentage(b.total.saturating_sub(b.available), b.total)
                        .total_cmp(&percentage(a.total.saturating_sub(a.available), a.total))
                })
            });
            let mut list = v_flex()
                .id("disk-overview")
                .test_support()
                .track_scroll(&self.disk.overview)
                .flex_1()
                .min_h_0()
                .gap_2()
                .overflow_y_scroll()
                .on_click(cx.listener(|d, _, _, cx| {
                    d.selected = None;
                    cx.notify()
                }));
            for (i, m) in mounts.into_iter().enumerate() {
                let used = m.total.saturating_sub(m.available);
                let p = percentage(used, m.total);
                let path = m.path.clone();
                list = list.child(
                    visual::detail_section(cx)
                        .id(("disk", i))
                        .flex_none()
                        .gap_2()
                        .cursor_pointer()
                        .when(self.selected.as_ref() == Some(&path), |v| {
                            v.bg(visual::selected(cx))
                        })
                        .hover(|v| v.bg(visual::hover(cx)))
                        .child(
                            h_flex()
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .child(path.clone()),
                                )
                                .child(div().text_color(rgb(risk(p))).child(format!("{p:.1}%"))),
                        )
                        .child(meter(p, risk(p)))
                        .child(div().text_color(muted).child(format!(
                            "{} {}     {} {}     {} {}",
                            tr("已用及保留", "Used + reserved"),
                            format_bytes(used),
                            tr("可用", "Available"),
                            format_bytes(m.available),
                            tr("总计", "Total"),
                            format_bytes(m.total)
                        )))
                        .on_click(cx.listener(move |d, e: &gpui_kit::ClickEvent, _, cx| {
                            cx.stop_propagation();
                            d.selected = Some(path.clone());
                            if e.click_count() == 2 {
                                d.page = Page::Storage(Some(m.clone()));
                                d.info.clear();
                                d.inode.clear();
                                d.selected = None;
                                d.refresh(cx);
                                d.visit(path.clone(), cx);
                            }
                            cx.notify()
                        })),
                );
            }
            return panel
                .child(
                    tools
                        .child(div().flex_1().text_color(muted).child(tr(
                            "所有磁盘 · 双击分析目录",
                            "All disks · Double-click to explore",
                        )))
                        .child(
                            Button::new("refresh-disks")
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .on_click(cx.listener(|d, _, _, cx| {
                                    let term = d.terminal.clone();
                                    d.owner.update(cx, |o, cx| o.refresh(&term, cx))
                                })),
                        ),
                )
                .child(list);
        };
        let home = mount.path.clone();
        let mut crumbs = h_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .child(
                Button::new("all-disks")
                    .small()
                    .ghost()
                    .label(tr("所有磁盘", "All disks"))
                    .on_click(cx.listener(|d, _, _, cx| d.visit(String::new(), cx))),
            );
        let mut paths = vec![home.clone()];
        if let Some(rest) = self.path.strip_prefix(&home) {
            let mut cur = home.clone();
            for part in rest.split('/').filter(|s| !s.is_empty()) {
                cur = format!("{}/{part}", cur.trim_end_matches('/'));
                paths.push(cur.clone());
            }
        }
        for (i, path) in paths.iter().enumerate() {
            if i != 0 && i + 2 < paths.len() {
                if i == 1 {
                    crumbs = crumbs.child("…");
                }
                continue;
            }
            let target = path.clone();
            let label = if i == 0 {
                path.as_str()
            } else {
                path.rsplit('/').next().unwrap_or(path)
            };
            let short = if label.chars().count() > 16 {
                format!("{}…", label.chars().take(13).collect::<String>())
            } else {
                label.into()
            };
            crumbs = crumbs.child("›").child(
                Button::new(("crumb", i))
                    .small()
                    .ghost()
                    .label(short)
                    .tooltip(path.clone())
                    .on_click(cx.listener(move |d, _, _, cx| d.visit(target.clone(), cx))),
            );
        }
        let up = paths.iter().rev().nth(1).cloned().unwrap_or_default();
        tools = tools
            .child(
                Button::new("disk-up")
                    .small()
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .tooltip(tr("上一级", "Up"))
                    .on_click(cx.listener(move |d, _, _, cx| d.visit(up.clone(), cx))),
            )
            .child(crumbs)
            .child(
                Button::new("disk-open")
                    .small()
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .tooltip(tr("在文件中打开", "Open in Files"))
                    .on_click(cx.listener(|d, _, w, cx| d.disk_action(0, d.path.clone(), w, cx))),
            )
            .child(
                if owner.host.as_ref().is_some_and(|h| h.username == "root") {
                    visual::root_identity(Button::new("disk-root").small().ghost(), cx)
                } else {
                    Button::new("sudo-du")
                        .small()
                        .outline()
                        .disabled(busy)
                        .when(self.sudo, |b| b.primary())
                        .label("sudo")
                        .tooltip(if self.sudo {
                            tr("以登录用户重新扫描", "Rescan as login user")
                        } else {
                            tr("使用 sudo 重新扫描", "Rescan with sudo")
                        })
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.disk.cache.clear();
                            d.start_scan(!d.sudo, None, cx);
                        }))
                },
            )
            .child(
                Button::new("disk-refresh")
                    .small()
                    .ghost()
                    .icon(if busy {
                        IconName::X
                    } else {
                        IconName::RefreshCw
                    })
                    .tooltip(if busy {
                        tr("取消", "Cancel")
                    } else {
                        tr("重新扫描", "Rescan")
                    })
                    .on_click(cx.listener(|d, _, _, cx| {
                        if d.task.take().is_some() {
                            d.status = tr(
                                "已取消 · 结果可能不完整",
                                "Canceled · Results may be incomplete",
                            )
                            .into();
                            let mut data = d.disk.data.borrow_mut();
                            if data.total.is_none() {
                                data.error(&d.path, "");
                                data.finish(false);
                            }
                        } else {
                            d.disk.cache.clear();
                            d.refresh(cx);
                            d.scan(cx);
                        }
                        cx.notify()
                    })),
            );
        let data = self.disk.data.borrow();
        let shares = data.shares(busy);
        let counted = data.counted_bytes();
        let total = counted.unwrap_or_default();
        let used = mount.total.saturating_sub(mount.available);
        let rate = percentage(used, mount.total);
        let mut summary = visual::detail_section(cx).gap_2().child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(self.path.clone()),
                )
                .child(if busy {
                    tr("正在统计…", "Scanning…").to_string()
                } else if data.denied {
                    tr("无权限", "No access").into()
                } else if counted.is_none() {
                    "—".into()
                } else if data.partial {
                    format!("{} {}", tr("已统计", "Counted"), format_bytes(total))
                } else {
                    format_bytes(total)
                })
                .child(
                    Button::new("disk-info")
                        .small()
                        .ghost()
                        .icon(if self.expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .tooltip(tr("挂载详情", "Mount details"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.expanded = !d.expanded;
                            cx.notify()
                        })),
                ),
        );
        if self.expanded {
            summary = summary.child(div().text_color(muted).child(format!(
                "{}   {}   {} / {}   {rate:.1}%   {}",
                home,
                self.info,
                format_bytes(used),
                format_bytes(mount.total),
                self.inode
            )));
        }
        let mut top = Vec::new();
        if shares {
            for (i, r) in data.rows.iter().enumerate() {
                if let Some(n) = r.bytes
                    && n > 0
                {
                    let at = top.partition_point(|&(_, size)| size >= n);
                    if at < 5 {
                        top.insert(at, (i, n));
                        top.truncate(5);
                    }
                }
            }
        }
        if !top.is_empty() {
            let mut segments = h_flex()
                .h(px(13.))
                .w_full()
                .rounded_md()
                .overflow_hidden()
                .bg(rgb(COLORS[5]));
            let mut legend = h_flex().gap_2().items_center().text_xs().text_color(muted);
            let mut rest = total;
            for (rank, &(index, n)) in top.iter().enumerate() {
                let r = data.rows[index].clone();
                let name = r.name().to_owned();
                let tip = format!("{}  {}", name, format_bytes(n));
                let w = n.min(rest);
                rest -= w;
                segments = segments.child(
                    div()
                        .id(("disk-segment", rank))
                        .cursor_pointer()
                        .h_full()
                        .w(relative(w as f32 / total as f32))
                        .bg(rgb(COLORS[rank]))
                        .hover(|v| v.opacity(0.78))
                        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tip.clone())).into())
                        .on_click(cx.listener(move |d, e: &gpui_kit::ClickEvent, w, cx| {
                            d.disk.scroll.scroll_to_item(index, ScrollStrategy::Center);
                            d.pick_disk(&r, e.click_count() == 2, w, cx)
                        })),
                );
                legend = legend
                    .child(div().size(px(7.)).rounded_full().bg(rgb(COLORS[rank])))
                    .child(div().truncate().child(name));
            }
            if rest > 0 {
                legend = legend
                    .child(div().size(px(7.)).rounded_full().bg(rgb(COLORS[5])))
                    .child(tr("其他", "Other"));
            }
            summary = summary.child(segments).child(legend);
        } else if !data.partial && !busy {
            summary = summary.child(meter(rate, risk(rate))).child(
                div().text_xs().text_color(muted).child(format!(
                    "{}   {rate:.1}%   {} {}",
                    home,
                    tr("可用", "Available"),
                    format_bytes(mount.available)
                )),
            );
        }
        let mut header = h_flex().gap_2().px_2().items_center();
        for (i, title) in [
            tr("名称", "Name"),
            tr("占用空间", "On disk"),
            tr("占比", "Share"),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 2 && !shares {
                continue;
            }
            let active = self.by_name == (i == 0);
            let arrow = if !active {
                ""
            } else if self.by_name != self.reverse {
                " ↑"
            } else {
                " ↓"
            };
            header = header.child(
                h_flex()
                    .when(i == 0, |v| v.flex_1())
                    .when(i > 0, |v| {
                        v.w(px(if i == 1 { 110. } else { 160. })).justify_end()
                    })
                    .child(
                        Button::new(("disk-sort", i))
                            .small()
                            .ghost()
                            .label(format!("{title}{arrow}"))
                            .disabled(busy)
                            .on_click(cx.listener(move |d, _, _, cx| {
                                let name = i == 0;
                                d.reverse = d.by_name == name && !d.reverse;
                                d.by_name = name;
                                sort(&mut d.disk.data.borrow_mut(), name, d.reverse);
                                cx.notify();
                            })),
                    ),
            );
        }
        let rows = self.disk.data.clone();
        let view = cx.entity().downgrade();
        let selected = self.selected.clone();
        let list = uniform_list("disk-items", data.rows.len(), move |range, _, cx| {
            let data = rows.borrow();
            range
                .map(|i| {
                    let r = data.rows[i].clone();
                    let color = top
                        .iter()
                        .position(|&(j, _)| i == j)
                        .map_or(COLORS[5], |k| COLORS[k]);
                    let name = r.name().to_owned();
                    let bytes = r.bytes;
                    let label = r.size_label(busy);
                    let tip = if r.coverage == Coverage::Partial {
                        format!(
                            "{} · {}",
                            r.path,
                            tr("仅统计可访问的内容", "Only accessible contents counted")
                        )
                    } else {
                        r.path.clone()
                    };
                    let click = view.clone();
                    let menu_view = view.clone();
                    let menu_row = r.clone();
                    h_flex()
                        .id(("disk-entry", i))
                        .w_full()
                        .h(px(31.))
                        .rounded_md()
                        .gap_2()
                        .px_2()
                        .items_center()
                        .cursor_pointer()
                        .when(selected.as_ref() == Some(&r.path), |v| {
                            v.bg(visual::selected(cx))
                        })
                        .hover(|v| v.bg(visual::hover(cx)))
                        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tip.clone())).into())
                        .child(
                            Icon::new(if r.dir() {
                                IconName::FolderOpen
                            } else {
                                IconName::File
                            })
                            .size(px(15.))
                            .text_color(if r.dir() {
                                Hsla::from(rgb(0xd69226))
                            } else {
                                muted
                            }),
                        )
                        .child(div().flex_1().truncate().child(name))
                        .child(
                            div()
                                .w(px(110.))
                                .text_right()
                                .when(
                                    matches!(
                                        r.coverage,
                                        Coverage::Denied | Coverage::Partial | Coverage::Failed
                                    ),
                                    |v| v.text_color(cx.theme().warning),
                                )
                                .child(label),
                        )
                        .when(shares, |v| {
                            v.child(
                                h_flex()
                                    .gap_2()
                                    .w(px(160.))
                                    .child(div().flex_1().child(meter(
                                        percentage(bytes.unwrap_or_default(), total),
                                        color,
                                    )))
                                    .child(
                                        div().text_right().w(px(62.)).child(
                                            bytes
                                                .map(|n| share(n, total))
                                                .unwrap_or_else(|| "—".into()),
                                        ),
                                    ),
                            )
                        })
                        .on_click(move |e, w, cx| {
                            let _ = click
                                .update(cx, |d, cx| d.pick_disk(&r, e.click_count() == 2, w, cx));
                        })
                        .context_menu(move |mut menu, _, cx| {
                            let _ = menu_view.update(cx, |d, cx| {
                                d.selected = Some(menu_row.path.clone());
                                cx.notify()
                            });
                            for (k, label) in [
                                tr("在文件中定位", "Reveal in Files"),
                                tr("在终端进入此目录", "Open in terminal"),
                                tr("复制路径", "Copy path"),
                                tr("查看文件", "View file"),
                                tr("下载", "Download"),
                                tr("进入目录", "Explore folder"),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                if (k == 1 || k == 5) && !menu_row.dir()
                                    || (k == 3 || k == 4) && menu_row.kind != b'f'
                                {
                                    continue;
                                }
                                let path = menu_row.path.clone();
                                let weak = menu_view.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, w, cx| {
                                        let path = path.clone();
                                        let weak = weak.clone();
                                        w.defer(cx, move |w, cx| {
                                            let _ = weak.update(cx, |d, cx| {
                                                if k == 5 {
                                                    d.visit(path, cx)
                                                } else {
                                                    d.disk_action(k, path, w, cx)
                                                }
                                            });
                                        });
                                    },
                                ));
                            }
                            menu
                        })
                })
                .collect()
        })
        .track_scroll(&self.disk.scroll)
        .size_full();
        let dirs = data.rows.iter().filter(|e| e.dir()).count();
        let footer = format!(
            "{} {} · {} {}    {}",
            dirs,
            tr("个目录", "folders"),
            data.rows.len() - dirs,
            tr("个文件", "files"),
            if self.status.is_empty() {
                tr("扫描完成", "Scan complete")
            } else {
                &self.status
            }
        );
        panel = panel
            .child(tools)
            .child(summary)
            .child(header)
            .child(div().flex_1().min_h_0().overflow_hidden().child(list))
            .child(
                div()
                    .when(data.partial, |v| v.text_color(cx.theme().warning))
                    .when(!data.partial, |v| v.text_color(muted))
                    .text_xs()
                    .truncate()
                    .child(footer),
            );
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::{Listing, risk, sort};
    #[test]
    fn access_denied_is_not_an_empty_directory() {
        let mut list = Listing::default();
        for row in [
            "@d/11\t8\t/home",
            "@!/11\t8\t/home/private",
            "@d/11\t8\t/home/team",
            "@e/11\t8\t/home/empty",
            "@e/12\t8\t/home/other",
            "4096\t/home/private",
            "8192\t/home/team",
            "4096\t/home/empty",
            "20480\t/home",
        ] {
            list.record(row.as_bytes(), "/home", 1);
        }
        list.error("/home","du: cannot read directory '/home/private': Permission denied\ndu: cannot read directory '/home/team/nested': Permission denied");
        list.finish(false);
        assert!(!list.shares(false));
        assert_eq!(list.counted_bytes(), Some(8192));
        assert_eq!(list.rows[0].bytes, None);
        assert_eq!(list.rows[0].coverage, super::Coverage::Denied);
        assert_eq!(list.rows[1].size_label(false), "≥ 8.0 KiB");
        assert_eq!(list.rows[2].size_label(false), "0 B");
        assert_eq!(list.rows[3].coverage, super::Coverage::Mount);
        assert_eq!(list.rows[3].bytes, None);
    }
    #[test]
    fn scan_state_never_suggests_full_coverage_after_errors() {
        let mut l = Listing::default();
        l.record(b"!denied", "/home", 1);
        l.finish(false);
        assert!(l.denied && l.partial);
        assert_eq!(l.counted_bytes(), None);
        let mut empty = Listing::default();
        empty.record(b"4096\t/empty", "/empty", 1);
        empty.finish(false);
        assert_eq!(empty.counted_bytes(), Some(0));
        assert!(!empty.shares(false));
        let mut l = Listing::default();
        for row in ["@d\t8\t/one", "@d\t8\t/two", "8192\t/one", "12288\t/"] {
            l.record(row.as_bytes(), "/", 1);
        }
        assert!(!l.shares(true));
        l.error("/", "Timed out");
        l.finish(false);
        assert_eq!(l.rows[0].coverage, super::Coverage::Partial);
        assert_eq!(l.rows[1].coverage, super::Coverage::Failed);
        assert!(!l.shares(false));
    }

    #[test]
    #[ignore = "uses local Debian and Alpine Docker images"]
    fn multi_user_mounts_in_containers() {
        for image in ["debian:trixie-slim", "alpine:3.22"] {
            for user in ["nobody", "root"] {
                let out = std::process::Command::new("docker")
                    .args([
                        "run",
                        "--rm",
                        "--pull=never",
                        "--tmpfs",
                        "/home/volume",
                        image,
                        "sh",
                        "-ec",
                        r#"
mkdir -p /home/empty /home/me /home/private /home/shared/no
echo hi >/home/private/hidden
echo hi >/home/me/known
echo hi >/home/shared/test
chmod 700 /home/private /home/shared/no
printf '%s' "$1" >/tmp/scan
su -s /bin/sh "$2" -c "sh /tmp/scan"
"#,
                        "sh",
                        &super::command("/home", false),
                        user,
                    ])
                    .output()
                    .unwrap();
                assert_eq!(out.status.success(), user == "root", "{out:?}");
                let mut list = Listing::default();
                let mut unit = 1;
                for row in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
                    if row == b"KiB" {
                        unit = 1024;
                        continue;
                    }
                    if unit == 1 {
                        list.record(row, "/home", unit);
                    } else {
                        for line in row.split(|&b| b == b'\n').filter(|r| !r.is_empty()) {
                            list.record(line, "/home", unit);
                        }
                    }
                }
                if !out.status.success() {
                    list.error("/home", &String::from_utf8_lossy(&out.stderr));
                }
                list.finish(unit == 1024);
                let item = |name: &str| list.rows.iter().find(|r| r.name() == name).unwrap();
                assert_eq!(item("volume").coverage, super::Coverage::Mount);
                assert_eq!(item("empty").size_label(false), "0 B");
                assert!(item("me").bytes.unwrap() > 0);
                assert_eq!(list.shares(false), user == "root");
                if user == "root" {
                    assert!(item("private").bytes.unwrap() > 0);
                } else {
                    assert_eq!(item("private").coverage, super::Coverage::Denied);
                    assert_eq!(item("shared").coverage, super::Coverage::Partial);
                }
            }
        }
    }
    #[test]
    fn scope_and_block_accounting() {
        let mut list = Listing::default();
        for row in [
            "@d\t8\t/a b",
            "@f\t24\t/.x",
            "@f\t24\t/link",
            "@l\t0\t/pointer",
            "4096\t/a b",
            "12288\t/.x",
            "0\t/pointer",
            "20480\t/",
        ] {
            list.record(row.as_bytes(), "/", 1);
        }
        list.finish(false);
        assert!(!list.partial);
        assert_eq!(list.rows[2].bytes, None);
        assert_eq!(list.rows[3].kind, b'l');
        sort(&mut list, false, false);
        assert_eq!(list.rows[0].path, "/.x");
        assert_eq!(list.total, Some(20480));
        for row in [
            "@d\t1\t/var/../tmp",
            "@f\t1\t/var/..",
            "@f\t1\t/var/d/file",
            "@f\t1\t/etc",
            "@f\t1\t/var/b\na",
            "9\t/var/invalid",
        ] {
            assert!(!list.parse(row.as_bytes(), "/var", 1));
        }
        assert_ne!(risk(79.), risk(80.));
        assert_ne!(risk(89.), risk(90.));
    }
    #[test]
    fn incomplete_and_large_directories() {
        let mut list = Listing::default();
        for i in 0..1300 {
            list.record(format!("@f\t2\t/tmp/{i}").as_bytes(), "/tmp", 1);
        }
        list.finish(true);
        assert!(list.partial);
        assert_eq!(list.rows.len(), 1300);
        assert_eq!(list.rows[888].bytes, Some(1024));
    }
    #[cfg(unix)]
    #[test]
    fn shell_scan_handles_quoted_paths_and_hidden_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a ' $(false)");
        std::fs::create_dir_all(path.join("child")).unwrap();
        std::fs::write(path.join(".dot"), [42; 8192]).unwrap();
        std::fs::hard_link(path.join(".dot"), path.join("hard")).unwrap();
        std::os::unix::fs::symlink("/", path.join("outside")).unwrap();
        let path = path.to_str().unwrap();
        let result = std::process::Command::new("sh")
            .arg("-c")
            .arg(super::command(path, false))
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result);
        let mut list = Listing::default();
        let mut unit = 1;
        for row in result.stdout.split(|b| *b == 0) {
            if row == b"KiB" {
                unit = 1024;
                continue;
            }
            if row.is_empty() {
                continue;
            }
            if unit == 1 {
                list.record(row, path, unit)
            } else {
                for line in row.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                    list.record(line, path, unit)
                }
            }
        }
        list.finish(unit == 1024);
        assert!(!list.partial, "{:?}", result);
        assert_eq!(list.rows.len(), 4);
        assert!(list.rows.iter().any(|r| r.dir() && r.name() == "child"));
        assert!(list.rows.iter().any(|r| r.kind == b'l'));
        assert!(list.rows.iter().filter_map(|r| r.bytes).sum::<u64>() <= list.total.unwrap());
    }
}
