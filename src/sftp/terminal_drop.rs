use super::*;

fn verified_path(output: &str) -> Option<&str> {
    output.strip_suffix('\n').filter(|s| {
        s.starts_with('/') && !s.chars().any(char::is_control) && !s.contains('\u{fffd}')
    })
}

impl SftpView {
    pub(super) fn with_terminal_directory(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(query) = self.directory_query.clone() else {
            window.push_notification(t!("Terminal directory unavailable for this session."), cx);
            return;
        };
        let Some(snapshot) = query(cx) else {
            window.push_notification(t!("Terminal directory unavailable for this session."), cx);
            return;
        };
        let request = self.listing_request;
        let identity = self.sftp.clone();
        let reply = snapshot.3.read(cx).exec(snapshot.2.clone());
        cx.spawn_in(window, async move |view, cx| {
            let result = match reply {
                Some(receiver) => receiver.await.ok().and_then(Result::ok),
                None => None,
            };
            let _ = view.update_in(cx, |this, window, cx| {
                if this.closed
                    || this.switching_identity
                    || !Arc::ptr_eq(&identity, &this.sftp)
                    || request != this.listing_request
                    || query(cx).as_ref() != Some(&snapshot)
                {
                    window.push_notification(
                        t!("Terminal directory unavailable for this session."),
                        cx,
                    );
                    return;
                }
                if let Some(path) = result.as_deref().and_then(verified_path) {
                    done(this, path.to_owned(), window, cx);
                } else {
                    window.push_notification(
                        t!("Cannot verify the current directory on this SSH host."),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(crate) fn terminal_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = paths.paths().to_vec();
        if paths.is_empty() {
            return;
        }
        if !self.can_drop_upload(cx) || self.switching_identity {
            window.push_notification(t!("Please wait for the current operation to finish."), cx);
            return;
        }
        self.with_terminal_directory(window, cx, move |this, directory, window, cx| {
            let identity = this.sftp.clone();
            let user = if identity.is_elevated() {
                "root"
            } else {
                &this.host.username
            };
            let target = format!("{} · {}@{}", this.host.name, user, this.host.address);
            let Ok(name) = dropped_upload_name(&paths) else {
                window.push_notification(t!("Invalid file name."), cx);
                return;
            };
            let view = cx.entity().downgrade();
            let plan = DroppedUpload {
                mode: this.transfer_mode,
                paths,
                directory,
                name,
            };
            window.open_dialog(cx, move |dialog, _, _| {
                let dialog = crate::overlay::panel(dialog);
                let target = target.clone();
                let name = plan.name.clone();
                let path = plan.directory.clone();
                let plan = plan.clone();
                let view = view.clone();
                let identity = identity.clone();
                dialog
                    .title(t!("Upload to terminal directory"))
                    .width(px(500.))
                    .content(move |body, _, _| {
                        body.child(div().text_sm().child(target.clone()))
                            .child(div().text_sm().child(name.clone()))
                            .child(
                                div()
                                    .text_sm()
                                    .whitespace_normal()
                                    .child(t!("Upload to {path}", path = path.as_str())),
                            )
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
                                    .child(Button::new("ok").primary().label(t!("Upload"))),
                            ),
                    )
                    .button_props(DialogButtonProps::default().ok_text(t!("Upload")).on_ok(
                        move |_, window, cx| {
                            let started = view
                                .update(cx, |this, cx| {
                                    if this.closed
                                        || this.switching_identity
                                        || !Arc::ptr_eq(&identity, &this.sftp)
                                        || !this.can_drop_upload(cx)
                                    {
                                        return false;
                                    }
                                    this.check_dropped_upload(
                                        plan.clone(),
                                        window.window_handle(),
                                        cx,
                                    );
                                    true
                                })
                                .unwrap_or(false);
                            if !started {
                                window.push_notification(
                                    t!("Upload session changed or busy. Drop the files again."),
                                    cx,
                                );
                            }
                            true
                        },
                    ))
            });
        });
    }
}
#[cfg(test)]
mod tests {
    use super::verified_path;
    #[test]
    fn reject_ambiguous_upload_paths() {
        assert_eq!(verified_path("/srv/中文 files\n"), Some("/srv/中文 files"));
        for s in [
            "",
            "../tmp\n",
            "/a\n/b\n",
            "/tmp\r\n",
            "/tmp\0\n",
            "/tmp",
            "/bad�\n",
        ] {
            assert!(verified_path(s).is_none())
        }
    }
}
