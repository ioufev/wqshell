use super::*;
use gpui_kit::{
    AppContext as _,
    component::{
        dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
        input::{Textarea, TextareaState},
    },
};

fn prepare(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim_end_matches('\n');
    if let Some((first, body)) = trimmed.split_once('\n')
        && let Some(lang) = first.strip_prefix("```")
        && lang
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && let Some(code) = body.strip_suffix("\n```")
        && !code.lines().any(|s| s.starts_with("```"))
    {
        return code.to_owned();
    }
    normalized
}

impl TerminalView {
    pub(super) fn preview_multiline(
        &self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prepared = prepare(&text);
        let original = text.replace("\r\n", "\n").replace('\r', "\n");
        let restore = (prepared != original).then(|| Rc::new(original));
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(9)
                .default_value(prepared)
        });
        let generation = self.terminal.read(cx).session_generation();
        let view = cx.entity().downgrade();
        let target = format!(
            "{} · {}@{}",
            self.host.name, self.host.username, self.host.address
        );
        let bracketed = self.mode(cx).contains(TermMode::BRACKETED_PASTE);
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::form(dialog);
            let edit = input.clone();
            let restore = restore.clone();
            let input = input.clone();
            let view = view.clone();
            let target = target.clone();
            dialog
                .title(t!("Preview multiline paste"))
                .width(px(580.))
                .content(move |body, _, cx| {
                    let value = edit.read(cx).value().to_string();
                    body.child(
                        h_flex()
                            .justify_between()
                            .child(div().text_sm().child(target.clone()))
                            .when_some(restore.clone(), |row, original| {
                                let editor = edit.clone();
                                row.child(
                                    Button::new("restore-original")
                                        .small()
                                        .ghost()
                                        .label(t!("Restore original text"))
                                        .on_click(move |_, window, cx| {
                                            editor.update(cx, |editor, cx| {
                                                editor.set_value((*original).clone(), window, cx)
                                            });
                                        }),
                                )
                            }),
                    )
                    .child(
                        div().id("paste-preview-editor").test_support().child(
                            Textarea::new(&edit)
                                .w_full()
                                .h(px(208.))
                                .font(font(cx.theme().mono_font_family.clone())),
                        ),
                    )
                    .child(div().text_xs().child(if value.ends_with('\n') {
                        t!("Ends with a newline")
                    } else {
                        t!("No trailing newline")
                    }))
                    .when(!bracketed, |b| {
                        b.child(
                            div()
                                .text_sm()
                                .child(t!("Newlines may execute commands immediately.")),
                        )
                    })
                })
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("ok").primary().label(t!("Paste"))),
                        ),
                )
                .button_props(DialogButtonProps::default().ok_text(t!("Paste")).on_ok(
                    move |_, window, cx| {
                        let value = input.read(cx).value().to_string();
                        if value.is_empty()
                            || value
                                .chars()
                                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
                        {
                            window.push_notification(
                                t!("Check the pasted text for empty input or control characters."),
                                cx,
                            );
                            return false;
                        }
                        let sent = view
                            .update(cx, |this, cx| {
                                let term = this.terminal.read(cx);
                                let mode = this.mode(cx);
                                if !term.is_connected()
                                    || term.session_generation() != generation
                                    || mode.contains(TermMode::ALT_SCREEN)
                                    || mode.contains(TermMode::BRACKETED_PASTE) != bracketed
                                {
                                    return false;
                                }
                                this.send_paste(value, cx);
                                true
                            })
                            .unwrap_or(false);
                        if !sent {
                            window.push_notification(t!("Session changed. Paste again."), cx);
                        }
                        true
                    },
                ))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::prepare;
    #[test]
    fn only_remove_a_single_complete_fence() {
        assert_eq!(prepare("```bash\r\n  echo hi\r\n```\r\n"), "  echo hi");
        assert_eq!(prepare("one\r\ntwo\r"), "one\ntwo\n");
        assert_eq!(prepare("```sh\nls"), "```sh\nls");
        let several = "```\none\n```\n```\ntwo\n```";
        assert_eq!(prepare(several), several);
    }
}
