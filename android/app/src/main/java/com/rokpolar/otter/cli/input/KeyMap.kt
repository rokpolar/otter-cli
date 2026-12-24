package com.rokpolar.otter.cli.input

import android.view.KeyCharacterMap
import android.view.KeyEvent
import com.rokpolar.otter.cli.Keys
import com.rokpolar.otter.cli.Mods

/** 서버로 보낼 키 하나. */
data class KeyStroke(val key: Int, val modifiers: Int)

/** 물리 키보드와 IME가 보낸 안드로이드 키 이벤트를 해석한다. */
object KeyMap {
    private const val CHORD_META = KeyEvent.META_CTRL_MASK or KeyEvent.META_ALT_MASK

    /** 리눅스 `KEY_ESC`. */
    private const val SCAN_ESC = 1

    /**
     * 레노버 태블릿은 물리 키보드의 `ESC`를 뒤로 가기로 바꿔 보낸다. 스캔 코드는 그대로라서 진짜 뒤로 가기와
     * 구분할 수 있다.
     */
    fun isRemappedEscape(keyCode: Int, scanCode: Int): Boolean =
        keyCode == KeyEvent.KEYCODE_BACK && scanCode == SCAN_ESC

    /**
     * 터미널이 처리할 키가 아니면 `null`. [charFor]는 메타 상태를 받아 그 키의 문자를 돌려준다
     * ([KeyEvent.getUnicodeChar]).
     */
    fun stroke(keyCode: Int, metaState: Int, charFor: (Int) -> Int): KeyStroke? {
        // 윈도우 키(Cmd) 조합은 시스템 단축키다.
        if (metaState and KeyEvent.META_META_ON != 0) return null
        val modifiers = modifiers(metaState)
        special(keyCode)?.let { return KeyStroke(it, modifiers) }
        // Ctrl이나 Alt를 누른 채로는 문자가 없다고 나오므로, 떼었을 때의 문자를 묻고 조합은 Rust가 만든다.
        val char = charFor(metaState and CHORD_META.inv())
        if (char == 0) return null
        return KeyStroke(char and KeyCharacterMap.COMBINING_ACCENT_MASK, modifiers)
    }

    private fun modifiers(metaState: Int): Int =
        (if (metaState and KeyEvent.META_SHIFT_ON != 0) Mods.SHIFT else 0) or
            (if (metaState and KeyEvent.META_ALT_ON != 0) Mods.ALT else 0) or
            (if (metaState and KeyEvent.META_CTRL_ON != 0) Mods.CTRL else 0)

    private fun special(keyCode: Int): Int? =
        when (keyCode) {
            KeyEvent.KEYCODE_ENTER,
            KeyEvent.KEYCODE_NUMPAD_ENTER -> Keys.ENTER
            KeyEvent.KEYCODE_TAB -> Keys.TAB
            KeyEvent.KEYCODE_DEL -> Keys.BACKSPACE
            KeyEvent.KEYCODE_ESCAPE -> Keys.ESC
            KeyEvent.KEYCODE_DPAD_UP -> Keys.UP
            KeyEvent.KEYCODE_DPAD_DOWN -> Keys.DOWN
            KeyEvent.KEYCODE_DPAD_LEFT -> Keys.LEFT
            KeyEvent.KEYCODE_DPAD_RIGHT -> Keys.RIGHT
            KeyEvent.KEYCODE_MOVE_HOME -> Keys.HOME
            KeyEvent.KEYCODE_MOVE_END -> Keys.END
            KeyEvent.KEYCODE_PAGE_UP -> Keys.PAGE_UP
            KeyEvent.KEYCODE_PAGE_DOWN -> Keys.PAGE_DOWN
            KeyEvent.KEYCODE_INSERT -> Keys.INSERT
            KeyEvent.KEYCODE_FORWARD_DEL -> Keys.DELETE
            in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 ->
                Keys.function(keyCode - KeyEvent.KEYCODE_F1 + 1)
            else -> null
        }
}
