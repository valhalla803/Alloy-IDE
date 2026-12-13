package com.alloy.ide;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;

/**
 * Foreground service that keeps Alloy IDE's Termux child processes alive
 * while the user switches away from the app or turns off the screen.
 */
public class BackgroundRunService extends Service {
    private static final String CHANNEL_ID = "alloy_bg_run";
    private static final int NOTIF_ID = 101;
    public static final String EXTRA_LABEL = "label";

    private PowerManager.WakeLock wakeLock;

    @Override
    public void onCreate() {
        super.onCreate();
        createChannel();
        PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
        if (pm != null) {
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "alloy:bg_run");
            wakeLock.setReferenceCounted(false);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String label = "Code running in background";
        if (intent != null) {
            String custom = intent.getStringExtra(EXTRA_LABEL);
            if (custom != null && !custom.isEmpty()) {
                label = custom;
            }
        }

        if (wakeLock != null && !wakeLock.isHeld()) {
            wakeLock.acquire(4L * 60L * 60L * 1000L);
        }

        startForeground(NOTIF_ID, buildNotification(label));
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        if (wakeLock != null && wakeLock.isHeld()) {
            wakeLock.release();
        }
        stopForeground(true);
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationChannel ch = new NotificationChannel(
                CHANNEL_ID,
                "Background Execution",
                NotificationManager.IMPORTANCE_DEFAULT
            );
            ch.setDescription("Keeps Termux scripts running while Alloy IDE is in the background.");
            ch.setSound(null, null);
            NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm != null) {
                nm.createNotificationChannel(ch);
            }
        }
    }

    @SuppressWarnings("deprecation")
    private Notification buildNotification(String subtitle) {
        Intent launch = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (launch != null) {
            launch.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        }
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            piFlags |= PendingIntent.FLAG_IMMUTABLE;
        }
        PendingIntent pi = launch != null
            ? PendingIntent.getActivity(this, 0, launch, piFlags)
            : null;

        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
            ? new Notification.Builder(this, CHANNEL_ID)
            : new Notification.Builder(this);

        builder.setContentTitle("Alloy IDE")
            .setContentText(subtitle)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setOngoing(true);

        if (pi != null) {
            builder.setContentIntent(pi);
        }
        return builder.build();
    }
}
