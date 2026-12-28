package com.rokpolar.otter.cli

import java.io.DataInputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test

/**
 * 개발 컴퓨터용으로 빌드한 Rust 라이브러리를 실제로 불러, 함수 이름과 인자, 문자열 변환을 확인한다.
 *
 * ```sh
 * cargo build -p otter-client-jni
 * ./gradlew :app:testDebugUnitTest -PhostJniDir=../target/debug
 * ```
 */
class NativeBridgeTest {
    /** `docs/PROTOCOL.md`의 프레임만 아는 가짜 서버. */
    private class Server : AutoCloseable {
        private val listener = ServerSocket(0, 1, InetAddress.getLoopbackAddress())
        private lateinit var socket: Socket
        val port: Int
            get() = listener.localPort

        fun accept() {
            socket = listener.accept()
            socket.soTimeout = 10_000
        }

        fun receive(): Pair<Int, ByteArray> {
            val input = DataInputStream(socket.getInputStream())
            val header = ByteArray(4).also(input::readFully)
            val length = ByteBuffer.wrap(header).order(ByteOrder.LITTLE_ENDIAN).int
            val body = ByteArray(length).also(input::readFully)
            return body[0].toInt() to body.copyOfRange(1, length)
        }

        fun send(type: Int, payload: ByteArray) {
            val frame = ByteBuffer.allocate(5 + payload.size).order(ByteOrder.LITTLE_ENDIAN)
            frame.putInt(payload.size + 1).put(type.toByte()).put(payload)
            socket.getOutputStream().write(frame.array())
        }

        override fun close() {
            if (::socket.isInitialized) socket.close()
            listener.close()
        }
    }

    @Before
    fun requireLibrary() {
        assumeTrue("-PhostJniDir가 없어 건너뜀", System.getProperty("otter.hostJni") == "true")
    }

    private fun waitFor(handle: Long, condition: (Snapshot) -> Boolean): Snapshot {
        val deadline = System.nanoTime() + 10_000_000_000
        var snapshot = SnapshotDecoder.decode(NativeBridge.snapshot(handle)!!)
        while (!condition(snapshot)) {
            assertTrue("timed out", System.nanoTime() < deadline)
            NativeBridge.waitUpdate(handle, snapshot.generation, 1000)
            snapshot = SnapshotDecoder.decode(NativeBridge.snapshot(handle)!!)
        }
        return snapshot
    }

    @Test
    fun wholeSession() {
        Server().use { server ->
            val handle = NativeBridge.connectTcp("127.0.0.1", server.port, 20, 4)
            server.accept()
            val (type, hello) = server.receive()
            assertEquals(1, type)
            assertArrayEquals(byteArrayOf(1, 0, 20, 0, 4, 0), hello.copyOf(6))
            assertEquals(SendStatus.NOT_READY, SendStatus.of(NativeBridge.sendText(handle, "x")))

            server.send(2, byteArrayOf(1, 0, 1, 4) + "web1".toByteArray())
            val ready = waitFor(handle) { it.phase == Phase.READY }
            assertEquals("web1", ready.hostname)
            assertTrue(ready.isUnauthenticatedShell)

            server.send(3, "1\r\n2\r\n3\r\n4\r\n\u001B[1;32m한🦦".toByteArray())
            val screen = waitFor(handle) { it.screen.codePoints.contains('한'.code) }.screen
            val cell = 3 * 20
            assertEquals(listOf("한", "", "🦦"), (cell..cell + 2).map(screen::text))
            assertTrue(screen.has(cell, Attr.BOLD) && screen.has(cell, Attr.WIDE))
            assertEquals(0x01000002, screen.fg[cell])

            fun expectInput(expected: String, send: () -> Int) {
                assertEquals(SendStatus.SENT, SendStatus.of(send()))
                val (dataType, data) = server.receive()
                assertEquals(3, dataType)
                assertEquals(expected, String(data))
            }
            // 이모지는 자바와 Rust의 문자열 표현이 달라 변환이 필요하다.
            expectInput("한글 🦦\u0000") { NativeBridge.sendText(handle, "한글 🦦\u0000") }
            // 짝이 없는 대리 문자는 UTF-8로 나타낼 수 없다. 예외나 중단 없이 다른 글자로 바뀌어야 한다.
            for (broken in listOf("a\uD83Db", "a\uDDA6b", "\uD83D")) {
                assertEquals(SendStatus.SENT, SendStatus.of(NativeBridge.paste(handle, broken)))
                val sent = String(server.receive().second)
                assertTrue(sent, sent.contains('\uFFFD'))
            }
            assertEquals(SendStatus.SENT, SendStatus.of(NativeBridge.sendKey(handle, 0xD800, 0)))
            assertEquals(SendStatus.SENT, SendStatus.of(NativeBridge.sendText(handle, "")))
            expectInput("\u0003") { NativeBridge.sendKey(handle, 'ㅊ'.code, Mods.CTRL) }
            expectInput("\u001B[1;5A") { NativeBridge.sendKey(handle, Keys.UP, Mods.CTRL) }
            expectInput("\u001B[24~") { NativeBridge.sendKey(handle, Keys.function(12), 0) }
            expectInput("a\rb") { NativeBridge.paste(handle, "a\nb") }
            assertEquals(
                SendStatus.TOO_LARGE,
                SendStatus.of(NativeBridge.paste(handle, "x".repeat(1024 * 1024 + 1))),
            )

            NativeBridge.resize(handle, 30, 5)
            val (resizeType, size) = server.receive()
            assertEquals(4, resizeType)
            assertArrayEquals(byteArrayOf(30, 0, 5, 0), size)
            NativeBridge.resize(handle, 20, 2)
            server.receive()
            assertTrue(NativeBridge.scrollTo(handle, 1000) in 1..4)
            assertEquals(0, NativeBridge.scrollTo(handle, 0))

            NativeBridge.close(handle)
            assertEquals(7, server.receive().first)
            assertEquals(CloseCause.LOCAL, waitFor(handle) { it.phase == Phase.CLOSED }.cause)
            NativeBridge.destroy(handle)
            assertNull(NativeBridge.snapshot(handle))
        }
    }

    @Test
    fun retiredHandlesAreHarmless() {
        for (handle in listOf(0L, -1L, 999_999L)) {
            assertNull(NativeBridge.snapshot(handle))
            assertEquals(-1L, NativeBridge.waitUpdate(handle, 0, 10_000))
            assertEquals(SendStatus.CLOSED, SendStatus.of(NativeBridge.sendText(handle, "x")))
            NativeBridge.resize(handle, 80, 24)
            assertEquals(0, NativeBridge.scrollTo(handle, 5))
            NativeBridge.close(handle)
            NativeBridge.destroy(handle)
        }
    }

    @Test
    fun failuresBecomeIoExceptions() {
        val port = Server().use { it.port }
        val refused =
            assertThrows(IOException::class.java) {
                NativeBridge.connectTcp("127.0.0.1", port, 80, 24)
            }
        assertTrue(refused.message!!.isNotEmpty())
        assertThrows(IOException::class.java) { NativeBridge.connectAccessoryFd(-1, 80, 24) }
    }
}
