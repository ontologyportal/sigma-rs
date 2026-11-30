package org.ontologyportal.sigmakee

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
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

/**
 * Keeps the app running while it proves or audits in the background: a
 * foreground service (so Android neither freezes the process nor cuts its
 * network) holding a partial wake lock (so the CPU keeps running with the
 * screen off). Started only when the app leaves the screen with work in
 * flight; stopped when the work ends or the app comes back.
 */
class BackgroundWorkService : Service() {
  private var wakeLock: PowerManager.WakeLock? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val label = intent?.getStringExtra(LABEL) ?: "Working"
    val notification = notification(this, "$label in the background", null, true)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
      startForeground(ONGOING_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
    } else {
      startForeground(ONGOING_ID, notification)
    }
    if (wakeLock == null) {
      val power = getSystemService(Context.POWER_SERVICE) as PowerManager
      wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "sigmakee:background-work").apply {
        acquire(MAX_HOLD_MS)
      }
    }
    return START_NOT_STICKY
  }

  override fun onDestroy() {
    wakeLock?.takeIf { it.isHeld }?.release()
    wakeLock = null
    super.onDestroy()
  }

  override fun onBind(intent: Intent?): IBinder? = null

  companion object {
    private const val TAG = "BackgroundWork"
    private const val LABEL = "label"
    private const val CHANNEL = "background-work"
    private const val ONGOING_ID = 1
    private const val DONE_ID = 2
    /** A wake lock never outlives this, whatever the page does. */
    private const val MAX_HOLD_MS = 4 * 60 * 60 * 1000L

    /** Keep running `label`'s work after the app leaves the screen. */
    fun start(context: Context, label: String) {
      ensureChannel(context)
      NotificationManagerCompat.from(context).cancel(DONE_ID)
      val intent = Intent(context, BackgroundWorkService::class.java).putExtra(LABEL, label)
      try {
        ContextCompat.startForegroundService(context, intent)
      } catch (e: Exception) {
        // Android refuses a foreground service started from the background.
        Log.w(TAG, "could not keep working in the background", e)
      }
    }

    fun stop(context: Context) {
      context.stopService(Intent(context, BackgroundWorkService::class.java))
    }

    /** The background work ended: stop, and say so. */
    fun finished(context: Context, label: String) {
      stop(context)
      if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return
      try {
        NotificationManagerCompat.from(context)
          .notify(DONE_ID, notification(context, "$label finished", "Tap to see the result.", false))
      } catch (e: SecurityException) {
        Log.w(TAG, "could not post the finished notice", e)
      }
    }

    private fun ensureChannel(context: Context) {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
      val channel = NotificationChannel(CHANNEL, "Background work", NotificationManager.IMPORTANCE_LOW)
      channel.description = "Proofs and audits that keep running while the app is in the background"
      context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }

    private fun notification(context: Context, title: String, text: String?, ongoing: Boolean): Notification {
      val open = PendingIntent.getActivity(
        context,
        0,
        Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
      return NotificationCompat.Builder(context, CHANNEL)
        .setSmallIcon(R.drawable.ic_notification)
        .setContentTitle(title)
        .setContentText(text)
        .setContentIntent(open)
        .setOngoing(ongoing)
        .setAutoCancel(!ongoing)
        .setOnlyAlertOnce(true)
        .setPriority(NotificationCompat.PRIORITY_LOW)
        .build()
    }
  }
}
