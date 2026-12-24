package com.rokpolar.otter.cli

import java.io.IOException

/**
 * Rust 세션을 다루는 함수. 세션은 0이 아닌 번호로 가리키며, 이미 버린 번호를 넘겨도 안전하다.
 *
 * [connectTcp]와 [waitUpdate]만 막힌다. 나머지는 UI 스레드에서 불러도 된다. 테스트는 이 인터페이스를
 * 흉내 낸다.
 */
interface SessionApi {
    /**
     * [fd]에는 `ParcelFileDescriptor.detachFd()`의 결과만 넘긴다. 예외가 나더라도 소유권은 Rust에 있으므로
     * 부른 뒤에는 닫거나 쓰지 않는다.
     */
    @Throws(IOException::class)
    fun connectAccessoryFd(fd: Int, cols: Int, rows: Int): Long

    @Throws(IOException::class)
    fun connectTcp(host: String, port: Int, cols: Int, rows: Int): Long

    /** [SnapshotDecoder]로 해석한다. 버린 번호이면 `null`. */
    fun snapshot(handle: Long): ByteArray?

    /** 화면이나 단계가 [seen] 세대 이후로 바뀌기를 기다리고 최신 세대를 돌려준다. 버린 번호이면 -1. */
    fun waitUpdate(handle: Long, seen: Long, timeoutMillis: Int): Long

    /** 아래 세 함수의 결과는 [SendStatus.of]로 해석한다. */
    fun sendText(handle: Long, text: String): Int

    /** [key]는 유니코드 문자이거나 [Keys]의 번호, [modifiers]는 [Mods]의 합. */
    fun sendKey(handle: Long, key: Int, modifiers: Int): Int

    fun paste(handle: Long, text: String): Int

    fun resize(handle: Long, cols: Int, rows: Int)

    /** 최신 화면에서 [lines]줄 위를 본다. 실제로 올라간 줄 수를 돌려준다. */
    fun scrollTo(handle: Long, lines: Int): Int

    /** 닫기 시작한다. 정리가 끝나면 단계가 [Phase.CLOSED]가 된다. */
    fun close(handle: Long)

    /** 번호를 버린다. 아직 열려 있으면 닫는다. */
    fun destroy(handle: Long)
}

/** `crates/otter-client-jni/src/bridge.rs`와 하나씩 대응한다. */
object NativeBridge : SessionApi {
    init {
        System.loadLibrary("otter_client_jni")
    }

    external override fun connectAccessoryFd(fd: Int, cols: Int, rows: Int): Long

    external override fun connectTcp(host: String, port: Int, cols: Int, rows: Int): Long

    external override fun snapshot(handle: Long): ByteArray?

    external override fun waitUpdate(handle: Long, seen: Long, timeoutMillis: Int): Long

    external override fun sendText(handle: Long, text: String): Int

    external override fun sendKey(handle: Long, key: Int, modifiers: Int): Int

    external override fun paste(handle: Long, text: String): Int

    external override fun resize(handle: Long, cols: Int, rows: Int)

    external override fun scrollTo(handle: Long, lines: Int): Int

    external override fun close(handle: Long)

    external override fun destroy(handle: Long)
}

/** 문자가 아닌 키의 번호. `crates/otter-client-jni/src/input.rs`와 같아야 한다. */
object Keys {
    private const val SPECIAL = 0x110000
    const val ENTER = SPECIAL
    const val TAB = SPECIAL + 1
    const val BACKSPACE = SPECIAL + 2
    const val ESC = SPECIAL + 3
    const val UP = SPECIAL + 4
    const val DOWN = SPECIAL + 5
    const val LEFT = SPECIAL + 6
    const val RIGHT = SPECIAL + 7
    const val HOME = SPECIAL + 8
    const val END = SPECIAL + 9
    const val PAGE_UP = SPECIAL + 10
    const val PAGE_DOWN = SPECIAL + 11
    const val INSERT = SPECIAL + 12
    const val DELETE = SPECIAL + 13

    fun function(number: Int): Int = SPECIAL + 0x100 + number
}

object Mods {
    const val NONE = 0
    const val SHIFT = 1
    const val ALT = 2
    const val CTRL = 4
}

enum class SendStatus {
    SENT,
    NOT_READY,
    FULL,
    TOO_LARGE,
    CLOSED,
    ;

    companion object {
        fun of(code: Int): SendStatus = entries.getOrElse(code) { CLOSED }
    }
}
