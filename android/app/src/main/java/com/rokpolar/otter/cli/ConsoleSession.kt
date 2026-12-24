package com.rokpolar.otter.cli

import com.rokpolar.otter.cli.terminal.GridSize
import java.io.IOException
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicReference

/**
 * 연결 하나. 여는 일과 화면을 받아 해석하는 일은 전용 스레드가 하고, 결과는 [main]으로 알린다.
 *
 * 공개 함수는 모두 막히지 않는다.
 */
class ConsoleSession(
    private val native: SessionApi,
    /** 연결을 열고 세션 번호를 돌려준다. 전용 스레드에서 불리므로 막혀도 된다. */
    private val open: (GridSize) -> Long,
    size: GridSize,
    private val main: Executor,
    private val listener: Listener,
) {
    interface Listener {
        fun onSnapshot(session: ConsoleSession, snapshot: Snapshot)

        fun onOpenFailed(session: ConsoleSession, message: String)

        /** 정리가 끝났다. 이제 같은 장치를 다시 열 수 있다. 어떤 경우든 마지막에 한 번 불린다. */
        fun onFinished(session: ConsoleSession)
    }

    @Volatile private var handle = 0L
    @Volatile private var size = size
    @Volatile private var isClosing = false
    private val latest = AtomicReference<Snapshot?>()

    fun start() {
        Thread(::run, "console-session").start()
    }

    fun sendText(text: String): SendStatus = SendStatus.of(native.sendText(handle, text))

    fun sendKey(key: Int, modifiers: Int): SendStatus =
        SendStatus.of(native.sendKey(handle, key, modifiers))

    fun paste(text: String): SendStatus {
        // UTF-8은 UTF-16 단위 하나에 1바이트 이상이다. JNI로 복사하기 전에 거른다.
        if (text.length > MAX_PASTE) return SendStatus.TOO_LARGE
        return SendStatus.of(native.paste(handle, text))
    }

    fun scrollTo(lines: Int): Int = native.scrollTo(handle, lines)

    // 아래 두 함수는 값을 먼저 적고 handle을 읽는다. run()은 handle을 먼저 적고 값을 읽으므로, 여는
    // 도중에 불려도 둘 중 하나는 반드시 상대의 변경을 본다.
    fun resize(size: GridSize) {
        this.size = size
        native.resize(handle, size.cols, size.rows)
    }

    fun close() {
        isClosing = true
        native.close(handle)
    }

    private fun run() {
        val initial = size
        try {
            handle = open(initial)
        } catch (error: IOException) {
            // 닫기로 한 뒤의 실패는 알릴 필요가 없다.
            if (!isClosing) main.execute { listener.onOpenFailed(this, error.message.orEmpty()) }
            main.execute { listener.onFinished(this) }
            return
        }
        if (size != initial) size.let { native.resize(handle, it.cols, it.rows) }
        if (isClosing) native.close(handle)

        while (true) {
            val snapshot = SnapshotDecoder.decode(checkNotNull(native.snapshot(handle)))
            deliver(snapshot)
            if (snapshot.phase == Phase.CLOSED) break
            // 출력이 쏟아질 때 화면이 따라갈 수 있는 만큼만 만든다. 조용하던 중의 첫 변화는 늦추지 않는다.
            Thread.sleep(FRAME_MILLIS)
            native.waitUpdate(handle, snapshot.generation, WAIT_MILLIS)
        }
        native.destroy(handle)
        main.execute { listener.onFinished(this) }
    }

    /** UI 스레드가 밀려 있으면 아직 그리지 않은 화면을 새것으로 바꾼다. */
    private fun deliver(snapshot: Snapshot) {
        if (latest.getAndSet(snapshot) == null) {
            main.execute { latest.getAndSet(null)?.let { listener.onSnapshot(this, it) } }
        }
    }

    private companion object {
        const val FRAME_MILLIS = 12L
        const val WAIT_MILLIS = 60_000
        const val MAX_PASTE = 1024 * 1024
    }
}
