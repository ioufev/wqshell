use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::component::{
    ActiveTheme, Disableable, Root, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::Host;
use rssh_ssh::batch::{BatchCommands, BatchOutcome, BatchStep, BatchTarget, run_batch_host};

use crate::i18n::t;

type PrepareTarget = Rc<dyn Fn(&Host) -> anyhow::Result<BatchTarget>>;

pub(crate) fn open(
    hosts: Vec<Host>,
    preselected: &[Host],
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: PrepareTarget,
    cx: &mut App,
) -> anyhow::Result<()> {
    let logs = tempfile::Builder::new().prefix("rssh-batch-").tempdir()?;
    let targets = hosts
        .into_iter()
        .map(|host| {
            let selected = preselected.iter().any(|item| item.id == host.id);
            Target {
                host,
                selected,
                running: false,
                attempts: Vec::new(),
            }
        })
        .collect();
    cx.open_window(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(t!("Batch commands").into_owned().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(920.), px(720.)),
                cx,
            ))),
            window_min_size: Some(size(px(680.), px(520.))),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| BatchView {
                targets,
                preferred_trial: None,
                queue: VecDeque::new(),
                phase: Phase::Setup,
                run: None,
                pause_requested: false,
                logs: Arc::new(logs),
                next_attempt: 0,
                runtime,
                prepare,
                selected_log: None,
                command: cx.new(|cx| {
                    TextareaState::new(window, cx).placeholder(t!("Command to run on each host"))
                }),
                before: cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("Optional pre-check command"))
                }),
                after: cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("Optional post-check command"))
                }),
                batch_size: cx.new(|cx| InputState::new(window, cx).default_value("3")),
                parallel: cx.new(|cx| InputState::new(window, cx).default_value("3")),
                minutes: cx.new(|cx| InputState::new(window, cx).default_value("15")),
            });
            let running = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if running
                    .upgrade()
                    .is_some_and(|view| view.read(cx).phase == Phase::Running)
                {
                    window.push_notification(
                        t!("Wait for the active batch to finish before closing."),
                        cx,
                    );
                    false
                } else {
                    true
                }
            });
            cx.new(|cx| Root::new(view, window, cx))
        },
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Setup,
    Running,
    AwaitTrial,
    TrialFailed,
    Paused,
    Done,
}

#[derive(Clone, Copy)]
enum Dispatch {
    Trial,
    Batch,
    Retry(Phase),
}

// None means the next batch may be dispatched now.
fn followup(dispatch: Dispatch, succeeded: bool, empty: bool, paused: bool) -> Option<Phase> {
    match dispatch {
        Dispatch::Trial if !succeeded => Some(Phase::TrialFailed),
        Dispatch::Trial | Dispatch::Retry(Phase::TrialFailed) if succeeded => Some(if empty {
            Phase::Done
        } else {
            Phase::AwaitTrial
        }),
        Dispatch::Retry(previous) => Some(previous),
        Dispatch::Batch if empty => Some(Phase::Done),
        Dispatch::Batch if !succeeded || paused => Some(Phase::Paused),
        Dispatch::Batch => None,
        Dispatch::Trial => Some(Phase::TrialFailed),
    }
}

struct Target {
    host: Host,
    selected: bool,
    running: bool,
    attempts: Vec<Attempt>,
}

struct Attempt {
    stdout: PathBuf,
    stderr: PathBuf,
    outcome: BatchOutcome,
    elapsed: Duration,
}

#[derive(Clone)]
struct Run {
    commands: BatchCommands,
    batch_size: usize,
    parallel: usize,
}

struct BatchView {
    targets: Vec<Target>,
    preferred_trial: Option<usize>,
    queue: VecDeque<usize>,
    phase: Phase,
    run: Option<Run>,
    pause_requested: bool,
    logs: Arc<tempfile::TempDir>,
    next_attempt: u64,
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: PrepareTarget,
    selected_log: Option<(usize, usize, bool, String)>,
    command: Entity<TextareaState>,
    before: Entity<InputState>,
    after: Entity<InputState>,
    batch_size: Entity<InputState>,
    parallel: Entity<InputState>,
    minutes: Entity<InputState>,
}

impl BatchView {
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected: Vec<_> = self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(index, target)| target.selected.then_some(index))
            .collect();
        let Some(&first) = selected.first() else {
            window.push_notification(t!("Select at least one host."), cx);
            return;
        };
        let trial = self
            .preferred_trial
            .filter(|index| selected.contains(index))
            .unwrap_or(first);
        let command = self.command.read(cx).value().to_string();
        if command.trim().is_empty() {
            window.push_notification(t!("Enter a command to execute."), cx);
            return;
        }
        let parse = |state: &Entity<InputState>, max: usize| {
            state
                .read(cx)
                .value()
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=max).contains(n))
        };
        let (Some(batch_size), Some(parallel), Some(minutes)) = (
            parse(&self.batch_size, 100),
            parse(&self.parallel, 32),
            parse(&self.minutes, 1440),
        ) else {
            window.push_notification(
                t!("Use 1–100 hosts per batch, 1–32 concurrent hosts, and 1–1440 minutes."),
                cx,
            );
            return;
        };
        self.queue = selected
            .into_iter()
            .filter(|index| *index != trial)
            .collect();
        self.preferred_trial = Some(trial);
        self.run = Some(Run {
            commands: BatchCommands {
                before: self.before.read(cx).value().to_string(),
                command,
                after: self.after.read(cx).value().to_string(),
                timeout: Duration::from_secs(minutes as u64 * 60),
            },
            batch_size,
            parallel,
        });
        self.dispatch(vec![trial], Dispatch::Trial, window, cx);
    }

    fn next_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self
            .run
            .as_ref()
            .map_or(0, |run| run.batch_size)
            .min(self.queue.len());
        if count == 0 {
            self.phase = Phase::Done;
            cx.notify();
            return;
        }
        let batch = self.queue.drain(..count).collect();
        self.dispatch(batch, Dispatch::Batch, window, cx);
    }

    fn dispatch(
        &mut self,
        indexes: Vec<usize>,
        dispatch: Dispatch,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run.clone() else {
            return;
        };
        self.phase = Phase::Running;
        self.pause_requested = false;
        let mut jobs = VecDeque::new();
        for index in indexes {
            let target = &mut self.targets[index];
            self.next_attempt += 1;
            let stdout = self
                .logs
                .path()
                .join(format!("{}-stdout.log", self.next_attempt));
            let stderr = self
                .logs
                .path()
                .join(format!("{}-stderr.log", self.next_attempt));
            let prepared = (self.prepare)(&target.host).map_err(|error| format!("{error:#}"));
            jobs.push_back((index, prepared, stdout, stderr));
            target.running = true;
        }
        let logs = self.logs.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(run.parallel);
        self.runtime.spawn(async move {
            let _logs = logs;
            let mut tasks = tokio::task::JoinSet::new();
            let mut running = std::collections::HashMap::new();
            loop {
                while tasks.len() < run.parallel {
                    let Some((index, prepared, stdout, stderr)) = jobs.pop_front() else {
                        break;
                    };
                    let commands = run.commands.clone();
                    let (out, err) = (stdout.clone(), stderr.clone());
                    let task = tasks.spawn(async move {
                        let started = std::time::Instant::now();
                        let result = match prepared {
                            Ok(target) => run_batch_host(target, commands, out, err).await,
                            Err(error) => BatchOutcome::NotStarted(error),
                        };
                        (result, started.elapsed())
                    });
                    running.insert(task.id(), (index, stdout, stderr));
                }
                let Some(result) = tasks.join_next_with_id().await else {
                    break;
                };
                let (id, outcome, elapsed) = match result {
                    Ok((id, (outcome, elapsed))) => (id, outcome, elapsed),
                    Err(error) => (
                        error.id(),
                        BatchOutcome::Unknown {
                            step: BatchStep::Command,
                            reason: error.to_string(),
                        },
                        Duration::ZERO,
                    ),
                };
                let (index, stdout, stderr) = running.remove(&id).expect("tracked batch worker");
                if tx
                    .send((
                        index,
                        Attempt {
                            stdout,
                            stderr,
                            outcome,
                            elapsed,
                        },
                    ))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let mut success = true;
            while let Some((index, attempt)) = rx.recv().await {
                success &= matches!(attempt.outcome, BatchOutcome::Success);
                if view
                    .update_in(cx, |this, _, cx| {
                        this.targets[index].running = false;
                        this.targets[index].attempts.push(attempt);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update_in(cx, |this, window, cx| {
                if this.targets.iter().any(|target| target.running) {
                    this.targets
                        .iter_mut()
                        .for_each(|target| target.running = false);
                    success = false;
                }
                if let Some(phase) = followup(
                    dispatch,
                    success,
                    this.queue.is_empty(),
                    this.pause_requested,
                ) {
                    this.phase = phase;
                } else {
                    this.next_batch(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn retry(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(attempt) = self.targets[index].attempts.last() else {
            return;
        };
        let previous = self.phase;
        if previous == Phase::Running || matches!(attempt.outcome, BatchOutcome::Success) {
            return;
        }
        let entity = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            alert.title(t!("Retry this host?"))
                .description(t!("Retry runs the pre-check, command and post-check again. The previous attempt may have changed the server."))
                .button_props(gpui_kit::component::dialog::DialogButtonProps::default().show_cancel(true)
                    .cancel_text(t!("Cancel")).ok_text(t!("Retry"))
                    .on_ok(move |_, window, cx| {
                        let _ = entity.update(cx, |this, cx| {
                            if this.phase == previous { this.dispatch(vec![index], Dispatch::Retry(previous), window, cx); }
                        });
                        true
                    }))
        });
    }

    fn read_log(&mut self, index: usize, attempt: usize, stderr: bool, cx: &mut Context<Self>) {
        let item = &self.targets[index].attempts[attempt];
        let path = if stderr { &item.stderr } else { &item.stdout };
        let text = read_tail(path).unwrap_or_else(|_| t!("No output is available.").into_owned());
        self.selected_log = Some((index, attempt, stderr, text));
        cx.notify();
    }
}

fn read_tail(path: &PathBuf) -> std::io::Result<String> {
    const LIMIT: u64 = 32 * 1024;
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    if start != 0 {
        Ok(format!("{}\n{text}", t!("Showing the end of the log.")))
    } else {
        Ok(text.into_owned())
    }
}

fn stage_label(step: BatchStep) -> std::borrow::Cow<'static, str> {
    match step {
        BatchStep::Before => t!("Pre-check"),
        BatchStep::Command => t!("Command"),
        BatchStep::After => t!("Post-check"),
    }
}

fn outcome_label(outcome: &BatchOutcome) -> String {
    match outcome {
        BatchOutcome::Success => t!("Succeeded").into_owned(),
        BatchOutcome::NotStarted(error) => t!("Not started: {error}", error = error).into_owned(),
        BatchOutcome::Failed { step, exit } => t!(
            "{step} failed (exit {exit})",
            step = stage_label(*step),
            exit = exit
        )
        .into_owned(),
        BatchOutcome::Unknown { step, reason } => t!(
            "{step} result unknown: {reason}",
            step = stage_label(*step),
            reason = reason
        )
        .into_owned(),
    }
}

impl Render for BatchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let setup = self.phase == Phase::Setup;
        let running = self.phase == Phase::Running;
        let selected = self.targets.iter().filter(|target| target.selected).count();
        let done = self
            .targets
            .iter()
            .filter(|target| !target.attempts.is_empty())
            .count();
        let succeeded = self
            .targets
            .iter()
            .filter(|target| {
                target
                    .attempts
                    .last()
                    .is_some_and(|attempt| matches!(attempt.outcome, BatchOutcome::Success))
            })
            .count();
        let unknown =
            self.targets
                .iter()
                .filter(|target| {
                    target.attempts.last().is_some_and(|attempt| {
                        matches!(attempt.outcome, BatchOutcome::Unknown { .. })
                    })
                })
                .count();
        let failed = done - succeeded - unknown;
        let trial = self
            .preferred_trial
            .filter(|&index| self.targets[index].selected)
            .or_else(|| self.targets.iter().position(|target| target.selected));
        let mut rows = v_flex()
            .id("batch-hosts")
            .gap_1()
            .max_h(px(190.))
            .overflow_y_scroll();
        for (index, target) in self.targets.iter().enumerate() {
            if !setup && !target.selected {
                continue;
            }
            let status = if target.running {
                t!("In current batch").into_owned()
            } else if let Some(attempt) = target.attempts.last() {
                format!(
                    "{} · {:.1} s",
                    outcome_label(&attempt.outcome),
                    attempt.elapsed.as_secs_f64()
                )
            } else if setup {
                String::new()
            } else {
                t!("Waiting").into_owned()
            };
            let mut row = h_flex()
                .gap_2()
                .items_center()
                .min_h(px(30.))
                .when(setup, |row| {
                    row.child(
                        Checkbox::new(("batch-host", index))
                            .checked(target.selected)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.targets[index].selected = *checked;
                                cx.notify();
                            })),
                    )
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(format!(
                                    "{} · {}@{}:{}",
                                    target.host.name,
                                    target.host.username,
                                    target.host.address,
                                    target.host.port
                                )),
                        )
                        .when(!status.is_empty(), |cell| {
                            cell.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(status),
                            )
                        }),
                );
            if setup {
                row = row.child(
                    Button::new(("batch-trial-host", index))
                        .small()
                        .ghost()
                        .disabled(!target.selected || trial == Some(index))
                        .label(if trial == Some(index) {
                            t!("Trial host")
                        } else {
                            t!("Try first")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.preferred_trial = Some(index);
                            cx.notify();
                        })),
                );
            } else if let Some(attempt) = target.attempts.last() {
                let latest = target.attempts.len() - 1;
                row = row
                    .child(
                        Button::new(("batch-read-log", index))
                            .small()
                            .outline()
                            .label(t!("Logs"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.read_log(index, latest, false, cx)
                            })),
                    )
                    .when(
                        !running && !matches!(attempt.outcome, BatchOutcome::Success),
                        |row| {
                            row.child(
                                Button::new(("batch-retry", index))
                                    .small()
                                    .ghost()
                                    .label(t!("Retry"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.retry(index, window, cx)
                                    })),
                            )
                        },
                    );
            }
            rows = rows.child(row);
        }

        let mut body = v_flex()
            .id("batch-content")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(t!("{count} selected", count = selected)),
                    )
                    .when(setup, |bar| {
                        bar.child(
                            Button::new("batch-select-all")
                                .small()
                                .ghost()
                                .label(t!("Select all"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.targets
                                        .iter_mut()
                                        .for_each(|target| target.selected = true);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(rows);

        if setup {
            body = body
                .child(div().id("batch-command").child(Textarea::new(&self.command).h(px(120.))))
                .child(Input::new(&self.before).id("batch-precheck"))
                .child(Input::new(&self.after).id("batch-postcheck"))
                .child(h_flex().gap_3()
                    .child(v_flex().flex_1().child(t!("Hosts per batch")).child(Input::new(&self.batch_size).id("batch-size")))
                    .child(v_flex().flex_1().child(t!("Concurrent hosts")).child(Input::new(&self.parallel).id("batch-parallel")))
                    .child(v_flex().flex_1().child(t!("Minutes per step")).child(Input::new(&self.minutes).id("batch-timeout"))))
                .child(div().text_xs().text_color(cx.theme().muted_foreground)
                    .child(t!("Commands run in separate SSH channels without interactive input. The trial runs on one host.")))
                .child(h_flex().justify_end().child(Button::new("batch-start-trial").primary().label(t!("Run trial"))
                    .disabled(selected == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.begin(window, cx)))));
        } else {
            let status = match self.phase {
                Phase::Running => t!("Running current batch"),
                Phase::AwaitTrial => t!("Trial succeeded. Review its log before continuing."),
                Phase::TrialFailed => t!("Trial failed. Review the log and retry the trial host."),
                Phase::Paused => t!("Paused. Review results before continuing."),
                Phase::Done => t!("Batch task complete"),
                Phase::Setup => unreachable!(),
            };
            body = body
                .child(div().text_sm().child(status))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!(
                            "{success} succeeded · {failed} failed · {unknown} unknown · {remaining} waiting",
                            success = succeeded,
                            failed = failed,
                            unknown = unknown,
                            remaining = self.queue.len()
                        )),
                )
                .when(running && !self.queue.is_empty(), |body| {
                    body.child(
                        Button::new("batch-pause")
                            .small()
                            .outline()
                            .label(t!("Pause after this batch"))
                            .disabled(self.pause_requested)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pause_requested = true;
                                cx.notify();
                            })),
                    )
                })
                .when(
                    matches!(self.phase, Phase::AwaitTrial | Phase::Paused)
                        && !self.queue.is_empty(),
                    |body| {
                        body.child(
                            Button::new("batch-continue")
                                .small()
                                .primary()
                                .label(t!(
                                    "Continue with {count} remaining",
                                    count = self.queue.len()
                                ))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.next_batch(window, cx)),
                                ),
                        )
                    },
                );
        }

        if let Some((index, attempt, stderr, text)) = &self.selected_log {
            let (index, attempt, stderr) = (*index, *attempt, *stderr);
            let target = &self.targets[index];
            let item = &target.attempts[attempt];
            let path = if stderr {
                item.stderr.clone()
            } else {
                item.stdout.clone()
            };
            body = body.child(
                v_flex()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_2()
                    .child(div().text_sm().child(format!(
                        "{} · {}",
                        target.host.name,
                        outcome_label(&item.outcome)
                    )))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("batch-previous-log")
                                    .small()
                                    .ghost()
                                    .label(t!("Previous attempt"))
                                    .disabled(attempt == 0)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.read_log(index, attempt.saturating_sub(1), stderr, cx)
                                    })),
                            )
                            .child(
                                Button::new("batch-next-log")
                                    .small()
                                    .ghost()
                                    .label(t!("Next attempt"))
                                    .disabled(attempt + 1 >= target.attempts.len())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if attempt + 1 < this.targets[index].attempts.len() {
                                            this.read_log(index, attempt + 1, stderr, cx);
                                        }
                                    })),
                            )
                            .child(div().text_xs().child(format!(
                                "{}/{}",
                                attempt + 1,
                                target.attempts.len()
                            )))
                            .child(
                                Button::new("batch-stdout")
                                    .small()
                                    .ghost()
                                    .label(t!("Standard output"))
                                    .disabled(!stderr)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.read_log(index, attempt, false, cx)
                                    })),
                            )
                            .child(
                                Button::new("batch-stderr")
                                    .small()
                                    .ghost()
                                    .label(t!("Standard error"))
                                    .disabled(stderr)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.read_log(index, attempt, true, cx)
                                    })),
                            )
                            .child(
                                Button::new("batch-open-log")
                                    .small()
                                    .outline()
                                    .label(t!("Open full log"))
                                    .disabled(!path.is_file())
                                    .on_click(move |_, _, cx| cx.open_with_system(&path)),
                            ),
                    )
                    .child(
                        div()
                            .id("batch-log")
                            .max_h(px(240.))
                            .overflow_y_scroll()
                            .text_xs()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .children(text.lines().map(|line| div().child(line.to_owned()))),
                    ),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::{Dispatch, Phase, followup};

    #[test]
    fn trial_waits_for_confirmation_and_failed_batches_stop_dispatch() {
        assert_eq!(
            followup(Dispatch::Trial, true, false, false),
            Some(Phase::AwaitTrial)
        );
        assert_eq!(
            followup(Dispatch::Trial, false, false, false),
            Some(Phase::TrialFailed)
        );
        assert_eq!(
            followup(Dispatch::Retry(Phase::TrialFailed), true, false, false),
            Some(Phase::AwaitTrial)
        );
        assert_eq!(
            followup(Dispatch::Batch, false, false, false),
            Some(Phase::Paused)
        );
        assert_eq!(
            followup(Dispatch::Batch, true, false, true),
            Some(Phase::Paused)
        );
        assert_eq!(followup(Dispatch::Batch, true, false, false), None);
        assert_eq!(
            followup(Dispatch::Batch, false, true, false),
            Some(Phase::Done)
        );
    }
}
