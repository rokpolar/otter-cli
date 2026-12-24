package com.rokpolar.otter.cli.input

import com.rokpolar.otter.cli.Mods
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ModifierLatchTest {
    private var changes = 0
    private val latch = ModifierLatch { changes++ }

    @Test
    fun tapsCycleThroughOnceLockedOff() {
        val states = List(4) { latch.tapCtrl().let { latch.ctrl } }
        assertEquals(
            listOf(LatchState.ONCE, LatchState.LOCKED, LatchState.OFF, LatchState.ONCE),
            states,
        )
        assertEquals(LatchState.OFF, latch.alt)
        assertEquals(4, changes)
    }

    @Test
    fun onceAppliesToASingleKey() {
        latch.tapCtrl()
        assertTrue(latch.isActive)
        assertEquals(Mods.CTRL, latch.consume())
        assertEquals(Mods.NONE, latch.consume())
        assertFalse(latch.isActive)
    }

    @Test
    fun lockedStaysUntilTappedAgain() {
        repeat(2) { latch.tapAlt() }
        repeat(3) { assertEquals(Mods.ALT, latch.consume()) }
        latch.tapAlt()
        assertEquals(Mods.NONE, latch.consume())
    }

    @Test
    fun onceAndLockedCombine() {
        latch.tapCtrl()
        repeat(2) { latch.tapAlt() }
        assertEquals(Mods.CTRL or Mods.ALT, latch.consume())
        assertEquals(Mods.ALT, latch.consume())
    }

    @Test
    fun consumingNothingIsNotAChange() {
        latch.consume()
        assertEquals(0, changes)
        latch.tapCtrl()
        latch.reset()
        assertFalse(latch.isActive)
        assertEquals(2, changes)
    }
}
