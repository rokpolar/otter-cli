package com.rokpolar.otter.cli

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.os.Build
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import java.io.IOException

/**
 * 케이블이 꽂히고 뽑히는 일을 [ConsoleController]에 전한다. UI 스레드에서만 쓴다.
 *
 * 꽂을 때마다 한 번만 자동으로 연결한다. 세션이 끝난 뒤 서버는 케이블을 다시 꽂아야 새 로그인을 띄우므로, 꽂힌
 * 채로 다시 열어 봐야 응답 없이 기다리게 된다.
 */
class AccessoryLink(
    private val context: Context,
    private val native: SessionApi,
    private val controller: ConsoleController,
) {
    private val usb: UsbManager? = context.getSystemService(UsbManager::class.java)
    private var isHandled = false

    private val receiver =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val accessory = intent.accessory() ?: return
                if (!accessory.isServerConsole()) return
                when (intent.action) {
                    UsbManager.ACTION_USB_ACCESSORY_DETACHED -> {
                        isHandled = false
                        controller.onAccessoryDetached()
                    }
                    ACTION_PERMISSION ->
                        if (intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) {
                            connect(accessory)
                        } else {
                            controller.onPermissionDenied()
                        }
                }
            }
        }

    /** 프로세스가 끝날 때까지 듣는다. 화면이 없을 때 뽑힌 것도 알아야 한다. */
    fun register() {
        val filter = IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED)
        filter.addAction(ACTION_PERMISSION)
        ContextCompat.registerReceiver(
            context,
            receiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
    }

    /** 케이블을 꽂아 앱이 열렸을 때. 이 경우 권한은 이미 있다. */
    fun onIntent(intent: Intent) {
        if (intent.action != UsbManager.ACTION_USB_ACCESSORY_ATTACHED) return
        val accessory = intent.accessory() ?: return
        if (!accessory.isServerConsole()) return
        isHandled = false
        request(accessory)
    }

    /** 이미 꽂힌 상태에서 앱을 직접 열었을 때. */
    fun checkAttached() {
        usb?.accessoryList?.firstOrNull { it.isServerConsole() }?.let(::request)
    }

    private fun request(accessory: UsbAccessory) {
        if (isHandled) return
        isHandled = true
        val usb = usb ?: return
        if (usb.hasPermission(accessory)) {
            connect(accessory)
            return
        }
        // 시스템이 결과를 채워 넣으므로 바꿀 수 있어야 한다. 받는 앱은 이 앱으로 고정한다.
        val mutable =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
        val result = Intent(ACTION_PERMISSION).setPackage(context.packageName)
        usb.requestPermission(accessory, PendingIntent.getBroadcast(context, 0, result, mutable))
    }

    private fun connect(accessory: UsbAccessory) {
        val usb = usb ?: return
        val unavailable = context.getString(R.string.accessory_unavailable)
        controller.connect(
            Target(isAccessory = true) { size ->
                val descriptor =
                    try {
                        usb.openAccessory(accessory)
                    } catch (error: RuntimeException) {
                        // 여는 사이에 뽑히면 기기에 따라 null 대신 예외가 난다.
                        throw IOException(unavailable, error)
                    } ?: throw IOException(unavailable)
                native.connectAccessoryFd(descriptor.detachFd(), size.cols, size.rows)
            }
        )
    }

    private fun Intent.accessory(): UsbAccessory? =
        IntentCompat.getParcelableExtra(this, UsbManager.EXTRA_ACCESSORY, UsbAccessory::class.java)

    private fun UsbAccessory.isServerConsole(): Boolean =
        manufacturer == "OtterCLI" && model == "ServerConsole"

    private companion object {
        const val ACTION_PERMISSION = "com.rokpolar.otter.cli.USB_PERMISSION"
    }
}
