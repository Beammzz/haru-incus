package dev.harumi.haruincus

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log

/**
 * Does nothing but run in the foreground while a shell is open. Without that,
 * Android 14 and newer freeze an app some seconds after another one is opened,
 * and end its connections.
 */
class ShellService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val notification = notification(intent?.getStringExtra(TEXT) ?: "Shell open")
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            } else {
                startForeground(ID, notification)
            }
        } catch (e: RuntimeException) {
            // The app has just gone to the background. It asks again when it is back.
            Log.w("ShellService", "can't run in the foreground", e)
            stopSelf()
        }
        // The shells end with the process, so there is nothing to come back for.
        return START_NOT_STICKY
    }

    private fun notification(text: String): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL, "Open shells", NotificationManager.IMPORTANCE_LOW),
            )
            Notification.Builder(this, CHANNEL)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this).setPriority(Notification.PRIORITY_LOW)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // Not only after 10 s, as is usual.
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return builder
            .setSmallIcon(R.drawable.ic_shell)
            .setContentTitle(text)
            .setContentText("Kept connected while you use other apps.")
            .setContentIntent(backToApp())
            .setCategory(Notification.CATEGORY_SERVICE)
            .setOngoing(true)
            .setShowWhen(false)
            .build()
    }

    /** As the launcher does it, so that the page with the shell is still there. */
    private fun backToApp(): PendingIntent? =
        packageManager.getLaunchIntentForPackage(packageName)?.let {
            PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE)
        }

    companion object {
        private const val ID = 1
        private const val CHANNEL = "shells"
        private const val TEXT = "text"

        /**
         * Shows [text], also when it runs already. Not `startForegroundService`:
         * that crashes the app if the shell ends before the service has started.
         */
        fun show(context: Context, text: String) {
            try {
                context.startService(intent(context).putExtra(TEXT, text))
            } catch (e: IllegalStateException) {
                // Not from the background. The app asks again when it is back.
                Log.w("ShellService", "can't start", e)
            }
        }

        fun stop(context: Context) {
            context.stopService(intent(context))
        }

        private fun intent(context: Context) = Intent(context, ShellService::class.java)
    }
}
