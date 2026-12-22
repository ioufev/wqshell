//! Passive, untrusted shell metadata. Never use a report as a local path.
use percent_encoding::percent_decode_str;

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
    pub state: ShellState,
    pub prompt_offsets: Vec<usize>,
    escape: bool,
    collecting: bool,
    payload: Vec<u8>,
    pub directory: Option<(String, String)>,
}

impl Reports {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.prompt_offsets.clear();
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
        if let Some(raw) = data.strip_prefix(b"7;") {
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
            match parts.next() {
                Some(b"A") => {
                    self.state.phase = ShellPhase::Prompt;
                    if self.prompt_offsets.len() < 512 {
                        self.prompt_offsets.push(offset);
                    }
                }
                Some(b"B") => self.state.phase = ShellPhase::Input,
                Some(b"C") => {
                    self.state.phase = ShellPhase::Running;
                    self.state.last_exit_code = None;
                }
                Some(b"D") => {
                    self.state.phase = ShellPhase::Finished;
                    self.state.last_exit_code = parts
                        .next()
                        .and_then(|p| std::str::from_utf8(p).ok())
                        .and_then(|code| code.parse().ok());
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
