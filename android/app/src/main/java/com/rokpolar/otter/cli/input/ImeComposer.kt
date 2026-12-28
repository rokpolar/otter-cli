package com.rokpolar.otter.cli.input

/**
 * IME의 조합과 확정을 터미널 입력으로 바꾼다.
 *
 * 한글처럼 아직 바뀔 수 있는 글자는 [pending]에 두고 화면에만 보여 준다. 영문은 다르다. 키보드에 따라 단어가
 * 끝날 때까지 영문도 "조합 중"이라고 하는데, 그대로 기다리면 `vim`의 명령이나 자동 완성이 듣지 않는다. 그래서
 * 앞쪽의 ASCII는 바로 보내고, 키보드가 나중에 고치면 달라진 만큼 지우고 다시 보낸다.
 */
class ImeComposer(private val output: Output) {
    interface Output {
        /** 보조 키바의 `CTRL`이나 `ALT`가 켜져 있는지. */
        val hasModifiers: Boolean

        fun text(text: String)

        /** 켜진 수정자와 함께 문자 하나를 보낸다. */
        fun chord(codePoint: Int)

        fun backspace(count: Int)

        fun delete(count: Int)

        fun enter()

        /** 여러 줄이라 확인이 필요할 수 있는 입력. */
        fun paste(text: String)

        fun pendingChanged()

        /** 키보드가 기억하는 조합 상태를 지우게 한다. */
        fun resetKeyboard()
    }

    /** 조합 중이라 아직 보내지 않은 글자. */
    var pending = ""
        private set(value) {
            if (field == value) return
            field = value
            output.pendingChanged()
        }

    /** 조합 중인 글자 가운데 이미 보낸 앞부분. 항상 ASCII다. */
    private var sent = ""

    /** 마지막으로 확정해 보낸 글자. 그 뒤에 다른 입력이 없을 때만 남아 있다. */
    private var committed = ""

    fun setComposing(text: String) {
        if (output.hasModifiers && text.isNotEmpty()) return sendChord(text)
        if (text.isNotEmpty()) committed = ""
        val split = text.indexOfFirst { it !in ' '..'~' }.let { if (it < 0) text.length else it }
        replaceSent(text.take(split))
        pending = text.drop(split)
    }

    fun commit(text: String) {
        if (output.hasModifiers && text.isNotEmpty()) return sendChord(text)
        val line = text.removeSuffix("\n")
        when {
            // 조합하던 글자를 남긴 채 줄바꿈만 온 것은 지우라는 뜻이 아니다.
            text == "\n" -> {
                finish()
                output.enter()
            }
            '\n' !in line && (line == text || line == sent + pending) -> {
                replaceSent(line)
                clear()
                if (line != text) output.enter() else committed = text
            }
            // 키보드의 클립보드 버튼은 붙여넣기도 확정으로 보낸다.
            else -> {
                replaceSent("")
                clear()
                output.paste(text)
            }
        }
    }

    /**
     * 확정한 글자의 마지막 [length]자를 [text]로 고친다. 터미널에서는 커서 바로 앞만 고칠 수 있으므로 방금 확정한
     * 것이 아니면 하지 않고 `false`를 돌려준다.
     */
    fun replace(length: Int, text: String): Boolean {
        val old = committed
        if (old.isEmpty() || old.length != length) return false
        committed = ""
        if (old == " " && text == ". ") {
            // 스페이스를 두 번 치면 마침표로 바꾸는 기능이다. 터미널에서는 친 그대로 공백 두 개여야 한다.
            output.text(" ")
        } else {
            output.backspace(old.codePointCount(0, old.length))
            output.text(text)
        }
        return true
    }

    /** 조합 중인 글자를 그대로 확정한다. */
    fun finish() {
        val rest = pending
        clear()
        if (rest.isNotEmpty()) output.text(rest)
    }

    /** 다른 키를 보내기 전에 부른다. 조합하던 글자가 먼저 나가야 순서가 맞는다. */
    fun flush() {
        committed = ""
        if (sent.isEmpty() && pending.isEmpty()) return
        finish()
        output.resetKeyboard()
    }

    fun deleteSurrounding(before: Int, after: Int) {
        // 이미 보낸 글자가 지워지므로 더는 고칠 수 없다.
        sent = ""
        committed = ""
        if (before > 0) output.backspace(before.coerceAtMost(MAX_DELETE))
        if (after > 0) output.delete(after.coerceAtMost(MAX_DELETE))
    }

    private fun sendChord(text: String) {
        finish()
        text.codePoints().forEach { codePoint ->
            when {
                codePoint == '\n'.code -> output.enter()
                output.hasModifiers -> output.chord(codePoint)
                else -> output.text(String(Character.toChars(codePoint)))
            }
        }
        output.resetKeyboard()
    }

    /** 보낸 글자를 [text]로 고친다. [text]의 뒷부분에는 ASCII가 아닌 글자가 있어도 된다. */
    private fun replaceSent(text: String) {
        val kept = sent.commonPrefixWith(text).length
        if (kept < sent.length) output.backspace(sent.length - kept)
        if (kept < text.length) output.text(text.drop(kept))
        sent = text
    }

    private fun clear() {
        sent = ""
        pending = ""
        committed = ""
    }

    private companion object {
        /** "모두 지우기"를 `Int.MAX_VALUE`로 부르는 키보드가 있다. 그만큼 키를 보내면 화면이 멈춘다. */
        const val MAX_DELETE = 256
    }
}
