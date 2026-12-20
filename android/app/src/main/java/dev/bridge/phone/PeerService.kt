package dev.bridge.phone

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Keeps Bridge able to receive from other phones while the app is closed. It only holds the notification and keeps the
 * process alive; the connections themselves are handled by [Phones]. It runs only when the user turned on
 * "Receive while app is closed" in Settings.
 */
class PeerService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val manager = getSystemService(NOTIFICATION_SERVICE) as NotificationManager
        // The first versions used another channel; Android keeps a channel's settings, so it is replaced by a new,
        // silent one instead of being changed.
        manager.deleteNotificationChannel(OLD_CHANNEL)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Receiving in the background", NotificationManager.IMPORTANCE_MIN).apply {
                setShowBadge(false)
                setSound(null, null)
                enableVibration(false)
                enableLights(false)
            }
        )
        val notification = quiet(this)
        ServiceCompat.startForeground(this, ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        running = true
        Phones.startForService()
        Bridge.backgroundChanged()
        return START_STICKY
    }

    override fun onDestroy() {
        running = false
        super.onDestroy()
    }

    companion object {
        private const val OLD_CHANNEL = "receiving"
        private const val CHANNEL = "receiving_quiet"
        /** Its notification; while files are sent or received, [TransferService] shows the progress in it. */
        const val ID = 2

        /** The service is running: starting it again would only post its notification again. */
        @Volatile
        private var running = false

        val isRunning: Boolean get() = running

        /** The quiet notification of the running service. */
        fun quiet(context: Context): Notification {
            val open = PendingIntent.getActivity(context, 2, Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE)
            return NotificationCompat.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_stat)
                .setContentTitle("Bridge")
                .setContentText("Ready to receive from other devices")
                .setOngoing(true)
                .setSilent(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setPriority(NotificationCompat.PRIORITY_MIN)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                // Android may wait a few seconds before it shows the notification of a service that was just started
                .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_DEFERRED)
                .setContentIntent(open)
                .build()
        }

        fun start(context: Context) {
            if (running) return
            try {
                ContextCompat.startForegroundService(context, Intent(context, PeerService::class.java))
            } catch (e: Exception) {
                // the app may not start a service from the background right now; it starts with the app next time
            }
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, PeerService::class.java))
        }
    }
}
