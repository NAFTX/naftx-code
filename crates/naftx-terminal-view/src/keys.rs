use gpui::Keystroke;

/// Traditional xterm sequences. Leave platform shortcuts to the host.
pub(crate) fn encode(stroke: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = stroke.modifiers;
    if m.platform {
        return None;
    }
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let key = stroke.key.as_str();
    let final_byte = match key {
        "up" => 'A',
        "down" => 'B',
        "right" => 'C',
        "left" => 'D',
        "home" => 'H',
        "end" => 'F',
        "f1" => 'P',
        "f2" => 'Q',
        "f3" => 'R',
        "f4" => 'S',
        _ => '\0',
    };
    if final_byte != '\0' {
        return Some(if modifier != 1 {
            format!("\x1b[1;{modifier}{final_byte}").into_bytes()
        } else {
            vec![
                27,
                if app_cursor || key.starts_with('f') {
                    b'O'
                } else {
                    b'['
                },
                final_byte as u8,
            ]
        });
    }
    let tilde = match key {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        _ => 0,
    };
    if tilde != 0 {
        return Some(
            if modifier == 1 {
                format!("\x1b[{tilde}~")
            } else {
                format!("\x1b[{tilde};{modifier}~")
            }
            .into_bytes(),
        );
    }
    let mut bytes = match key {
        "enter" | "return" => vec![13],
        "escape" => vec![27],
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => vec![9],
        "backspace" => vec![if m.control { 8 } else { 127 }],
        _ if m.control => vec![match key {
            "space" | "@" | "2" => 0,
            "[" | "3" => 27,
            "\\" | "4" => 28,
            "]" | "5" => 29,
            "^" | "6" => 30,
            "_" | "-" | "/" | "7" => 31,
            "?" | "8" => 127,
            _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() => {
                key.as_bytes()[0] & 31
            }
            _ => return None,
        }],
        "space" => vec![32],
        _ if !m.alt && stroke.key_char.is_some() => stroke.key_char.as_ref()?.as_bytes().to_vec(),
        _ if key.chars().count() == 1 => {
            if m.shift {
                key.to_uppercase().into_bytes()
            } else {
                key.as_bytes().to_vec()
            }
        }
        _ => return None,
    };
    if m.alt {
        bytes.insert(0, 27);
    }
    Some(bytes)
}

pub(crate) fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        // Clipboard content must not be able to close its own paste bracket.
        let text = text.replace(['\x1b', '\u{9b}'], "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xterm_keys() {
        for (key, app, expected) in [
            ("up", false, "\x1b[A"),
            ("left", true, "\x1bOD"),
            ("ctrl-right", true, "\x1b[1;5C"),
            ("shift-tab", false, "\x1b[Z"),
            ("ctrl-c", false, "\x03"),
            ("ctrl-space", false, "\0"),
            ("alt-x", false, "\x1bx"),
            ("alt-ctrl-a", false, "\x1b\x01"),
            ("f1", false, "\x1bOP"),
            ("shift-f4", false, "\x1b[1;2S"),
            ("f12", false, "\x1b[24~"),
            ("alt-delete", false, "\x1b[3;3~"),
            ("enter", false, "\r"),
        ] {
            let stroke = Keystroke::parse(key).unwrap();
            assert_eq!(encode(&stroke, app).unwrap(), expected.as_bytes(), "{key}");
        }
    }

    #[test]
    fn paste_modes() {
        assert_eq!(paste("a\r\nb\n", false), b"a\rb\r");
        assert_eq!(paste("a\x1b[201~b\n", true), b"\x1b[200~a[201~b\n\x1b[201~");
    }
}
