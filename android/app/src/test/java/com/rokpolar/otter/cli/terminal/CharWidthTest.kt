package com.rokpolar.otter.cli.terminal

import org.junit.Assert.assertEquals
import org.junit.Test

class CharWidthTest {
    @Test
    fun composingTextWidths() {
        assertEquals(2, CharWidth.of("ㅎ"))
        assertEquals(2, CharWidth.of("한"))
        assertEquals(4, CharWidth.of("한글"))
        assertEquals(3, CharWidth.of("aか"))
        assertEquals(2, CharWidth.of("\u1112\u1161\u11AB")) // 풀어 쓴 "한"
    }
}
