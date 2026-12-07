//! Translate GPUI keystrokes and clipboard text into terminal byte sequences.

use alacritty_terminal::term::TermMode;
use gpui_kit::Keystroke;

/// Encode a special key. Returns `None` for printable text (delivered through
/// the platform input handler instead) and for Cmd shortcuts (app-level).
pub fn encode_key(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let modifiers = &keystroke.modifiers;
    if modifiers.platform {
        return None;
    }
    let modified = modifiers.control || modifiers.alt || modifiers.shift;
    let parameter = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let bytes: Vec<u8> = match keystroke.key.as_str() {
        "enter" => vec![b'\r'],
        "tab" if modifiers.shift => b"\x1b[Z".to_vec(),
        "tab" => vec![b'\t'],
        "backspace" => vec![0x7f],
        "escape" => vec![0x1b],
        "space" if modifiers.control => vec![0],
        "space" => vec![b' '],
        "up" | "down" | "right" | "left" => {
            let final_byte = match keystroke.key.as_str() {
                "up" => b'A',
                "down" => b'B',
                "right" => b'C',
                _ => b'D',
            };
            if modified {
                format!("\x1b[1;{parameter}{}", final_byte as char).into_bytes()
            } else if app_cursor {
                vec![0x1b, b'O', final_byte]
            } else {
                vec![0x1b, b'[', final_byte]
            }
        }
        "home" | "end" => {
            let final_byte = if keystroke.key == "home" { b'H' } else { b'F' };
            if modified {
                format!("\x1b[1;{parameter}{}", final_byte as char).into_bytes()
            } else if app_cursor {
                vec![0x1b, b'O', final_byte]
            } else {
                vec![0x1b, b'[', final_byte]
            }
        }
        "pageup" | "pagedown" | "insert" | "delete" => {
            let code = match keystroke.key.as_str() {
                "insert" => 2,
                "delete" => 3,
                "pageup" => 5,
                _ => 6,
            };
            if modified {
                format!("\x1b[{code};{parameter}~").into_bytes()
            } else {
                format!("\x1b[{code}~").into_bytes()
            }
        }
        key @ ("f1" | "f2" | "f3" | "f4") => {
            let final_byte = b'P' + (key.as_bytes()[1] - b'1');
            if modified {
                format!("\x1b[1;{parameter}{}", final_byte as char).into_bytes()
            } else {
                vec![0x1b, b'O', final_byte]
            }
        }
        key if key.starts_with('f') && key[1..].parse::<u8>().is_ok() => {
            let number: u8 = key[1..].parse().ok()?;
            let code = match number {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return None,
            };
            if modified {
                format!("\x1b[{code};{parameter}~").into_bytes()
            } else {
                format!("\x1b[{code}~").into_bytes()
            }
        }
        key if modifiers.control && key.len() == 1 => {
            let c = key.as_bytes()[0];
            match c {
                b'a'..=b'z' => vec![c - b'a' + 1],
                b' ' => vec![0],
                b'@' | b'`' => vec![0],
                b'[' | b'{' => vec![0x1b],
                b'\\' | b'|' => vec![0x1c],
                b']' | b'}' => vec![0x1d],
                b'^' | b'~' => vec![0x1e],
                b'_' => vec![0x1f],
                b'?' => vec![0x7f],
                _ => return None,
            }
        }
        _ => return None,
    };

    let mut encoded = bytes;
    if modifiers.alt {
        encoded.insert(0, 0x1b);
    }
    Some(encoded)
}

/// Normalize and optionally wrap pasted text in bracketed-paste markers.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let sanitized = normalized.replace('\x1b', "");
        format!("\x1b[200~{sanitized}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}

/// Turn a selection into one command line without forwarding literal control keys.
pub(super) fn command_paste_text(text: &str) -> String {
    text.replace("\r\n", " ")
        .chars()
        .filter_map(|character| match character {
            '\r' | '\n' | '\t' => Some(' '),
            character if character.is_control() => None,
            character => Some(character),
        })
        .collect()
}

pub(super) fn encode_history_command(
    text: &str,
    run: bool,
    mode: TermMode,
) -> Option<(Vec<u8>, bool)> {
    if mode.contains(TermMode::ALT_SCREEN)
        || text.trim().is_empty()
        || text
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        || (text.contains(['\n', '\t']) && !mode.contains(TermMode::BRACKETED_PASTE))
    {
        return None;
    }
    let run = run && !text.contains('\n');
    let mut bytes = Vec::new();
    if run {
        // Readline-style end-of-line followed by kill-line replaces the draft.
        bytes.extend_from_slice(b"\x05\x15");
    }
    bytes.extend(encode_paste(text, mode));
    if run {
        bytes.push(b'\r');
    }
    Some((bytes, run))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Modifiers;

    fn modifiers(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        }
    }

    fn keystroke(key: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: Some(key.to_string()),
            modifiers,
        }
    }

    #[test]
    fn history_paste_only_submits_an_explicit_single_line_run() {
        let mode = TermMode::BRACKETED_PASTE;
        assert_eq!(
            encode_history_command("pwd", false, mode),
            Some((b"\x1b[200~pwd\x1b[201~".to_vec(), false))
        );
        assert_eq!(
            encode_history_command("pwd", true, mode),
            Some((b"\x05\x15\x1b[200~pwd\x1b[201~\r".to_vec(), true))
        );
        assert_eq!(
            encode_history_command("pwd\nls", true, mode),
            Some((b"\x1b[200~pwd\nls\x1b[201~".to_vec(), false))
        );
        assert!(encode_history_command("pwd\nls", false, TermMode::empty()).is_none());
        assert!(encode_history_command("pwd", true, TermMode::ALT_SCREEN).is_none());
    }

    #[test]
    fn arrows_follow_cursor_mode() {
        let up = keystroke("up", modifiers(false, false, false, false));
        assert_eq!(
            encode_key(&up, TermMode::empty()).unwrap(),
            b"\x1b[A".to_vec()
        );
        assert_eq!(
            encode_key(&up, TermMode::APP_CURSOR).unwrap(),
            b"\x1bOA".to_vec()
        );
    }

    #[test]
    fn ctrl_letters_become_control_bytes() {
        let ctrl_c = keystroke("c", modifiers(true, false, false, false));
        assert_eq!(encode_key(&ctrl_c, TermMode::empty()).unwrap(), vec![3]);
        let ctrl_d = keystroke("d", modifiers(true, false, false, false));
        assert_eq!(encode_key(&ctrl_d, TermMode::empty()).unwrap(), vec![4]);
    }

    #[test]
    fn modified_keys_use_csi_parameters() {
        let shift_up = keystroke("up", modifiers(false, false, true, false));
        assert_eq!(
            encode_key(&shift_up, TermMode::empty()).unwrap(),
            b"\x1b[1;2A".to_vec()
        );
        let ctrl_right = keystroke("right", modifiers(true, false, false, false));
        assert_eq!(
            encode_key(&ctrl_right, TermMode::empty()).unwrap(),
            b"\x1b[1;5C".to_vec()
        );
    }

    #[test]
    fn function_and_editing_keys() {
        let plain = modifiers(false, false, false, false);
        assert_eq!(
            encode_key(&keystroke("f1", plain), TermMode::empty()).unwrap(),
            b"\x1bOP".to_vec()
        );
        assert_eq!(
            encode_key(&keystroke("f5", plain), TermMode::empty()).unwrap(),
            b"\x1b[15~".to_vec()
        );
        assert_eq!(
            encode_key(&keystroke("delete", plain), TermMode::empty()).unwrap(),
            b"\x1b[3~".to_vec()
        );
        assert_eq!(
            encode_key(&keystroke("backspace", plain), TermMode::empty()).unwrap(),
            vec![0x7f]
        );
    }

    #[test]
    fn alt_prefixes_escape_and_cmd_is_left_to_the_app() {
        let alt_b = keystroke("b", modifiers(false, true, false, false));
        // Printable alt combos are not encoded here; they arrive as text.
        assert!(encode_key(&alt_b, TermMode::empty()).is_none());
        let alt_left = keystroke("left", modifiers(false, true, false, false));
        assert_eq!(
            encode_key(&alt_left, TermMode::empty()).unwrap(),
            b"\x1b\x1b[1;3D".to_vec()
        );
        let cmd_c = keystroke("c", modifiers(false, false, false, true));
        assert!(encode_key(&cmd_c, TermMode::empty()).is_none());
    }

    #[test]
    fn command_paste_inserts_text_without_submitting() {
        let selection = "echo 测试\r\nls\t-l";
        assert_eq!(
            encode_paste(&command_paste_text(selection), TermMode::empty()),
            "echo 测试 ls -l".as_bytes()
        );
        assert_eq!(
            encode_paste(&command_paste_text(selection), TermMode::BRACKETED_PASTE),
            "\x1b[200~echo 测试 ls -l\x1b[201~".as_bytes()
        );
    }

    #[test]
    fn paste_normalizes_newlines_and_brackets() {
        assert_eq!(
            encode_paste("a\r\nb\rc", TermMode::empty()),
            b"a\nb\nc".to_vec()
        );
        assert_eq!(
            encode_paste("ls", TermMode::BRACKETED_PASTE),
            b"\x1b[200~ls\x1b[201~".to_vec()
        );
        assert_eq!(
            encode_paste("\x1b[31m", TermMode::BRACKETED_PASTE),
            b"\x1b[200~[31m\x1b[201~".to_vec()
        );
    }
}
