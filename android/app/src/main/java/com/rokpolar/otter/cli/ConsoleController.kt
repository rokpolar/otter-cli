package com.rokpolar.otter.cli

import com.rokpolar.otter.cli.terminal.GridSize
import java.util.concurrent.Executor

sealed interface ConsoleState {
    /** 연결이 없다. [ended]는 직전 연결이 끝난 이유. */
    data class Waiting(val ended: Ended? = null) : ConsoleState

    data object Connecting : ConsoleState

    data class Ready(
        val hostname: String,
        val isUnauthenticatedShell: Boolean,
        val isCustomLogin: Boolean,
    ) : ConsoleState
}

/** 연결이 끝난 이유. 문장으로 바꾸는 일은 화면이 한다. */
data class Ended(val reason: Reason, val isAccessory: Boolean) {
    sealed interface Reason {
        data class Closed(val cause: CloseCause, val closeReason: Int, val detail: String) : Reason

        data class OpenFailed(val message: String) : Reason

        data object PermissionDenied : Reason

        /** 다른 앱을 쓰는 동안 [SessionKeeper]의 한도를 넘겼다. */
        data object LeftInBackground : Reason
    }
}

/** 연결할 곳. */
class Target(val isAccessory: Boolean, val open: (GridSize) -> Long)

/**
 * 화면에 보일 상태와 연결의 순서를 정한다. 모든 함수는 UI 스레드에서만 부른다.
 *
 * 한 번에 연결 하나만 연다. 액세서리는 이전 fd가 모두 닫혀야 다시 열 수 있으므로, 새 연결 요청은 이전 세션의
 * 정리가 끝날 때까지 미룬다. 액티비티가 다시 만들어져도 유지되도록 프로세스에 하나만 둔다.
 */
class ConsoleController(private val native: SessionApi, private val main: Executor) :
    ConsoleSession.Listener {
    interface Listener {
        fun onStateChanged(state: ConsoleState)

        fun onScreenChanged(screen: Screen)
    }

    /** 등록하면 현재 상태부터 알려 준다. */
    var listener: Listener? = null
        set(value) {
            field = value
            value?.onStateChanged(state)
            screen?.let { value?.onScreenChanged(it) }
        }

    /** 화면이 없을 때도 상태와 액세서리 연결인지를 받는다. */
    var observer: (state: ConsoleState, isAccessory: Boolean) -> Unit = { _, _ -> }

    var state: ConsoleState = ConsoleState.Waiting()
        private set(value) {
            if (field == value) return
            field = value
            if (value !is ConsoleState.Ready) screen = null
            observer(value, target?.isAccessory == true)
            listener?.onStateChanged(value)
        }

    private var screen: Screen? = null
    private var size = GridSize(80, 24)

    /** 정리 중인 것까지 포함해 아직 끝나지 않은 세션. */
    private var session: ConsoleSession? = null
    private var target: Target? = null

    /** [session]이 화면에 보이는 연결인지. 끝나기 시작하면 정리를 기다리지 않고 거짓이 된다. */
    private var isActive = false
    private var pending: Target? = null

    fun connect(target: Target) {
        if (session != null) {
            pending = target
            if (!isActive) state = ConsoleState.Connecting
            return
        }
        this.target = target
        isActive = true
        state = ConsoleState.Connecting
        session = ConsoleSession(native, target.open, size, main, this).also { it.start() }
    }

    /** 사용자가 연결을 끝냄. 대기 중인 연결도 취소한다. */
    fun disconnect() = disconnect(Ended.Reason.Closed(CloseCause.LOCAL, 0, ""))

    /** 다른 앱을 너무 오래 써서 연결을 끝냄. */
    fun endInBackground() = disconnect(Ended.Reason.LeftInBackground)

    private fun disconnect(reason: Ended.Reason) {
        pending = null
        end(Ended(reason, target?.isAccessory == true))
    }

    fun onAccessoryDetached() {
        if (pending?.isAccessory == true) pending = null
        if (target?.isAccessory == true || !isActive) end(null)
    }

    fun onPermissionDenied() {
        if (session == null) {
            state = ConsoleState.Waiting(Ended(Ended.Reason.PermissionDenied, true))
        }
    }

    fun sendText(text: String): SendStatus = send { it.sendText(text) }

    fun sendKey(key: Int, modifiers: Int): SendStatus = send { it.sendKey(key, modifiers) }

    fun paste(text: String): SendStatus = send { it.paste(text) }

    fun scrollTo(lines: Int): Int = activeSession()?.scrollTo(lines) ?: 0

    fun resize(size: GridSize) {
        if (this.size == size) return
        this.size = size
        activeSession()?.resize(size)
    }

    private fun send(action: (ConsoleSession) -> SendStatus): SendStatus =
        activeSession()?.let(action) ?: SendStatus.CLOSED

    private fun activeSession(): ConsoleSession? = session.takeIf { isActive }

    private fun end(ended: Ended?) {
        isActive = false
        session?.close()
        state = if (pending != null) ConsoleState.Connecting else ConsoleState.Waiting(ended)
    }

    override fun onSnapshot(session: ConsoleSession, snapshot: Snapshot) {
        if (session !== this.session || !isActive) return
        when (snapshot.phase) {
            Phase.CONNECTING -> {}
            Phase.READY -> {
                screen = snapshot.screen
                state =
                    ConsoleState.Ready(
                        snapshot.hostname,
                        snapshot.isUnauthenticatedShell,
                        snapshot.isCustomLogin,
                    )
                listener?.onScreenChanged(snapshot.screen)
            }
            Phase.CLOSING,
            Phase.CLOSED -> {
                val reason =
                    Ended.Reason.Closed(snapshot.cause, snapshot.closeReason, snapshot.detail)
                end(Ended(reason, target?.isAccessory == true))
            }
        }
    }

    override fun onOpenFailed(session: ConsoleSession, message: String) {
        if (session !== this.session || !isActive) return
        end(Ended(Ended.Reason.OpenFailed(message), target?.isAccessory == true))
    }

    override fun onFinished(session: ConsoleSession) {
        if (session !== this.session) return
        this.session = null
        target = null
        isActive = false
        pending?.let {
            pending = null
            connect(it)
        }
    }
}
