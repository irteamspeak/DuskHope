package app.duskhope.client;

import android.app.Activity;
import android.app.Fragment;
import android.app.FragmentManager;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;
import java.nio.ByteBuffer;

/**
 * Shows this phone's screen to others. Android asks the user each time, and only gives the screen to an app
 * that has a service of the right kind: CallService calls start() once it is one.
 *
 * A fragment, because only an activity or one of its fragments gets the user's answer. The rest is static:
 * there is one screen. android.rs calls ask() on the main thread, and the others on that of the video.
 */
@SuppressWarnings("deprecation") // the replacement is a library
public final class Screen extends Fragment {
    /** About 720 by 1600: sharp enough, and no work for the phone. */
    private static final double MOST_PIXELS = 1200000;

    private static native void onAnswer(boolean yes);

    private static native void onPicture(ByteBuffer pixels, int width, int height, int row);

    private static native void onOver();

    /** The user said yes, but CallService is not ready yet. */
    private static Intent allowed;
    private static MediaProjection projection;
    private static VirtualDisplay display;
    private static ImageReader reader;
    private static HandlerThread thread;
    private static DisplayManager.DisplayListener turned;
    private static DisplayManager displays;
    /** Always held, because the screen does not draw again what did not change. */
    private static Image latest;
    private static boolean fresh, shown;
    private static int dpi;

    public static void ask(Activity activity) {
        stop();
        FragmentManager fragments = activity.getFragmentManager();
        Fragment screen = fragments.findFragmentByTag("screen");
        if (screen == null) {
            screen = new Screen();
            fragments.beginTransaction().add(screen, "screen").commitAllowingStateLoss();
            fragments.executePendingTransactions();
        }
        try {
            screen.startActivityForResult(activity.getSystemService(MediaProjectionManager.class).createScreenCaptureIntent(), 1);
        } catch (ActivityNotFoundException e) {
            answer(false);
        }
    }

    @Override
    public void onActivityResult(int request, int result, Intent data) {
        if (result != Activity.RESULT_OK || data == null) {
            answer(false);
            return;
        }
        synchronized (Screen.class) {
            allowed = data;
        }
        if (!CallService.again(getActivity())) failed();
    }

    private static void answer(boolean yes) {
        try {
            onAnswer(yes);
        } catch (UnsatisfiedLinkError e) {
            // Android ended the app while it asked, and has only just started it again.
            Log.w("DuskHope", "answer came too late");
        }
    }

    /** Whether CallService has to be of the kind that may do this. */
    static synchronized boolean wanted() {
        return allowed != null || projection != null;
    }

    static void failed() {
        stop();
        answer(false);
    }

    /** CallService is ready. */
    static void start(Context context) {
        synchronized (Screen.class) {
            if (allowed == null) return;
            Intent data = allowed;
            allowed = null;
            try {
                begin(context.getApplicationContext(), data);
            } catch (RuntimeException e) {
                Log.w("DuskHope", "screen not shared", e);
                data = null;
            }
            if (data == null) stop();
        }
        answer(wantedNow());
    }

    private static synchronized boolean wantedNow() {
        return projection != null;
    }

    private static void begin(Context context, Intent data) {
        Handler main = new Handler(Looper.getMainLooper());
        projection = context.getSystemService(MediaProjectionManager.class).getMediaProjection(Activity.RESULT_OK, data);
        if (projection == null) throw new IllegalStateException("no projection");
        MediaProjection mine = projection;
        projection.registerCallback(new MediaProjection.Callback() {
            @Override
            public void onStop() {
                synchronized (Screen.class) {
                    if (projection != mine) return;
                    stop();
                }
                onOver();
            }

            // From Android 14 on. It may be a single app, which has a size of its own.
            @Override
            public void onCapturedContentResize(int width, int height) {
                synchronized (Screen.class) {
                    if (projection == mine) resize(width, height);
                }
            }
        }, main);
        thread = new HandlerThread("screen");
        thread.start();
        displays = context.getSystemService(DisplayManager.class);
        measure();
        if (Build.VERSION.SDK_INT < 34) {
            turned = new DisplayManager.DisplayListener() {
                @Override
                public void onDisplayAdded(int id) {}

                @Override
                public void onDisplayRemoved(int id) {}

                @Override
                public void onDisplayChanged(int id) {
                    synchronized (Screen.class) {
                        if (id == Display.DEFAULT_DISPLAY && projection == mine) measure();
                    }
                }
            };
            displays.registerDisplayListener(turned, main);
        }
    }

    private static void measure() {
        DisplayMetrics size = new DisplayMetrics();
        displays.getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(size);
        dpi = size.densityDpi;
        resize(size.widthPixels, size.heightPixels);
    }

    /** A size that the video chips of all phones take. */
    private static int round(double side) {
        return Math.max(256, (int) Math.round(side / 16) * 16);
    }

    private static void resize(int width, int height) {
        if (width <= 0 || height <= 0) return;
        double scale = Math.min(1, Math.sqrt(MOST_PIXELS / ((double) width * height)));
        int w = round(width * scale), h = round(height * scale);
        if (reader != null && reader.getWidth() == w && reader.getHeight() == h) return;
        ImageReader old = reader;
        reader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(Screen::arrived, new Handler(thread.getLooper()));
        if (display == null) {
            // Later ones need a new yes from the user, so this one stays until the end.
            display = projection.createVirtualDisplay("DuskHope", w, h, dpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, null, null, null);
        } else {
            display.resize(w, h, dpi);
        }
        display.setSurface(shown ? reader.getSurface() : null);
        forget();
        if (old != null) old.close();
    }

    private static void forget() {
        if (latest != null) latest.close();
        latest = null;
        fresh = false;
    }

    private static synchronized void arrived(ImageReader from) {
        if (from != reader) return;
        Image image = from.acquireLatestImage();
        if (image == null) return;
        forget();
        latest = image;
        fresh = true;
    }

    public static synchronized void show(boolean on) {
        shown = on;
        // With a new surface, the screen is drawn at once.
        if (display != null) display.setSurface(on ? reader.getSurface() : null);
    }

    /** False if the screen looks as it did. */
    public static synchronized boolean take() {
        if (!fresh) return false;
        fresh = false;
        Image.Plane plane = latest.getPlanes()[0];
        onPicture(plane.getBuffer(), latest.getWidth(), latest.getHeight(), plane.getRowStride());
        return true;
    }

    public static synchronized void stop() {
        allowed = null;
        shown = false;
        if (turned != null) displays.unregisterDisplayListener(turned);
        turned = null;
        if (display != null) display.release();
        display = null;
        forget();
        if (reader != null) reader.close();
        reader = null;
        if (thread != null) thread.quitSafely();
        thread = null;
        MediaProjection old = projection;
        projection = null;
        if (old != null) old.stop();
    }
}
