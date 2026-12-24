package com.rokpolar.otter.cli.input

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PasteTextTest {
    @Test
    fun anyLineBreakNeedsConfirmation() {
        assertFalse(PasteText("ls -l").needsConfirmation)
        assertTrue(PasteText("reboot\n").needsConfirmation)
        assertTrue(PasteText("a\rb").needsConfirmation)
    }

    @Test
    fun countsLinesWithoutTheTrailingBreak() {
        assertEquals(1, PasteText("a\n").lineCount)
        assertEquals(3, PasteText("a\r\nb\nc").lineCount)
    }

    @Test
    fun previewIsShort() {
        assertEquals("a\nb", PasteText("a\nb").preview())
        val long = PasteText(List(100) { "x".repeat(500) }.joinToString("\n")).preview()
        assertEquals(9, long.lines().size)
        assertTrue(long.endsWith("…"))
        assertEquals(80, long.lines().first().length)
    }
}
