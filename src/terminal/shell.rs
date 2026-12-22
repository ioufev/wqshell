//! Passive, untrusted shell metadata. Never use a report as a local path.
use percent_encoding::percent_decode_str;

#[derive(Default)]
pub(super) struct Reports {
    escape: bool,
    collecting: bool,
    payload: Vec<u8>,
    pub directory: Option<(String, String)>,
}

impl Reports {
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut remaining = bytes;
        while !remaining.is_empty() {
            if !self.collecting && !self.escape {
                let Some(i) = remaining.iter().position(|b| *b == 27) else {
                    return;
                };
                remaining = &remaining[i..];
            }
            let b = remaining[0];
            remaining = &remaining[1..];
            if self.escape {
                self.escape = false;
                if self.collecting && b == b'\\' {
                    self.finish();
                    continue;
                }
                self.collecting = b == b']';
                self.payload.clear();
                self.escape = b == 27;
            } else if b == 27 {
                self.escape = true;
            } else if self.collecting {
                match b {
                    7 => self.finish(),
                    0..=31 | 127 => self.collecting = false,
                    _ if self.payload.len() < 8192 => self.payload.push(b),
                    _ => self.collecting = false,
                }
            }
        }
    }

    fn finish(&mut self) {
        self.collecting = false;
        if let Some(raw) = self.payload.strip_prefix(b"7;") {
            self.directory = parse_directory(raw);
        }
        self.payload.clear();
    }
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
}
