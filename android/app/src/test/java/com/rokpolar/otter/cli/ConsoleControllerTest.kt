package com.rokpolar.otter.cli

import com.rokpolar.otter.cli.terminal.GridSize
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class ConsoleControllerTest {
    /** 세션 스레드가 보낸 일을 테스트 스레드에서 차례로 실행한다. 테스트 스레드가 UI 스레드 역할이다. */
    private class TestExecutor : Executor {
        private val tasks = LinkedBlockingQueue<Runnable>()

        override fun execute(task: Runnable) = tasks.put(task)

        fun runUntil(what: String, condition: () -> Boolean) {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            while (!condition()) {
                val left = deadline - System.nanoTime()
                if (left <= 0) fail("timed out: $what")
                tasks.poll(minOf(left, 20_000_000), TimeUnit.NANOSECONDS)?.run()
            }
        }
    }

    /** 액세서리처럼 [release]하기 전에는 닫기가 끝나지 않는 세션. */
    private class FakeApi : SessionApi {
        class Fake {
            var phase = Phase.CONNECTING
            var cause = CloseCause.NONE
            var closeReason = 0
            var generation = 0L
            var isDestroyed = false
            val sizes = mutableListOf<GridSize>()
            val texts = mutableListOf<String>()
        }

        private val lock = Object()
        val sessions = mutableListOf<Fake>()

        fun open(size: GridSize): Long =
            synchronized(lock) {
                sessions += Fake().also { it.sizes += size }
                sessions.size.toLong()
            }

        fun update(number: Int, change: Fake.() -> Unit) =
            synchronized(lock) {
                sessions[number - 1].run {
                    change()
                    generation++
                }
                lock.notifyAll()
            }

        fun <T> read(number: Int, get: Fake.() -> T): T =
            synchronized(lock) { sessions[number - 1].get() }

        val count: Int
            get() = synchronized(lock) { sessions.size }

        fun ready(number: Int) = update(number) { phase = Phase.READY }

        fun release(number: Int) = update(number) { phase = Phase.CLOSED }

        override fun connectAccessoryFd(fd: Int, cols: Int, rows: Int) = error("unused")

        override fun connectTcp(host: String, port: Int, cols: Int, rows: Int) = error("unused")

        override fun snapshot(handle: Long): ByteArray =
            read(handle.toInt()) {
                val hostname = if (phase == Phase.READY) "web$handle".toByteArray() else ByteArray(0)
                ByteBuffer.allocate(32 + hostname.size)
                    .order(ByteOrder.LITTLE_ENDIAN)
                    .put(byteArrayOf(1, phase.ordinal.toByte(), cause.ordinal.toByte()))
                    .put(byteArrayOf(closeReason.toByte(), 1, 1))
                    .putShort(0)
                    .putShort(0)
                    .putShort(1)
                    .putShort(1)
                    .putInt(0)
                    .putLong(generation)
                    .putShort(hostname.size.toShort())
                    .put(hostname)
                    .putShort(0)
                    .put(byteArrayOf(0, 0))
                    .array()
            }

        override fun waitUpdate(handle: Long, seen: Long, timeoutMillis: Int): Long =
            synchronized(lock) {
                val session = sessions[handle.toInt() - 1]
                while (session.generation == seen) lock.wait(10_000)
                session.generation
            }

        override fun sendText(handle: Long, text: String): Int {
            update(handle.toInt()) { texts += text }
            return 0
        }

        override fun sendKey(handle: Long, key: Int, modifiers: Int) = 0

        override fun paste(handle: Long, text: String) = sendText(handle, text)

        override fun resize(handle: Long, cols: Int, rows: Int) {
            if (handle != 0L) update(handle.toInt()) { sizes += GridSize(cols, rows) }
        }

        override fun scrollTo(handle: Long, lines: Int) = 0

        override fun close(handle: Long) {
            if (handle == 0L) return
            update(handle.toInt()) {
                if (phase != Phase.CLOSED) phase = Phase.CLOSING
                cause = CloseCause.LOCAL
            }
        }

        override fun destroy(handle: Long) = update(handle.toInt()) { isDestroyed = true }
    }

    private val main = TestExecutor()
    private val api = FakeApi()
    private val controller = ConsoleController(api, main)
    private val states = mutableListOf<ConsoleState>()

    init {
        controller.listener =
            object : ConsoleController.Listener {
                override fun onStateChanged(state: ConsoleState) {
                    states += state
                }

                override fun onScreenChanged(screen: Screen) {}
            }
    }

    private val accessory = Target(isAccessory = true, open = api::open)
    private val tcp = Target(isAccessory = false, open = api::open)

    private fun ready(number: Int) =
        ConsoleState.Ready("web$number", isUnauthenticatedShell = true, isCustomLogin = false)

    private fun connect(target: Target, number: Int) {
        controller.connect(target)
        main.runUntil("opened") { api.count == number }
        api.ready(number)
        main.runUntil("ready") { controller.state == ready(number) }
    }

    private fun expectDestroyed(number: Int) =
        main.runUntil("destroyed") { api.read(number) { isDestroyed } }

    private fun closed(cause: CloseCause, reason: Int, isAccessory: Boolean) =
        ConsoleState.Waiting(Ended(Ended.Reason.Closed(cause, reason, ""), isAccessory))

    @Test
    fun connectsAndSendsInput() {
        connect(tcp, 1)
        assertEquals(SendStatus.SENT, controller.sendText("한"))
        assertEquals(listOf("한"), api.read(1) { texts.toList() })
        assertEquals(listOf(ConsoleState.Waiting(), ConsoleState.Connecting, ready(1)), states)
    }

    @Test
    fun unpluggingReturnsToTheWaitingScreenImmediately() {
        connect(accessory, 1)
        controller.onAccessoryDetached()
        assertEquals(ConsoleState.Waiting(), controller.state)
        assertEquals(Phase.CLOSING, api.read(1) { phase })
        assertEquals(SendStatus.CLOSED, controller.sendText("x"))
        api.release(1)
        expectDestroyed(1)
        assertEquals(ConsoleState.Waiting(), controller.state)
    }

    /** 액세서리는 이전 fd가 모두 닫히기 전에는 다시 열 수 없다. */
    @Test
    fun replugWaitsForThePreviousSession() {
        connect(accessory, 1)
        controller.onAccessoryDetached()
        controller.connect(accessory)
        assertEquals(ConsoleState.Connecting, controller.state)
        Thread.sleep(50)
        assertEquals(1, api.count)
        api.release(1)
        main.runUntil("reopened") { api.count == 2 }
        assertTrue(api.read(1) { isDestroyed })
        api.ready(2)
        main.runUntil("ready") { controller.state == ready(2) }
    }

    @Test
    fun unpluggingCancelsAQueuedAccessory() {
        connect(accessory, 1)
        controller.onAccessoryDetached()
        controller.connect(accessory)
        controller.onAccessoryDetached()
        assertEquals(ConsoleState.Waiting(), controller.state)
        api.release(1)
        expectDestroyed(1)
        Thread.sleep(50)
        assertEquals(1, api.count)
    }

    @Test
    fun unpluggingDoesNotEndATcpSession() {
        connect(tcp, 1)
        controller.onAccessoryDetached()
        assertEquals(ready(1), controller.state)
    }

    @Test
    fun serverSideEndIsExplained() {
        connect(accessory, 1)
        api.update(1) {
            phase = Phase.CLOSING
            cause = CloseCause.SERVER
            closeReason = 1
        }
        val expected = closed(CloseCause.SERVER, 1, isAccessory = true)
        main.runUntil("ended") { controller.state == expected }
        api.release(1)
        expectDestroyed(1)
        assertEquals(expected, controller.state)
    }

    /** 앱이 뒤에 있어 화면이 없어도 상태는 전해지고, 한도를 넘긴 연결은 이유와 함께 끝난다. */
    @Test
    fun backgroundLimitEndsTheSessionWithItsOwnReason() {
        val observed = mutableListOf<Pair<ConsoleState, Boolean>>()
        controller.listener = null
        controller.observer = { state, isAccessory -> observed += state to isAccessory }
        connect(accessory, 1)
        controller.endInBackground()
        val ended = ConsoleState.Waiting(Ended(Ended.Reason.LeftInBackground, true))
        assertEquals(
            listOf(ConsoleState.Connecting to true, ready(1) to true, ended to true),
            observed,
        )
        api.release(1)
        expectDestroyed(1)
        assertEquals(ended, controller.state)
    }

    @Test
    fun openFailureIsExplained() {
        controller.connect(Target(isAccessory = false) { throw IOException("refused") })
        val expected = ConsoleState.Waiting(Ended(Ended.Reason.OpenFailed("refused"), false))
        main.runUntil("failed") { controller.state == expected }
        connect(tcp, 1)
    }

    /** 연결을 여는 동안 취소하고 크기를 바꾸는 경우. */
    @Test
    fun changesMadeWhileOpeningAreApplied() {
        val gate = CountDownLatch(1)
        val slow =
            Target(isAccessory = false) { size ->
                gate.await(10, TimeUnit.SECONDS)
                api.open(size)
            }
        controller.resize(GridSize(100, 30))
        controller.connect(slow)
        controller.resize(GridSize(100, 15))
        controller.disconnect()
        assertEquals(closed(CloseCause.LOCAL, 0, isAccessory = false), controller.state)
        gate.countDown()
        main.runUntil("closing") { api.count == 1 && api.read(1) { phase } == Phase.CLOSING }
        assertEquals(GridSize(100, 15), api.read(1) { sizes.last() })
        api.release(1)
        expectDestroyed(1)
    }

    @Test
    fun theLastSizeIsUsedForTheNextConnection() {
        controller.resize(GridSize(120, 40))
        connect(tcp, 1)
        controller.resize(GridSize(120, 20))
        controller.resize(GridSize(120, 20))
        assertEquals(
            listOf(GridSize(120, 40), GridSize(120, 20)),
            api.read(1) { sizes.toList() },
        )
    }
}
