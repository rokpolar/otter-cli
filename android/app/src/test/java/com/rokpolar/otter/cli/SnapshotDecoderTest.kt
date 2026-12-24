package com.rokpolar.otter.cli

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** Rust의 `tests/wire.rs`가 만든 기준값을 읽는다. 8×2칸에 `A b 한 é 🦦 / ok`. */
class SnapshotDecoderTest {
    private val golden = File(System.getProperty("otter.goldenSnapshot")!!).readBytes()
    private val snapshot = SnapshotDecoder.decode(golden)
    private val screen = snapshot.screen

    @Test
    fun header() {
        assertEquals(0x0102030405060708L, snapshot.generation)
        assertEquals(Phase.READY, snapshot.phase)
        assertEquals(CloseCause.NONE, snapshot.cause)
        assertEquals("web-서울", snapshot.hostname)
        assertEquals("", snapshot.detail)
        assertTrue(snapshot.isCustomLogin)
        assertFalse(snapshot.isUnauthenticatedShell)
        assertEquals(listOf(8, 2), listOf(screen.cols, screen.rows))
        assertEquals(listOf(1, 2), listOf(screen.cursorRow, screen.cursorCol))
        assertTrue(screen.isCursorVisible)
        assertEquals(0, screen.scrollback)
    }

    @Test
    fun texts() {
        val texts = (0 until 16).map(screen::text)
        assertEquals(listOf("A", "b", "한", "", "e\u0301", "🦦", "", ""), texts.take(8))
        assertEquals(listOf("o", "k", "", "", "", "", "", ""), texts.drop(8))
        // 결합 문자가 있는 셀만 문자열을 따로 갖는다.
        assertEquals(setOf(4), screen.clusters.keys)
    }

    @Test
    fun colorsAndAttributes() {
        assertEquals(0x01000001, screen.fg[0])
        assertEquals(0, screen.bg[0])
        assertEquals(Attr.BOLD, screen.attributes[0].toInt())
        assertEquals(0x02102030, screen.fg[1])
        assertEquals(0x010000C8, screen.bg[1])
        assertEquals(Attr.ITALIC or Attr.UNDERLINE, screen.attributes[1].toInt())
        assertEquals(0, screen.fg[2])
        assertEquals(Attr.DIM or Attr.INVERSE or Attr.WIDE, screen.attributes[2].toInt())
        // 두 칸짜리 글자의 뒤 칸도 같은 색으로 칠한다.
        assertEquals(Attr.DIM or Attr.INVERSE, screen.attributes[3].toInt())
        assertTrue(screen.has(5, Attr.WIDE))
        assertEquals(0, screen.attributes[8].toInt())
    }

    @Test
    fun damagedInputIsRejected() {
        assertThrows(IllegalArgumentException::class.java) {
            SnapshotDecoder.decode(golden.copyOf().also { it[0] = 2 })
        }
        assertThrows(IllegalArgumentException::class.java) { SnapshotDecoder.decode(golden + 0) }
        assertThrows(RuntimeException::class.java) {
            SnapshotDecoder.decode(golden.copyOf(golden.size - 1))
        }
    }
}
