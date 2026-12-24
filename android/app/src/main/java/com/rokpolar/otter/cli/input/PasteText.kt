package com.rokpolar.otter.cli.input

/** 붙여넣을 내용. 줄바꿈이 있으면 셸이 바로 실행할 수 있어 확인을 받는다. */
class PasteText(val text: String) {
    /** 끝의 줄바꿈은 새 줄로 세지 않는다. */
    val lineCount: Int = text.removeSuffix("\n").lineSequence().count()

    val needsConfirmation: Boolean = text.any { it == '\n' || it == '\r' }

    fun preview(): String {
        val lines = text.lineSequence().take(MAX_LINES).map { it.take(MAX_COLUMNS) }.toList()
        val isCut = lineCount > MAX_LINES
        return lines.joinToString("\n") + if (isCut) "\n…" else ""
    }

    private companion object {
        const val MAX_LINES = 8
        const val MAX_COLUMNS = 80
    }
}
