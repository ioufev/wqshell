//! Passive, untrusted shell metadata. Never use a report as a local path.
use crate::i18n::t;
use percent_encoding::percent_decode_str;
use std::time::{Duration, Instant};

const NOTIFY_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandStatus {
    Running,
    Finished {
        code: Option<i32>,
        elapsed: Duration,
    },
}

impl CommandStatus {
    pub fn label(self) -> String {
        let Self::Finished { code, elapsed } = self else {
            return t!("Command running").into_owned();
        };
        let duration = if elapsed.as_secs() == 0 {
            format!("{} ms", elapsed.as_millis())
        } else if elapsed.as_secs() < 60 {
            format!("{:.1} s", elapsed.as_secs_f64())
        } else {
            format!(
                "{} min {:02} s",
                elapsed.as_secs() / 60,
                elapsed.as_secs() % 60
            )
        };
        let result = match code {
            Some(0) => t!("Command succeeded").into_owned(),
            Some(code) => t!("Command failed (exit {code})", code = code).into_owned(),
            None => t!("Command ended without an exit code").into_owned(),
        };
        format!("{result} · {duration}")
    }
}

// A single update may contain both the end marker and the next prompt.
// Keep only the last long completion, without retaining any command text.
#[derive(Default)]
pub(super) struct Commands {
    started: Option<Instant>,
    pub status: Option<CommandStatus>,
    dirty: bool,
    notify: Option<CommandStatus>,
}

impl Commands {
    fn start(&mut self, now: Instant) {
        if self.started.is_none() {
            self.started = Some(now);
            self.status = Some(CommandStatus::Running);
            self.dirty = true;
        }
    }

    fn prompt(&mut self) {
        if self.started.take().is_some() {
            self.status = None;
            self.dirty = true;
        }
    }

    fn end(&mut self, code: Option<i32>, now: Instant) {
        let Some(start) = self.started.take() else {
            return;
        };
        let elapsed = now.saturating_duration_since(start);
        self.status = Some(CommandStatus::Finished { code, elapsed });
        self.dirty = true;
        if elapsed >= NOTIFY_AFTER {
            self.notify = self.status;
        }
    }

    pub(super) fn has_update(&self) -> bool {
        self.dirty
    }

    pub fn take_update(&mut self) -> Option<Option<CommandStatus>> {
        std::mem::take(&mut self.dirty).then(|| self.notify.take())
    }
}

/// Remote markers are advisory, never permission to send input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellPhase {
    #[default]
    Unknown,
    Prompt,
    Input,
    Running,
    Finished,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellState {
    pub phase: ShellPhase,
    /// Retained across the next prompt, cleared on a new execution or an
    /// end marker without a valid status. None must not imply success.
    pub last_exit_code: Option<i32>,
}

#[derive(Default)]
pub(super) struct Reports {
    pub recent: Vec<String>,
    pub state: ShellState,
    pub commands: Commands,
    pub markers: Vec<(usize, u8)>,
    escape: bool,
    collecting: bool,
    payload: Vec<u8>,
    pub directory: Option<(String, String)>,
}

impl Reports {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.markers.clear();
        let mut remaining = bytes;
        while !remaining.is_empty() {
            if !self.collecting && !self.escape {
                let Some(i) = memchr::memchr(27, remaining) else {
                    return;
                };
                remaining = &remaining[i..];
            }
            let b = remaining[0];
            remaining = &remaining[1..];
            if self.escape {
                self.escape = false;
                if self.collecting && b == b'\\' {
                    self.finish(bytes.len() - remaining.len());
                    continue;
                }
                self.collecting = b == b']';
                self.payload.clear();
                self.escape = b == 27;
            } else if b == 27 {
                self.escape = true;
            } else if self.collecting {
                match b {
                    7 => self.finish(bytes.len() - remaining.len()),
                    0..=31 | 127 => self.collecting = false,
                    _ if self.payload.len() < 8192 => self.payload.push(b),
                    _ => self.collecting = false,
                }
            }
        }
    }

    fn finish(&mut self, offset: usize) {
        self.collecting = false;
        let data = &self.payload[..];
        if let Some(raw) = data.strip_prefix(b"633;WqHistory;") {
            // Untrusted terminal messages stay in this session only.
            if self.state.phase == ShellPhase::Running
                && let Some(line) = decode_property(raw).and_then(|v| String::from_utf8(v).ok())
                && let Some((number, command)) = line.trim_start().split_once(char::is_whitespace)
                && number.trim_end_matches('*').parse::<u64>().is_ok()
            {
                let command = command.trim();
                if !command.is_empty()
                    && !crate::command_store::sensitive(command)
                    && !command
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
                {
                    self.recent.retain(|c| c != command);
                    self.recent.insert(0, command.to_owned());
                    self.recent.truncate(100);
                }
            }
        } else if let Some(raw) = data.strip_prefix(b"7;") {
            self.directory = parse_directory(raw);
        } else if let Some(raw) = data.strip_prefix(b"1337;CurrentDir=") {
            self.directory = property_directory(raw);
        } else if let Some(raw) = data.strip_prefix(b"633;P;") {
            if let Some(path) = raw
                .split(|b| *b == b';')
                .find_map(|p| p.strip_prefix(b"Cwd="))
            {
                self.directory = decode_property(path).and_then(|p| property_directory(&p));
            }
        } else if let Some(marker) = data
            .strip_prefix(b"133;")
            .or_else(|| data.strip_prefix(b"633;"))
        {
            let mut parts = marker.split(|b| *b == b';');
            let kind = parts.next();
            if let Some(k @ (b"A" | b"B" | b"C" | b"D")) = kind {
                if self.markers.len() <= 512 {
                    self.markers.push((offset, k[0]));
                }
            }
            match kind {
                Some(b"A") => {
                    self.commands.prompt();
                    self.state.phase = ShellPhase::Prompt;
                }
                Some(b"B") => self.state.phase = ShellPhase::Input,
                Some(b"C") => {
                    self.commands.start(Instant::now());
                    self.state.phase = ShellPhase::Running;
                    self.state.last_exit_code = None;
                }
                Some(b"D") => {
                    self.state.phase = ShellPhase::Finished;
                    self.state.last_exit_code = parts
                        .next()
                        .and_then(|p| std::str::from_utf8(p).ok())
                        .and_then(|code| code.parse().ok());
                    self.commands.end(self.state.last_exit_code, Instant::now());
                }
                _ => {}
            }
        }
        self.payload.clear();
    }
}

// VS Code shell integration escapes backslashes and individual bytes.
fn decode_property(raw: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.iter().copied();
    while let Some(b) = bytes.next() {
        decoded.push(if b != b'\\' {
            b
        } else {
            match bytes.next()? {
                b'\\' => b'\\',
                b'x' => {
                    let mut digit = || char::from(bytes.next()?).to_digit(16);
                    (digit()? * 16 + digit()?) as u8
                }
                _ => return None,
            }
        });
    }
    Some(decoded)
}

fn property_directory(raw: &[u8]) -> Option<(String, String)> {
    if raw.starts_with(b"file://") {
        return parse_directory(raw);
    }
    let path = std::str::from_utf8(raw).ok()?;
    (path.starts_with('/') && !path.chars().any(char::is_control))
        .then(|| (String::new(), path.to_owned()))
}

fn parse_directory(raw: &[u8]) -> Option<(String, String)> {
    let uri = std::str::from_utf8(raw).ok()?.strip_prefix("file://")?;
    let (host, path) = uri.split_at(uri.find('/')?);
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        || path.contains(['?', '#'])
    {
        return None;
    }
    for (i, _) in path.match_indices('%') {
        if !path
            .as_bytes()
            .get(i + 1..i + 3)?
            .iter()
            .all(u8::is_ascii_hexdigit)
        {
            return None;
        }
    }
    let path = percent_decode_str(path).decode_utf8().ok()?;
    if path.chars().any(char::is_control) {
        return None;
    }
    Some((host.to_owned(), path.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_completion_is_reported_once_at_threshold() {
        let mut commands = Commands::default();
        let now = Instant::now();
        commands.start(now);
        commands.start(now + Duration::from_secs(1));
        commands.end(Some(42), now + NOTIFY_AFTER);
        commands.end(Some(0), now + NOTIFY_AFTER);
        commands.prompt();
        commands.start(now + NOTIFY_AFTER);
        assert_eq!(
            commands.take_update(),
            Some(Some(CommandStatus::Finished {
                code: Some(42),
                elapsed: NOTIFY_AFTER,
            }))
        );
        assert_eq!(commands.take_update(), None);
        assert_eq!(commands.status, Some(CommandStatus::Running));
        commands.prompt();
        commands.end(Some(0), now + NOTIFY_AFTER * 3);
        assert_eq!(commands.status, None);
        assert_eq!(commands.take_update(), Some(None));
    }

    #[test]
    fn fragmented_results_survive_prompt_without_short_notifications() {
        let mut reports = Reports::default();
        for code in [Some(0), Some(17), None] {
            reports.feed(b"\x1b]633;C\x07\x1b]633;D;");
            assert_eq!(reports.commands.status, Some(CommandStatus::Running));
            reports.feed(
                code.map_or("unknown".into(), |n: i32| n.to_string())
                    .as_bytes(),
            );
            reports.feed(b"\x07\x1b]633;A\x07\x1b]633;B\x07");
            assert!(
                matches!(reports.commands.status, Some(CommandStatus::Finished { code: got, .. }) if got == code)
            );
            assert_eq!(reports.commands.take_update(), Some(None));
        }
    }

    #[test]
    fn fragmented_and_isolated() {
        let mut terminal = super::super::Terminal::new(80, 24);
        for byte in b"abc\x1b]7;file://vm/tmp/%E4%B8%AD%20a\x1b\\def" {
            terminal.feed(&[*byte]);
        }
        assert_eq!(terminal.reported_directory(), Some(("vm", "/tmp/中 a")));
        assert_eq!(
            super::super::Terminal::new(80, 24).reported_directory(),
            None
        );
        terminal.prepare_reconnected_output();
        assert_eq!(terminal.reported_directory(), None);
    }

    #[test]
    fn bounded_and_recovers() {
        let mut r = Reports::default();
        r.feed(b"\x1b]7;file://vm/");
        r.feed(&[b'a'; 10000]);
        r.feed(b"\x07");
        assert!(r.directory.is_none());
        r.feed(b"\x1b]7;file:///tmp\x07\x1b]0;title\x07");
        assert_eq!(r.directory, Some(("".into(), "/tmp".into())));
        for uri in [
            "file://vm",
            "file://vm/%00",
            "file://vm/%A",
            "file://vm/%FF",
            "file://vm/%0A",
            "file://user@vm/tmp",
            "http://vm/tmp",
        ] {
            assert_eq!(parse_directory(uri.as_bytes()), None);
        }
    }

    #[test]
    fn lifecycle_across_packets_and_prompts() {
        use super::super::Terminal;
        for protocol in ["133", "633"] {
            let mut t = Terminal::new(80, 24);
            t.feed(b"user@host:~$ ls\r\n");
            assert_eq!(t.shell_state(), ShellState::default());
            for (marker, phase, code) in [
                ("A", ShellPhase::Prompt, None),
                ("B", ShellPhase::Input, None),
                ("C;cmdline_url=ls", ShellPhase::Running, None),
                ("D;42", ShellPhase::Finished, Some(42)),
                ("A", ShellPhase::Prompt, Some(42)),
                ("B", ShellPhase::Input, Some(42)),
                ("C", ShellPhase::Running, None),
                ("D;0", ShellPhase::Finished, Some(0)),
                ("D;invalid", ShellPhase::Finished, None),
                ("D", ShellPhase::Finished, None),
            ] {
                for b in format!("\x1b]{protocol};{marker}\x1b\\").bytes() {
                    t.feed(&[b]);
                }
                assert_eq!(
                    t.shell_state(),
                    ShellState {
                        phase,
                        last_exit_code: code
                    }
                );
            }
            t.feed(b"\x1b]633;D;7\x07\x1b]633;A\x07\x1b]633;B\x07\x1b]633;E;ignored\x07");
            assert_eq!(
                t.shell_state(),
                ShellState {
                    phase: ShellPhase::Input,
                    last_exit_code: Some(7)
                }
            );
            t.prepare_reconnected_output();
            assert_eq!(t.shell_state(), ShellState::default());
            t.feed(b"\x1b]133;C\x07");
            t.close();
            assert_eq!(t.shell_state(), ShellState::default());
        }
    }

    #[test]
    fn directory_properties_preserve_literal_paths() {
        let mut r = Reports::default();
        r.feed(b"\x1b]633;P;Cwd=/tmp/a\\x20b\\x3bc\x07");
        assert_eq!(r.directory, Some(("".into(), "/tmp/a b;c".into())));
        r.feed(b"\x1b]1337;CurrentDir=/tmp/100%20\x07");
        assert_eq!(r.directory, Some(("".into(), "/tmp/100%20".into())));
        r.feed(b"\x1b]633;P;Cwd=file://vm/home/a%20b\x07");
        assert_eq!(r.directory, Some(("vm".into(), "/home/a b".into())));
        r.feed(b"\x1b]633;P;Cwd=/bad\\x00path\x07");
        assert!(r.directory.is_none());
        r.feed(b"\x1b]1337;CurrentDir=relative\x07");
        assert!(r.directory.is_none());
        assert_eq!(r.state, ShellState::default());
    }
}

#[test]
fn command_history_requires_running_shell_and_filters_secrets() {
    let mut reports = Reports::default();
    let msg = b"\x1b]633;WqHistory;  32  df\\x20-h\x07";
    reports.feed(msg);
    assert!(reports.recent.is_empty());
    reports.feed(b"\x1b]133;C\x07");
    for part in msg.chunks(2) {
        reports.feed(part);
    }
    reports.feed(b"\x1b]633;WqHistory;  33  export TOKEN=x\x07");
    assert_eq!(reports.recent, ["df -h"]);
}
