package app.duskhope.client;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.util.Log;

/**
 * Runs during a call. Without it, Android cuts off the microphone and soon the whole app once another
 * app is in front or the screen is off. Also shows the notifications.
 *
 * The call itself is in native code; android.rs calls the static methods, on the main thread.
 */
public final class CallService extends Service {
    private static final String CALL = "call", NEWS = "news";
    /** The other numbers are those of notify::Kind. */
    private static final int CALL_ID = 100;

    /** The one we are on a call with. */
    private static String server;

    private PowerManager.WakeLock awake;

    /** `server` is null when there is no call. */
    public static void update(Activity activity, String server) {
        CallService.server = server;
        if (server == null) activity.stopService(new Intent(activity, CallService.class));
        else again(activity);
    }

    /** Start it, or have it look again at what it has to be. False if there is no call. */
    static boolean again(Context context) {
        if (server == null) return false;
        channels(context);
        try {
            context.startForegroundService(new Intent(context, CallService.class).putExtra("server", server));
            return true;
        } catch (IllegalStateException e) {
            // Not allowed from the background. android.rs tries again when the app is back in front.
            Log.w("DuskHope", "call service not started", e);
            return false;
        }
    }

    public static void notify(Activity activity, int kind, String title, String text) {
        channels(activity);
        Notification note = base(activity, NEWS, title, text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .setAutoCancel(true)
                .build();
        manager(activity).notify(kind, note);
    }

    /** The user is back in the app and sees the news there. */
    public static void clear(Activity activity, int kinds) {
        for (int kind = 1; kind <= kinds; kind++) manager(activity).cancel(kind);
    }

    private static NotificationManager manager(Context context) {
        return context.getSystemService(NotificationManager.class);
    }

    private static void channels(Context context) {
        NotificationManager manager = manager(context);
        manager.createNotificationChannel(new NotificationChannel(CALL, Texts.of("Ongoing call", "تماس در جریان"), NotificationManager.IMPORTANCE_LOW));
        manager.createNotificationChannel(new NotificationChannel(NEWS, Texts.of("Messages and people", "پیام‌ها و افراد"), NotificationManager.IMPORTANCE_HIGH));
    }

    private static Notification.Builder base(Context context, String channel, String title, String text) {
        // The same intent as the launcher's, which brings the running app to the front.
        Intent open = context.getPackageManager().getLaunchIntentForPackage(context.getPackageName());
        return new Notification.Builder(context, channel)
                .setSmallIcon(R.drawable.ic_notify)
                .setContentTitle(title)
                .setContentText(text)
                .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        Notification note = base(this, CALL, Texts.of("Connected", "وصل هستی"), intent.getStringExtra("server")).setOngoing(true).build();
        if (Build.VERSION.SDK_INT >= 30) {
            int type = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK;
            // Android refuses this one without the permission; the user can still listen.
            if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                type |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
            }
            // Only allowed after the user said yes to it.
            if (Screen.wanted()) {
                try {
                    startForeground(CALL_ID, note, type | ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION);
                } catch (RuntimeException e) {
                    Log.w("DuskHope", "screen can't be shared", e);
                    Screen.failed();
                    startForeground(CALL_ID, note, type);
                }
            } else {
                startForeground(CALL_ID, note, type);
            }
        } else {
            startForeground(CALL_ID, note);
        }
        Screen.start(this);
        if (awake == null) {
            awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "DuskHope:call");
            awake.acquire();
        }
        // The call lives in this process: without it there is nothing to restart.
        return START_NOT_STICKY;
    }

    /** The user swiped the app away, which ends the call. */
    @Override
    public void onTaskRemoved(Intent intent) {
        stopSelf();
    }

    @Override
    public void onDestroy() {
        if (awake != null) awake.release();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
