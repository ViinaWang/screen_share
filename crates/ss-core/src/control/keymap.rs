//! `KeyboardEvent.code` (physical key position, layout independent) → PC/AT set-1 scan code.
//!
//! Injecting scan codes rather than virtual keys lets the sharer's own keyboard layout and IME
//! interpret the keys, exactly as if they were typed on a local keyboard.

/// Scan code and whether it needs the `E0` prefix (`KEYEVENTF_EXTENDEDKEY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scan {
    pub code: u16,
    pub extended: bool,
}

const fn s(code: u16) -> Option<Scan> {
    Some(Scan { code, extended: false })
}
const fn e(code: u16) -> Option<Scan> {
    Some(Scan { code, extended: true })
}

pub fn scan_code(code: &str) -> Option<Scan> {
    match code {
        "Escape" => s(0x01),
        "Digit1" => s(0x02),
        "Digit2" => s(0x03),
        "Digit3" => s(0x04),
        "Digit4" => s(0x05),
        "Digit5" => s(0x06),
        "Digit6" => s(0x07),
        "Digit7" => s(0x08),
        "Digit8" => s(0x09),
        "Digit9" => s(0x0A),
        "Digit0" => s(0x0B),
        "Minus" => s(0x0C),
        "Equal" => s(0x0D),
        "Backspace" => s(0x0E),
        "Tab" => s(0x0F),
        "KeyQ" => s(0x10),
        "KeyW" => s(0x11),
        "KeyE" => s(0x12),
        "KeyR" => s(0x13),
        "KeyT" => s(0x14),
        "KeyY" => s(0x15),
        "KeyU" => s(0x16),
        "KeyI" => s(0x17),
        "KeyO" => s(0x18),
        "KeyP" => s(0x19),
        "BracketLeft" => s(0x1A),
        "BracketRight" => s(0x1B),
        "Enter" => s(0x1C),
        "ControlLeft" => s(0x1D),
        "KeyA" => s(0x1E),
        "KeyS" => s(0x1F),
        "KeyD" => s(0x20),
        "KeyF" => s(0x21),
        "KeyG" => s(0x22),
        "KeyH" => s(0x23),
        "KeyJ" => s(0x24),
        "KeyK" => s(0x25),
        "KeyL" => s(0x26),
        "Semicolon" => s(0x27),
        "Quote" => s(0x28),
        "Backquote" => s(0x29),
        "ShiftLeft" => s(0x2A),
        "Backslash" => s(0x2B),
        "KeyZ" => s(0x2C),
        "KeyX" => s(0x2D),
        "KeyC" => s(0x2E),
        "KeyV" => s(0x2F),
        "KeyB" => s(0x30),
        "KeyN" => s(0x31),
        "KeyM" => s(0x32),
        "Comma" => s(0x33),
        "Period" => s(0x34),
        "Slash" => s(0x35),
        "ShiftRight" => s(0x36),
        "NumpadMultiply" => s(0x37),
        "AltLeft" => s(0x38),
        "Space" => s(0x39),
        "CapsLock" => s(0x3A),
        "F1" => s(0x3B),
        "F2" => s(0x3C),
        "F3" => s(0x3D),
        "F4" => s(0x3E),
        "F5" => s(0x3F),
        "F6" => s(0x40),
        "F7" => s(0x41),
        "F8" => s(0x42),
        "F9" => s(0x43),
        "F10" => s(0x44),
        "NumLock" => s(0x45),
        "ScrollLock" => s(0x46),
        "Numpad7" => s(0x47),
        "Numpad8" => s(0x48),
        "Numpad9" => s(0x49),
        "NumpadSubtract" => s(0x4A),
        "Numpad4" => s(0x4B),
        "Numpad5" => s(0x4C),
        "Numpad6" => s(0x4D),
        "NumpadAdd" => s(0x4E),
        "Numpad1" => s(0x4F),
        "Numpad2" => s(0x50),
        "Numpad3" => s(0x51),
        "Numpad0" => s(0x52),
        "NumpadDecimal" => s(0x53),
        "IntlBackslash" => s(0x56),
        "F11" => s(0x57),
        "F12" => s(0x58),
        "IntlRo" => s(0x73),
        "Convert" => s(0x79),
        "NonConvert" => s(0x7B),
        "IntlYen" => s(0x7D),
        "NumpadEnter" => e(0x1C),
        "ControlRight" => e(0x1D),
        "NumpadDivide" => e(0x35),
        "PrintScreen" => e(0x37),
        "AltRight" => e(0x38),
        "Home" => e(0x47),
        "ArrowUp" => e(0x48),
        "PageUp" => e(0x49),
        "ArrowLeft" => e(0x4B),
        "ArrowRight" => e(0x4D),
        "End" => e(0x4F),
        "ArrowDown" => e(0x50),
        "PageDown" => e(0x51),
        "Insert" => e(0x52),
        "Delete" => e(0x53),
        "MetaLeft" | "OSLeft" => e(0x5B),
        "MetaRight" | "OSRight" => e(0x5C),
        "ContextMenu" => e(0x5D),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_keys() {
        assert_eq!(scan_code("KeyA"), Some(Scan { code: 0x1E, extended: false }));
        assert_eq!(scan_code("Enter"), Some(Scan { code: 0x1C, extended: false }));
        assert_eq!(scan_code("NumpadEnter"), Some(Scan { code: 0x1C, extended: true }));
        assert_eq!(scan_code("ArrowLeft"), Some(Scan { code: 0x4B, extended: true }));
        assert_eq!(scan_code("MetaLeft"), Some(Scan { code: 0x5B, extended: true }));
        assert_eq!(scan_code("Unidentified"), None);
    }
}
