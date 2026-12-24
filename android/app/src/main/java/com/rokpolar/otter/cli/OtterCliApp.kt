package com.rokpolar.otter.cli

import android.app.Application

/** 연결은 액티비티보다 오래 산다. 화면이 다시 만들어져도 세션이 끊기지 않게 여기서 들고 있는다. */
class OtterCliApp : Application() {
    lateinit var controller: ConsoleController
        private set

    lateinit var accessories: AccessoryLink
        private set

    override fun onCreate() {
        super.onCreate()
        controller = ConsoleController(NativeBridge, mainExecutor)
        accessories = AccessoryLink(this, NativeBridge, controller)
        accessories.register()
    }
}
