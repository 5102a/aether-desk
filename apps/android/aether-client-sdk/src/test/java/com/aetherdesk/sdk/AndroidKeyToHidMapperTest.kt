package com.aetherdesk.sdk

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AndroidKeyToHidMapperTest {
    @Test
    fun mapsLettersDigitsAndControlKeysToUsbHidPage07() {
        assertEquals(0x04u.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_A))
        assertEquals(0x1Du.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_Z))
        assertEquals(0x1Eu.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_1))
        assertEquals(0x27u.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_0))
        assertEquals(0x28u.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_ENTER))
        assertEquals(0x29u.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_ESCAPE))
        assertEquals(0x2Au.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_DEL))
        assertEquals(0x2Bu.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_TAB))
        assertEquals(0x2Cu.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_SPACE))
    }

    @Test
    fun mapsModifiersFunctionKeysAndReturnsNullForUnknown() {
        assertEquals(0x3Au.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_F1))
        assertEquals(0x45u.toUShort(), AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_F12))
        assertEquals(AndroidKeyToHidMapper.HID_LEFT_CTRL, AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_CTRL_LEFT))
        assertEquals(AndroidKeyToHidMapper.HID_LEFT_META, AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_META_LEFT))
        assertNull(AndroidKeyToHidMapper.fromAndroidKeyCode(KeyEvent.KEYCODE_UNKNOWN))
    }

    @Test
    fun mapsAsciiCharactersWithShiftFlagsAndRejectsNonAscii() {
        assertEquals(0x04u.toUShort() to false, AndroidKeyToHidMapper.fromAsciiChar('a'))
        assertEquals(0x04u.toUShort() to true, AndroidKeyToHidMapper.fromAsciiChar('A'))
        assertEquals(0x1Fu.toUShort() to true, AndroidKeyToHidMapper.fromAsciiChar('@'))
        assertEquals(0x2Du.toUShort() to true, AndroidKeyToHidMapper.fromAsciiChar('_'))
        assertNull(AndroidKeyToHidMapper.fromAsciiChar('中'))
    }
}
