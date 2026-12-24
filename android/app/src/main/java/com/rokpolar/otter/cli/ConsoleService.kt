package com.rokpolar.otter.cli

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat

/** 연결된 동안 시스템이 앱을 멈추지 않게 하고, 열려 있는 셸을 알림으로 보여 준다. 연결은 다루지 않는다. */
class ConsoleService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val controller = (application as OtterCliApp).controller
        if (intent?.action == ACTION_DISCONNECT) controller.disconnect()
        val state = controller.state
        if (state !is ConsoleState.Ready) {
            stopSelf()
            return START_NOT_STICKY
        }
        try {
            ServiceCompat.startForeground(
                this,
                NOTIFICATION_ID,
                notification(state.hostname),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
            )
        } catch (error: IllegalStateException) {
            giveUp(error) // 그사이 앱이 뒤로 갔다.
        } catch (error: SecurityException) {
            giveUp(error) // 그사이 케이블이 뽑혀 액세서리 권한이 사라졌다.
        }
        return START_NOT_STICKY
    }

    /** 서비스가 없어도 화면에 있는 동안은 문제없이 쓸 수 있다. */
    private fun giveUp(error: RuntimeException) {
        Log.w("otter-cli", "cannot keep the console in the background", error)
        stopSelf()
    }

    private fun notification(hostname: String): Notification {
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(
                NotificationChannel(
                    CHANNEL,
                    getString(R.string.keep_channel),
                    NotificationManager.IMPORTANCE_LOW,
                )
            )
        // 홈 화면의 아이콘과 같은 인텐트라야 떠 있던 화면으로 돌아간다.
        val open =
            Intent(this, MainActivity::class.java)
                .setAction(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        val disconnect = Intent(this, ConsoleService::class.java).setAction(ACTION_DISCONNECT)
        val immutable = PendingIntent.FLAG_IMMUTABLE
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.keep_title, hostname))
            .setContentText(getString(R.string.keep_text))
            .setContentIntent(PendingIntent.getActivity(this, 0, open, immutable))
            .addAction(
                0,
                getString(R.string.disconnect),
                PendingIntent.getService(this, 0, disconnect, immutable),
            )
            .setOngoing(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    companion object {
        private const val CHANNEL = "console"
        private const val NOTIFICATION_ID = 1
        private const val ACTION_DISCONNECT = "com.rokpolar.otter.cli.DISCONNECT"

        fun setRunning(context: Context, isRunning: Boolean) {
            val intent = Intent(context, ConsoleService::class.java)
            if (!isRunning) {
                context.stopService(intent)
                return
            }
            try {
                // startForegroundService는 바로 멈추면 앱을 죽인다. 화면이 보일 때 부르므로 이것으로 충분하다.
                context.startService(intent)
            } catch (error: IllegalStateException) {
                // 뒤에 있는 동안 연결되었다. 화면이 다시 보일 때 시도한다.
                Log.w("otter-cli", "cannot start the service from the background", error)
            }
        }
    }
}
