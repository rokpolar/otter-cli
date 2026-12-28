package com.rokpolar.otter.cli

import android.app.Application
import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/** 연결은 액티비티보다 오래 산다. 화면이 다시 만들어져도 세션이 끊기지 않게 여기서 들고 있는다. */
class OtterCliApp : Application() {
    lateinit var controller: ConsoleController
        private set

    lateinit var accessories: AccessoryLink
        private set

    lateinit var keeper: SessionKeeper
        private set

    override fun onCreate() {
        super.onCreate()
        controller = ConsoleController(NativeBridge, mainExecutor)
        keeper =
            SessionKeeper(
                HandlerTimer(),
                { isRunning -> ConsoleService.setRunning(this, isRunning) },
                controller::endInBackground,
            )
        controller.observer = keeper::onStateChanged
        accessories = AccessoryLink(this, NativeBridge, controller)
        accessories.register()
    }

    private class HandlerTimer : SessionKeeper.Timer {
        private val handler = Handler(Looper.getMainLooper())

        override val now: Long
            get() = SystemClock.elapsedRealtime()

        override fun start(millis: Long, action: () -> Unit) {
            handler.postDelayed(action, millis)
        }

        override fun cancel() = handler.removeCallbacksAndMessages(null)
    }
}
