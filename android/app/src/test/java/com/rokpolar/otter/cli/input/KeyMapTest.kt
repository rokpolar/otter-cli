package com.rokpolar.otter.cli.input

import android.view.KeyEvent
import com.rokpolar.otter.cli.Keys
import com.rokpolar.otter.cli.Mods
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class KeyMapTest {
    private val ctrl = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
    private val alt = KeyEvent.META_ALT_ON or KeyEvent.META_ALT_LEFT_ON
    private val shift = KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON

    /** 실제 키보드처럼 Ctrl이나 Alt가 눌려 있으면 문자가 없다고 답한다. */
    private fun keyboard(plain: Char, shifted: Char): (Int) -> Int = { meta ->
        when {
            meta and (KeyEvent.META_CTRL_MASK or KeyEvent.META_ALT_MASK) != 0 -> 0
            meta and KeyEvent.META_SHIFT_ON != 0 -> shifted.code
            else -> plain.code
        }
    }

    private fun special(keyCode: Int, meta: Int = 0) = KeyMap.stroke(keyCode, meta) { 0 }

    @Test
    fun escapeRemappedToBackIsRecognizedByItsScanCode() {
        assertTrue(KeyMap.isRemappedEscape(KeyEvent.KEYCODE_BACK, 1))
        // 제스처와 화면 버튼은 0, 키보드의 뒤로 가기 키(KEY_BACK)는 158이다.
        assertFalse(KeyMap.isRemappedEscape(KeyEvent.KEYCODE_BACK, 0))
        assertFalse(KeyMap.isRemappedEscape(KeyEvent.KEYCODE_BACK, 158))
        assertFalse(KeyMap.isRemappedEscape(KeyEvent.KEYCODE_A, 1))
    }

    @Test
    fun specialKeys() {
        val expected =
            mapOf(
                KeyEvent.KEYCODE_ENTER to Keys.ENTER,
                KeyEvent.KEYCODE_NUMPAD_ENTER to Keys.ENTER,
                KeyEvent.KEYCODE_TAB to Keys.TAB,
                KeyEvent.KEYCODE_DEL to Keys.BACKSPACE,
                KeyEvent.KEYCODE_FORWARD_DEL to Keys.DELETE,
                KeyEvent.KEYCODE_ESCAPE to Keys.ESC,
                KeyEvent.KEYCODE_DPAD_UP to Keys.UP,
                KeyEvent.KEYCODE_DPAD_DOWN to Keys.DOWN,
                KeyEvent.KEYCODE_DPAD_LEFT to Keys.LEFT,
                KeyEvent.KEYCODE_DPAD_RIGHT to Keys.RIGHT,
                KeyEvent.KEYCODE_MOVE_HOME to Keys.HOME,
                KeyEvent.KEYCODE_MOVE_END to Keys.END,
                KeyEvent.KEYCODE_PAGE_UP to Keys.PAGE_UP,
                KeyEvent.KEYCODE_PAGE_DOWN to Keys.PAGE_DOWN,
                KeyEvent.KEYCODE_INSERT to Keys.INSERT,
            )
        for ((keyCode, key) in expected) {
            assertEquals(KeyStroke(key, Mods.NONE), special(keyCode))
        }
    }

    /** `input.rs`의 번호와 같은지는 값으로 확인한다. */
    @Test
    fun keyNumbersMatchTheNativeSide() {
        assertEquals(0x110000, Keys.ENTER)
        assertEquals(0x11000D, Keys.DELETE)
        assertEquals(KeyStroke(0x110101, Mods.NONE), special(KeyEvent.KEYCODE_F1))
        assertEquals(KeyStroke(0x11010C, Mods.NONE), special(KeyEvent.KEYCODE_F12))
    }

    @Test
    fun modifiersAccompanySpecialKeys() {
        assertEquals(KeyStroke(Keys.UP, Mods.CTRL), special(KeyEvent.KEYCODE_DPAD_UP, ctrl))
        assertEquals(KeyStroke(Keys.TAB, Mods.SHIFT), special(KeyEvent.KEYCODE_TAB, shift))
        assertEquals(
            KeyStroke(Keys.function(5), Mods.CTRL or Mods.ALT or Mods.SHIFT),
            special(KeyEvent.KEYCODE_F5, ctrl or alt or shift),
        )
    }

    @Test
    fun charactersWithCtrlAndAltKeepTheirLetter() {
        val c = keyboard('c', 'C')
        assertEquals(KeyStroke('c'.code, Mods.NONE), KeyMap.stroke(KeyEvent.KEYCODE_C, 0, c))
        assertEquals(KeyStroke('C'.code, Mods.SHIFT), KeyMap.stroke(KeyEvent.KEYCODE_C, shift, c))
        assertEquals(KeyStroke('c'.code, Mods.CTRL), KeyMap.stroke(KeyEvent.KEYCODE_C, ctrl, c))
        assertEquals(KeyStroke('c'.code, Mods.ALT), KeyMap.stroke(KeyEvent.KEYCODE_C, alt, c))
        // 한글 자판의 낱자는 그대로 넘기고, Rust가 같은 자리의 영문 키로 바꾼다.
        val hangul = keyboard('ㅊ', 'ㅊ')
        assertEquals(KeyStroke('ㅊ'.code, Mods.CTRL), KeyMap.stroke(KeyEvent.KEYCODE_C, ctrl, hangul))
    }

    @Test
    fun systemKeysAreLeftAlone() {
        for (keyCode in
            listOf(
                KeyEvent.KEYCODE_BACK,
                KeyEvent.KEYCODE_VOLUME_UP,
                KeyEvent.KEYCODE_CTRL_LEFT,
                KeyEvent.KEYCODE_LANGUAGE_SWITCH,
            )) {
            assertNull(special(keyCode))
        }
        val c = keyboard('c', 'C')
        assertNull(KeyMap.stroke(KeyEvent.KEYCODE_C, KeyEvent.META_META_ON, c))
    }
}
