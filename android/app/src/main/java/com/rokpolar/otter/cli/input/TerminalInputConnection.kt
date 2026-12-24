package com.rokpolar.otter.cli.input

import android.os.Build
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.TextAttribute
import androidx.annotation.RequiresApi

/**
 * 가상 키보드와의 연결.
 *
 * 키보드에는 조합 중인 글자만 보여 주고 확정한 글자는 잊는다. 터미널에 이미 보낸 글자는 고칠 수 없는데, 남겨 두면
 * 키보드가 앞 단어를 다시 조합하려 든다. 커서 이동도 알리지 않는다. 키보드의 예상과 달라 조합을 끊기 때문이다.
 */
class TerminalInputConnection(
    view: View,
    private val composer: ImeComposer,
    private val requestPaste: () -> Unit,
) : BaseInputConnection(view, true) {
    override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
        super.setComposingText(text, newCursorPosition)
        composer.setComposing(text.toString())
        return true
    }

    override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
        composer.commit(text.toString())
        editable?.clear()
        return true
    }

    override fun finishComposingText(): Boolean {
        composer.finish()
        editable?.clear()
        return true
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        composer.deleteSurrounding(beforeLength, afterLength)
        return true
    }

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
        deleteSurroundingText(beforeLength, afterLength)

    /** 안드로이드 14부터 Gboard는 이미 확정한 글자를 고칠 때 이 함수를 부른다. */
    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    override fun replaceText(
        start: Int,
        end: Int,
        text: CharSequence,
        newCursorPosition: Int,
        textAttribute: TextAttribute?,
    ): Boolean = composer.replace(end - start, text.toString()).also { editable?.clear() }

    override fun setComposingRegion(start: Int, end: Int): Boolean = true

    override fun performEditorAction(actionCode: Int): Boolean {
        composer.commit("\n")
        editable?.clear()
        return true
    }

    override fun performContextMenuAction(id: Int): Boolean {
        if (id != android.R.id.paste && id != android.R.id.pasteAsPlainText) return false
        requestPaste()
        return true
    }
}
