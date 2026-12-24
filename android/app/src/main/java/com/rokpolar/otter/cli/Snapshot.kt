package com.rokpolar.otter.cli

import java.nio.ByteBuffer
import java.nio.ByteOrder

enum class Phase {
    CONNECTING,
    READY,
    CLOSING,
    CLOSED,
}

enum class CloseCause {
    NONE,
    LOCAL,
    SERVER,
    DISCONNECTED,
    PROTOCOL_ERROR,
    READY_TIMEOUT,
    TIMEOUT,
}

/** 한순간의 세션과 화면. 바뀌지 않으므로 스레드 사이에 그대로 넘긴다. */
class Snapshot(
    val generation: Long,
    val phase: Phase,
    val cause: CloseCause,
    /** [CloseCause.SERVER]일 때 서버가 보낸 이유. `docs/PROTOCOL.md`의 `CLOSE.reason`. */
    val closeReason: Int,
    /** [Phase.READY]일 때만 의미가 있다. */
    val readyFlags: Int,
    val hostname: String,
    val detail: String,
    val screen: Screen,
) {
    val isUnauthenticatedShell: Boolean
        get() = readyFlags and 0x01 != 0

    val isCustomLogin: Boolean
        get() = readyFlags and 0x02 != 0
}

/** 셀마다 객체를 만들지 않도록 값을 종류별 배열에 담는다. 셀의 위치는 `row * cols + col`. */
class Screen(
    val cols: Int,
    val rows: Int,
    val cursorRow: Int,
    val cursorCol: Int,
    val isCursorVisible: Boolean,
    /** 최신 화면에서 위로 올려 본 줄 수. */
    val scrollback: Int,
    /** 셀의 첫 글자. 빈 칸은 0. */
    val codePoints: IntArray,
    /** 결합 문자가 붙어 글자 하나로 나타낼 수 없는 셀의 전체 문자열. */
    val clusters: Map<Int, String>,
    /** `wire.rs`의 색 표기 그대로. [com.rokpolar.otter.cli.terminal.Palette]가 해석한다. */
    val fg: IntArray,
    val bg: IntArray,
    val attributes: ByteArray,
) {
    fun text(cell: Int): String =
        clusters[cell]
            ?: codePoints[cell].let { if (it == 0) "" else String(Character.toChars(it)) }

    fun has(cell: Int, attribute: Int): Boolean = attributes[cell].toInt() and attribute != 0
}

object Attr {
    const val BOLD = 1 shl 0
    const val DIM = 1 shl 1
    const val ITALIC = 1 shl 2
    const val UNDERLINE = 1 shl 3
    const val INVERSE = 1 shl 4
    const val WIDE = 1 shl 5
}

/** `crates/otter-client-jni/src/wire.rs`의 형식을 읽는다. */
object SnapshotDecoder {
    private const val VERSION = 1
    private const val COLORS = 1 shl 7

    fun decode(bytes: ByteArray): Snapshot {
        val input = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        val version = input.u8()
        require(version == VERSION) { "unsupported snapshot version $version" }
        val phase = Phase.entries[input.u8()]
        val cause = CloseCause.entries[input.u8()]
        val closeReason = input.u8()
        val readyFlags = input.u8()
        val isCursorVisible = input.u8() != 0
        val cursorRow = input.u16()
        val cursorCol = input.u16()
        val cols = input.u16()
        val rows = input.u16()
        val scrollback = input.int
        val generation = input.long
        val hostname = input.text(input.u16())
        val detail = input.text(input.u16())

        val count = cols * rows
        val codePoints = IntArray(count)
        val clusters = HashMap<Int, String>()
        val fg = IntArray(count)
        val bg = IntArray(count)
        val attributes = ByteArray(count)
        var currentFg = 0
        var currentBg = 0
        for (cell in 0 until count) {
            val flags = input.u8()
            if (flags and COLORS != 0) {
                currentFg = input.int
                currentBg = input.int
            }
            fg[cell] = currentFg
            bg[cell] = currentBg
            attributes[cell] = (flags and COLORS.inv()).toByte()
            when (val length = input.u8()) {
                0 -> {}
                1 -> codePoints[cell] = input.u8()
                else -> {
                    val text = input.text(length)
                    val first = text.codePointAt(0)
                    codePoints[cell] = first
                    if (Character.charCount(first) < text.length) clusters[cell] = text
                }
            }
        }
        require(!input.hasRemaining()) { "${input.remaining()} trailing bytes" }
        return Snapshot(
            generation,
            phase,
            cause,
            closeReason,
            readyFlags,
            hostname,
            detail,
            Screen(
                cols,
                rows,
                cursorRow,
                cursorCol,
                isCursorVisible,
                scrollback,
                codePoints,
                clusters,
                fg,
                bg,
                attributes,
            ),
        )
    }

    private fun ByteBuffer.u8(): Int = get().toInt() and 0xFF

    private fun ByteBuffer.u16(): Int = short.toInt() and 0xFFFF

    private fun ByteBuffer.text(length: Int): String {
        val text = String(array(), position(), length, Charsets.UTF_8)
        position(position() + length)
        return text
    }
}
