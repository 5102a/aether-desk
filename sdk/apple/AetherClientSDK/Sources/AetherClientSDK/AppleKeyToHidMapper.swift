import Foundation

/// Pure-Swift mapper from macOS Carbon virtual key codes (`CGKeyCode`) and printable US-QWERTY
/// ASCII characters to USB HID Usage Page 0x07 codes expected by `aether-protocol`.
public enum AppleKeyToHidMapper {
    public static let hidLeftCtrl: UInt16 = 0xE0
    public static let hidLeftShift: UInt16 = 0xE1
    public static let hidLeftAlt: UInt16 = 0xE2
    public static let hidLeftMeta: UInt16 = 0xE3
    public static let hidRightCtrl: UInt16 = 0xE4
    public static let hidRightShift: UInt16 = 0xE5
    public static let hidRightAlt: UInt16 = 0xE6
    public static let hidRightMeta: UInt16 = 0xE7

    private static let macKeyCodeToHid: [UInt16: UInt16] = [
        // Letters (Carbon kVK_ANSI_*)
        0x00: 0x04, // A
        0x0B: 0x05, // B
        0x08: 0x06, // C
        0x02: 0x07, // D
        0x0E: 0x08, // E
        0x03: 0x09, // F
        0x05: 0x0A, // G
        0x04: 0x0B, // H
        0x22: 0x0C, // I
        0x26: 0x0D, // J
        0x28: 0x0E, // K
        0x25: 0x0F, // L
        0x2E: 0x10, // M
        0x2D: 0x11, // N
        0x1F: 0x12, // O
        0x23: 0x13, // P
        0x0C: 0x14, // Q
        0x0F: 0x15, // R
        0x01: 0x16, // S
        0x11: 0x17, // T
        0x20: 0x18, // U
        0x09: 0x19, // V
        0x0D: 0x1A, // W
        0x07: 0x1B, // X
        0x10: 0x1C, // Y
        0x06: 0x1D, // Z

        // Digits
        0x12: 0x1E, // 1
        0x13: 0x1F, // 2
        0x14: 0x20, // 3
        0x15: 0x21, // 4
        0x17: 0x22, // 5
        0x16: 0x23, // 6
        0x1A: 0x24, // 7
        0x1C: 0x25, // 8
        0x19: 0x26, // 9
        0x1D: 0x27, // 0

        // Core controls & punctuation
        0x24: 0x28, // Return
        0x35: 0x29, // Escape
        0x33: 0x2A, // Delete (Backspace)
        0x30: 0x2B, // Tab
        0x31: 0x2C, // Space
        0x1B: 0x2D, // Minus
        0x18: 0x2E, // Equal
        0x21: 0x2F, // LeftBracket
        0x1E: 0x30, // RightBracket
        0x2A: 0x31, // Backslash
        0x29: 0x33, // Semicolon
        0x27: 0x34, // Quote
        0x32: 0x35, // Grave
        0x2B: 0x36, // Comma
        0x2F: 0x37, // Period
        0x2C: 0x38, // Slash
        0x39: 0x39, // CapsLock

        // Function keys F1-F12
        0x7A: 0x3A, // F1
        0x78: 0x3B, // F2
        0x63: 0x3C, // F3
        0x76: 0x3D, // F4
        0x60: 0x3E, // F5
        0x61: 0x3F, // F6
        0x62: 0x40, // F7
        0x64: 0x41, // F8
        0x65: 0x42, // F9
        0x6D: 0x43, // F10
        0x67: 0x44, // F11
        0x6F: 0x45, // F12

        // Navigation
        0x73: 0x4A, // Home
        0x74: 0x4B, // PageUp
        0x75: 0x4C, // ForwardDelete
        0x77: 0x4D, // End
        0x79: 0x4E, // PageDown
        0x7C: 0x4F, // RightArrow
        0x7B: 0x50, // LeftArrow
        0x7D: 0x51, // DownArrow
        0x7E: 0x52, // UpArrow

        // Modifiers
        0x3B: hidLeftCtrl,
        0x38: hidLeftShift,
        0x3A: hidLeftAlt,
        0x37: hidLeftMeta,
        0x3E: hidRightCtrl,
        0x3C: hidRightShift,
        0x3D: hidRightAlt,
        0x36: hidRightMeta,
    ]

    /// Map a macOS `CGKeyCode` (`NSEvent.keyCode`) to USB HID Usage Page 0x07.
    public static func fromMacKeyCode(_ keyCode: UInt16) -> UInt16? {
        macKeyCodeToHid[keyCode]
    }

    /// Map a printable US-QWERTY ASCII character (plus `\n`, `\r`, `\r\n`, `\t`) to `(hidUsage, shiftRequired)`.
    /// Returns `nil` for non-ASCII characters (callers should sync those via remote clipboard).
    public static func fromAsciiChar(_ ch: Character) -> (hidUsage: UInt16, shift: Bool)? {
        if ch == "\r\n" {
            return (0x28, false)
        }
        guard let scalar = ch.unicodeScalars.first, ch.unicodeScalars.count == 1 else { return nil }
        switch scalar.value {
        case 0x61...0x7A: return (UInt16(0x04 + (scalar.value - 0x61)), false) // a-z
        case 0x41...0x5A: return (UInt16(0x04 + (scalar.value - 0x41)), true)  // A-Z
        case 0x31...0x39: return (UInt16(0x1E + (scalar.value - 0x31)), false) // 1-9
        case 0x30: return (0x27, false)                                        // 0
        case 0x0A, 0x0D: return (0x28, false)                                  // \n / \r
        case 0x09: return (0x2B, false)                                        // \t
        case 0x20: return (0x2C, false)                                        // space
        default: break
        }
        switch ch {
        case "-": return (0x2D, false)
        case "_": return (0x2D, true)
        case "=": return (0x2E, false)
        case "+": return (0x2E, true)
        case "[": return (0x2F, false)
        case "{": return (0x2F, true)
        case "]": return (0x30, false)
        case "}": return (0x30, true)
        case "\\": return (0x31, false)
        case "|": return (0x31, true)
        case ";": return (0x33, false)
        case ":": return (0x33, true)
        case "'": return (0x34, false)
        case "\"": return (0x34, true)
        case "`": return (0x35, false)
        case "~": return (0x35, true)
        case ",": return (0x36, false)
        case "<": return (0x36, true)
        case ".": return (0x37, false)
        case ">": return (0x37, true)
        case "/": return (0x38, false)
        case "?": return (0x38, true)
        case "!": return (0x1E, true)
        case "@": return (0x1F, true)
        case "#": return (0x20, true)
        case "$": return (0x21, true)
        case "%": return (0x22, true)
        case "^": return (0x23, true)
        case "&": return (0x24, true)
        case "*": return (0x25, true)
        case "(": return (0x26, true)
        case ")": return (0x27, true)
        default: return nil
        }
    }
}
