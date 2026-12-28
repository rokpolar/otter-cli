package com.rokpolar.otter.cli

/**
 * 다른 앱을 쓰는 동안 연결을 [LIMIT_MILLIS]까지 유지한다. UI 스레드에서만 쓴다.
 *
 * 뒤로 간 앱은 시스템이 곧 멈추므로 연결된 동안 포그라운드 서비스를 띄운다. 로그인된 셸이 잊힌 채 계속 열려
 * 있지 않도록, 화면을 벗어난 시간이 한도를 넘으면 연결을 끝낸다.
 */
class SessionKeeper(
    private val timer: Timer,
    private val setServiceRunning: (Boolean) -> Unit,
    private val onExpired: () -> Unit,
) {
    interface Timer {
        /** 기기가 잠든 시간까지 포함해 흐르는 시각(밀리초). */
        val now: Long

        fun start(millis: Long, action: () -> Unit)

        fun cancel()
    }

    /** 앱을 닫자마자 다시 열면 새 액티비티가 이전 것보다 먼저 나타날 수 있어 개수로 센다. */
    private var visibleActivities = 0
    private var isConnected = false
    private var needsService = false
    private var isCounting = false
    private var countingSince = 0L

    /** 액세서리가 아닌 개발용 TCP 연결에는 서비스를 띄울 자격이 없다. */
    fun onStateChanged(state: ConsoleState, isAccessory: Boolean) {
        isConnected = state is ConsoleState.Ready
        val needed = isConnected && isAccessory
        if (needed != needsService) {
            needsService = needed
            setServiceRunning(needed)
        }
        updateTimer()
    }

    fun onActivityShown() {
        // 타이머는 기기가 잠든 동안 멈춘다. 깨어나 돌아왔을 때 이미 한도를 넘겼으면 여기서 끝낸다.
        if (isCounting && timer.now - countingSince >= LIMIT_MILLIS) onExpired()
        visibleActivities++
        // 뒤에 있는 동안 연결되었다면 시스템이 서비스 시작을 막았을 수 있다.
        refreshService()
        updateTimer()
    }

    /** 알림을 허용하기 전에 올린 알림은 숨겨져 있으므로 허용한 뒤에 다시 올린다. */
    fun refreshService() {
        if (needsService) setServiceRunning(true)
    }

    fun onActivityHidden() {
        visibleActivities--
        updateTimer()
    }

    private fun updateTimer() {
        val shouldCount = isConnected && visibleActivities == 0
        if (shouldCount == isCounting) return
        isCounting = shouldCount
        if (shouldCount) {
            countingSince = timer.now
            timer.start(LIMIT_MILLIS, onExpired)
        } else {
            timer.cancel()
        }
    }

    companion object {
        const val LIMIT_MILLIS = 15 * 60_000L
    }
}
