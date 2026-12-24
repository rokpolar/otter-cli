package com.rokpolar.otter.cli.terminal

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GridSizeTest {
    @Test
    fun countsOnlyWholeCells() {
        assertEquals(GridSize(80, 24), GridSize.fitting(800, 480, 10f, 20f))
        assertEquals(GridSize(79, 23), GridSize.fitting(799, 479, 10f, 20f))
        assertEquals(GridSize(80, 24), GridSize.fitting(809, 499, 10f, 20f))
    }

    @Test
    fun keyboardReducesOnlyRows() {
        assertEquals(GridSize(80, 12), GridSize.fitting(800, 250, 10f, 20f))
    }

    @Test
    fun fractionalWidthsDoNotLoseTheLastColumn() {
        for (cols in 1..400) {
            val cell = 10.803711f
            val width = kotlin.math.ceil(cols * cell).toInt()
            assertEquals(cols, GridSize.fitting(width, 100, cell, 20f)?.cols)
        }
        assertEquals(3, GridSize.fitting(1, 1, 1 / 3f, 1f)?.cols)
    }

    @Test
    fun nothingFits() {
        assertNull(GridSize.fitting(0, 0, 10f, 20f))
        assertNull(GridSize.fitting(800, 19, 10f, 20f))
        assertNull(GridSize.fitting(800, 480, 0f, 0f))
    }
}
