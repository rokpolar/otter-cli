package com.rokpolar.otter.cli

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TcpAddressTest {
    @Test
    fun parsesHostAndPort() {
        assertEquals(TcpAddress("10.0.2.2", 27184), TcpAddress.parse(TcpAddress.DEFAULT))
        assertEquals(TcpAddress("localhost", 1), TcpAddress.parse(" localhost:1 "))
        assertEquals(TcpAddress("::1", 27184), TcpAddress.parse("[::1]:27184"))
    }

    @Test
    fun rejectsIncompleteAddresses() {
        for (text in listOf("", "host", "27184", ":27184", "host:", "host:0", "host:65536", "host:x")) {
            assertNull(text, TcpAddress.parse(text))
        }
    }
}
