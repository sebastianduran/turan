//! Traducción de teclas de crossterm a secuencias de bytes para el PTY (xterm).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn modifier_param(m: KeyModifiers) -> u8 {
    let mut p = 1;
    if m.contains(KeyModifiers::SHIFT) {
        p += 1;
    }
    if m.contains(KeyModifiers::ALT) {
        p += 2;
    }
    if m.contains(KeyModifiers::CONTROL) {
        p += 4;
    }
    p
}

fn csi_key(final_byte: char, m: KeyModifiers, app_cursor: bool) -> Vec<u8> {
    let p = modifier_param(m);
    if p > 1 {
        format!("\x1b[1;{p}{final_byte}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{final_byte}").into_bytes()
    } else {
        format!("\x1b[{final_byte}").into_bytes()
    }
}

fn tilde_key(n: u8, m: KeyModifiers) -> Vec<u8> {
    let p = modifier_param(m);
    if p > 1 {
        format!("\x1b[{n};{p}~").into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

pub fn ctrl_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        ' ' | '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '7' | '-' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Carácter escrito con AltGr. Windows lo entrega como Ctrl+Alt+carácter ya compuesto
/// (`@`, `#`, `€`, `[`, `{`, `\`, `|`, `~`…); Ctrl+Alt+letra o dígito sigue siendo un atajo.
pub fn altgr_char(k: &KeyEvent) -> Option<char> {
    let m = k.modifiers;
    match k.code {
        KeyCode::Char(c)
            if m.contains(KeyModifiers::CONTROL)
                && m.contains(KeyModifiers::ALT)
                && !c.is_ascii_alphanumeric()
                && !c.is_control() =>
        {
            Some(c)
        }
        _ => None,
    }
}

/// Tecla que escribe texto: sin Ctrl, o con AltGr.
pub fn text_char(k: &KeyEvent) -> Option<char> {
    match k.code {
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
        _ => altgr_char(k),
    }
}

pub fn key_to_bytes(k: KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    if let Some(c) = altgr_char(&k) {
        let mut b = [0u8; 4];
        return Some(c.encode_utf8(&mut b).as_bytes().to_vec());
    }
    let m = k.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let mut bytes = match k.code {
        KeyCode::Char(c) if ctrl => vec![ctrl_byte(c)?],
        KeyCode::Char(c) => {
            let mut b = [0u8; 4];
            c.encode_utf8(&mut b).as_bytes().to_vec()
        }
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace if ctrl => vec![0x08],
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => csi_key('A', m, app_cursor),
        KeyCode::Down => csi_key('B', m, app_cursor),
        KeyCode::Right => csi_key('C', m, app_cursor),
        KeyCode::Left => csi_key('D', m, app_cursor),
        KeyCode::Home => csi_key('H', m, app_cursor),
        KeyCode::End => csi_key('F', m, app_cursor),
        KeyCode::Insert => tilde_key(2, m),
        KeyCode::Delete => tilde_key(3, m),
        KeyCode::PageUp => tilde_key(5, m),
        KeyCode::PageDown => tilde_key(6, m),
        KeyCode::F(n) => match n {
            1 => b"\x1bOP".to_vec(),
            2 => b"\x1bOQ".to_vec(),
            3 => b"\x1bOR".to_vec(),
            4 => b"\x1bOS".to_vec(),
            5 => tilde_key(15, m),
            6 => tilde_key(17, m),
            7 => tilde_key(18, m),
            8 => tilde_key(19, m),
            9 => tilde_key(20, m),
            10 => tilde_key(21, m),
            11 => tilde_key(23, m),
            12 => tilde_key(24, m),
            _ => return None,
        },
        _ => return None,
    };
    // Alt+tecla simple = ESC + tecla (las teclas especiales ya llevan el modificador).
    if alt
        && matches!(
            k.code,
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter
        )
    {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn basics() {
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            Some(vec![3])
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Up, KeyModifiers::NONE), false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Up, KeyModifiers::NONE), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Right, KeyModifiers::CONTROL), false),
            Some(b"\x1b[1;5C".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('b'), KeyModifiers::ALT), false),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('ñ'), KeyModifiers::NONE), false),
            Some("ñ".as_bytes().to_vec())
        );
    }

    #[test]
    fn altgr() {
        let ca = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for c in ['@', '#', '€', '[', ']', '{', '}', '\\', '|', '~', '¬'] {
            let mut b = [0u8; 4];
            assert_eq!(
                key_to_bytes(key(KeyCode::Char(c), ca), false),
                Some(c.encode_utf8(&mut b).as_bytes().to_vec()),
                "AltGr {c}"
            );
            assert_eq!(text_char(&key(KeyCode::Char(c), ca)), Some(c));
        }
        // Ctrl+Alt+letra sigue siendo ESC + Ctrl+letra.
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('x'), ca), false),
            Some(vec![0x1b, 0x18])
        );
        assert_eq!(
            text_char(&key(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            None
        );
    }
}
