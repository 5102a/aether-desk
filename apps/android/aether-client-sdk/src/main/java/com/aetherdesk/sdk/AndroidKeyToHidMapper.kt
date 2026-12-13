package com.aetherdesk.sdk

import android.view.KeyEvent

/**
 * Pure-Kotlin mapper from Android [KeyEvent] keycodes (physical Bluetooth/USB keyboards and
 * spatial virtual keyboards) and ASCII characters to USB HID Usage Page 0x07 codes expected by
 * AetherDesk's protocol (`crates/aether-protocol`).
 */
object AndroidKeyToHidMapper {
    const val HID_LEFT_CTRL: UShort = 0xE0u
    const val HID_LEFT_SHIFT: UShort = 0xE1u
    const val HID_LEFT_ALT: UShort = 0xE2u
    const val HID_LEFT_META: UShort = 0xE3u
    const val HID_RIGHT_CTRL: UShort = 0xE4u
    const val HID_RIGHT_SHIFT: UShort = 0xE5u
    const val HID_RIGHT_ALT: UShort = 0xE6u
    const val HID_RIGHT_META: UShort = 0xE7u

    private val KEYCODE_TO_HID: Map<Int, UShort> = mapOf(
        // Letters A-Z (USB HID 0x04..0x1D)
        KeyEvent.KEYCODE_A to 0x04u,
        KeyEvent.KEYCODE_B to 0x05u,
        KeyEvent.KEYCODE_C to 0x06u,
        KeyEvent.KEYCODE_D to 0x07u,
        KeyEvent.KEYCODE_E to 0x08u,
        KeyEvent.KEYCODE_F to 0x09u,
        KeyEvent.KEYCODE_G to 0x0Au,
        KeyEvent.KEYCODE_H to 0x0Bu,
        KeyEvent.KEYCODE_I to 0x0Cu,
        KeyEvent.KEYCODE_J to 0x0Du,
        KeyEvent.KEYCODE_K to 0x0Eu,
        KeyEvent.KEYCODE_L to 0x0Fu,
        KeyEvent.KEYCODE_M to 0x10u,
        KeyEvent.KEYCODE_N to 0x11u,
        KeyEvent.KEYCODE_O to 0x12u,
        KeyEvent.KEYCODE_P to 0x13u,
        KeyEvent.KEYCODE_Q to 0x14u,
        KeyEvent.KEYCODE_R to 0x15u,
        KeyEvent.KEYCODE_S to 0x16u,
        KeyEvent.KEYCODE_T to 0x17u,
        KeyEvent.KEYCODE_U to 0x18u,
        KeyEvent.KEYCODE_V to 0x19u,
        KeyEvent.KEYCODE_W to 0x1Au,
        KeyEvent.KEYCODE_X to 0x1Bu,
        KeyEvent.KEYCODE_Y to 0x1Cu,
        KeyEvent.KEYCODE_Z to 0x1Du,

        // Top-row digits 1-9, 0 (USB HID 0x1E..0x27)
        KeyEvent.KEYCODE_1 to 0x1Eu,
        KeyEvent.KEYCODE_2 to 0x1Fu,
        KeyEvent.KEYCODE_3 to 0x20u,
        KeyEvent.KEYCODE_4 to 0x21u,
        KeyEvent.KEYCODE_5 to 0x22u,
        KeyEvent.KEYCODE_6 to 0x23u,
        KeyEvent.KEYCODE_7 to 0x24u,
        KeyEvent.KEYCODE_8 to 0x25u,
        KeyEvent.KEYCODE_9 to 0x26u,
        KeyEvent.KEYCODE_0 to 0x27u,

        // Core control & whitespace keys
        KeyEvent.KEYCODE_ENTER to 0x28u,
        KeyEvent.KEYCODE_ESCAPE to 0x29u,
        KeyEvent.KEYCODE_DEL to 0x2Au,          // Backspace
        KeyEvent.KEYCODE_TAB to 0x2Bu,
        KeyEvent.KEYCODE_SPACE to 0x2Cu,

        // Punctuation (US QWERTY physical positions)
        KeyEvent.KEYCODE_MINUS to 0x2Du,
        KeyEvent.KEYCODE_EQUALS to 0x2Eu,
        KeyEvent.KEYCODE_LEFT_BRACKET to 0x2Fu,
        KeyEvent.KEYCODE_RIGHT_BRACKET to 0x30u,
        KeyEvent.KEYCODE_BACKSLASH to 0x31u,
        KeyEvent.KEYCODE_SEMICOLON to 0x33u,
        KeyEvent.KEYCODE_APOSTROPHE to 0x34u,
        KeyEvent.KEYCODE_GRAVE to 0x35u,
        KeyEvent.KEYCODE_COMMA to 0x36u,
        KeyEvent.KEYCODE_PERIOD to 0x37u,
        KeyEvent.KEYCODE_SLASH to 0x38u,
        KeyEvent.KEYCODE_CAPS_LOCK to 0x39u,

        // Function keys F1-F12 (USB HID 0x3A..0x45)
        KeyEvent.KEYCODE_F1 to 0x3Au,
        KeyEvent.KEYCODE_F2 to 0x3Bu,
        KeyEvent.KEYCODE_F3 to 0x3Cu,
        KeyEvent.KEYCODE_F4 to 0x3Du,
        KeyEvent.KEYCODE_F5 to 0x3Eu,
        KeyEvent.KEYCODE_F6 to 0x3Fu,
        KeyEvent.KEYCODE_F7 to 0x40u,
        KeyEvent.KEYCODE_F8 to 0x41u,
        KeyEvent.KEYCODE_F9 to 0x42u,
        KeyEvent.KEYCODE_F10 to 0x43u,
        KeyEvent.KEYCODE_F11 to 0x44u,
        KeyEvent.KEYCODE_F12 to 0x45u,

        // Navigation cluster
        KeyEvent.KEYCODE_SYSRQ to 0x46u,        // Print Screen
        KeyEvent.KEYCODE_SCROLL_LOCK to 0x47u,
        KeyEvent.KEYCODE_BREAK to 0x48u,        // Pause
        KeyEvent.KEYCODE_INSERT to 0x49u,
        KeyEvent.KEYCODE_MOVE_HOME to 0x4Au,
        KeyEvent.KEYCODE_PAGE_UP to 0x4Bu,
        KeyEvent.KEYCODE_FORWARD_DEL to 0x4Cu,  // Delete
        KeyEvent.KEYCODE_MOVE_END to 0x4Du,
        KeyEvent.KEYCODE_PAGE_DOWN to 0x4Eu,
        KeyEvent.KEYCODE_DPAD_RIGHT to 0x4Fu,
        KeyEvent.KEYCODE_DPAD_LEFT to 0x50u,
        KeyEvent.KEYCODE_DPAD_DOWN to 0x51u,
        KeyEvent.KEYCODE_DPAD_UP to 0x52u,

        // Numpad
        KeyEvent.KEYCODE_NUM_LOCK to 0x53u,
        KeyEvent.KEYCODE_NUMPAD_DIVIDE to 0x54u,
        KeyEvent.KEYCODE_NUMPAD_MULTIPLY to 0x55u,
        KeyEvent.KEYCODE_NUMPAD_SUBTRACT to 0x56u,
        KeyEvent.KEYCODE_NUMPAD_ADD to 0x57u,
        KeyEvent.KEYCODE_NUMPAD_ENTER to 0x58u,
        KeyEvent.KEYCODE_NUMPAD_1 to 0x59u,
        KeyEvent.KEYCODE_NUMPAD_2 to 0x5Au,
        KeyEvent.KEYCODE_NUMPAD_3 to 0x5Bu,
        KeyEvent.KEYCODE_NUMPAD_4 to 0x5Cu,
        KeyEvent.KEYCODE_NUMPAD_5 to 0x5Du,
        KeyEvent.KEYCODE_NUMPAD_6 to 0x5Eu,
        KeyEvent.KEYCODE_NUMPAD_7 to 0x5Fu,
        KeyEvent.KEYCODE_NUMPAD_8 to 0x60u,
        KeyEvent.KEYCODE_NUMPAD_9 to 0x61u,
        KeyEvent.KEYCODE_NUMPAD_0 to 0x62u,
        KeyEvent.KEYCODE_NUMPAD_DOT to 0x63u,

        // Modifiers
        KeyEvent.KEYCODE_CTRL_LEFT to HID_LEFT_CTRL,
        KeyEvent.KEYCODE_SHIFT_LEFT to HID_LEFT_SHIFT,
        KeyEvent.KEYCODE_ALT_LEFT to HID_LEFT_ALT,
        KeyEvent.KEYCODE_META_LEFT to HID_LEFT_META,
        KeyEvent.KEYCODE_CTRL_RIGHT to HID_RIGHT_CTRL,
        KeyEvent.KEYCODE_SHIFT_RIGHT to HID_RIGHT_SHIFT,
        KeyEvent.KEYCODE_ALT_RIGHT to HID_RIGHT_ALT,
        KeyEvent.KEYCODE_META_RIGHT to HID_RIGHT_META,
    )

    /** Map an Android `KeyEvent.KEYCODE_*` constant to USB HID Usage Page 0x07, or `null` if unmapped. */
    fun fromAndroidKeyCode(keyCode: Int): UShort? = KEYCODE_TO_HID[keyCode]

    /**
     * Map a printable US-QWERTY ASCII character (plus `\n`, `\t`) to `(hidUsage, shiftRequired)`.
     * Returns `null` for non-ASCII characters (callers should route those via clipboard sync).
     */
    fun fromAsciiChar(ch: Char): Pair<UShort, Boolean>? = when (ch) {
        in 'a'..'z' -> ((0x04 + (ch - 'a')).toUShort()) to false
        in 'A'..'Z' -> ((0x04 + (ch - 'A')).toUShort()) to true
        in '1'..'9' -> ((0x1E + (ch - '1')).toUShort()) to false
        '0' -> 0x27u.toUShort() to false
        '\n', '\r' -> 0x28u.toUShort() to false
        '\t' -> 0x2Bu.toUShort() to false
        ' ' -> 0x2Cu.toUShort() to false
        '-' -> 0x2Du.toUShort() to false
        '_' -> 0x2Du.toUShort() to true
        '=' -> 0x2Eu.toUShort() to false
        '+' -> 0x2Eu.toUShort() to true
        '[' -> 0x2Fu.toUShort() to false
        '{' -> 0x2Fu.toUShort() to true
        ']' -> 0x30u.toUShort() to false
        '}' -> 0x30u.toUShort() to true
        '\\' -> 0x31u.toUShort() to false
        '|' -> 0x31u.toUShort() to true
        ';' -> 0x33u.toUShort() to false
        ':' -> 0x33u.toUShort() to true
        '\'' -> 0x34u.toUShort() to false
        '"' -> 0x34u.toUShort() to true
        '`' -> 0x35u.toUShort() to false
        '~' -> 0x35u.toUShort() to true
        ',' -> 0x36u.toUShort() to false
        '<' -> 0x36u.toUShort() to true
        '.' -> 0x37u.toUShort() to false
        '>' -> 0x37u.toUShort() to true
        '/' -> 0x38u.toUShort() to false
        '?' -> 0x38u.toUShort() to true
        '!' -> 0x1Eu.toUShort() to true
        '@' -> 0x1Fu.toUShort() to true
        '#' -> 0x20u.toUShort() to true
        '$' -> 0x21u.toUShort() to true
        '%' -> 0x22u.toUShort() to true
        '^' -> 0x23u.toUShort() to true
        '&' -> 0x24u.toUShort() to true
        '*' -> 0x25u.toUShort() to true
        '(' -> 0x26u.toUShort() to true
        ')' -> 0x27u.toUShort() to true
        else -> null
    }
}
