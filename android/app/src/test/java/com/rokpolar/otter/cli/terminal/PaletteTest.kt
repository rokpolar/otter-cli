package com.rokpolar.otter.cli.terminal

import org.junit.Assert.assertEquals
import org.junit.Test

class PaletteTest {
    private fun hex(color: Int) = "%08X".format(color)

    @Test
    fun xtermCubeAndGrays() {
        assertEquals("FF000000", hex(Palette.indexed(16)))
        assertEquals("FF5F87AF", hex(Palette.indexed(67)))
        assertEquals("FFFF0000", hex(Palette.indexed(196)))
        assertEquals("FFFFFFFF", hex(Palette.indexed(231)))
        assertEquals("FF080808", hex(Palette.indexed(232)))
        assertEquals("FFEEEEEE", hex(Palette.indexed(255)))
    }

    @Test
    fun resolvesEveryKindOfColor() {
        assertEquals(Palette.FOREGROUND, Palette.resolve(0, Palette.FOREGROUND))
        assertEquals(Palette.indexed(200), Palette.resolve(0x010000C8, 0))
        assertEquals("FF102030", hex(Palette.resolve(0x02102030, 0)))
    }

    @Test
    fun dimMovesTowardTheBackground() {
        assertEquals("FF999999", hex(Palette.dim(0xFFFFFFFF.toInt(), 0xFF000000.toInt())))
        assertEquals("FF666666", hex(Palette.dim(0xFF000000.toInt(), 0xFFFFFFFF.toInt())))
    }
}
