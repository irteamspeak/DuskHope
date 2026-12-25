package app.duskhope.client;

import android.app.Activity;
import android.app.Fragment;
import android.app.FragmentManager;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import android.util.Log;
import android.widget.Toast;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;

/**
 * Android's file picker. What it gives are not files but addresses only Java can read, so everything
 * goes through copies in the cache.
 *
 * A fragment, because only an activity or one of its fragments gets the user's answer. android.rs calls
 * the static methods, on the main thread.
 */
@SuppressWarnings("deprecation") // the replacement is a library
public final class Files extends Fragment {
    private static final int OPEN = 1, CREATE = 2;

    /** OPEN: the copies. CREATE: the chosen address, and where to put the file until then. */
    private static native void onChosen(String[] what);

    /** Copies from the last time. */
    public static void clean(Activity activity) {
        File old = cache(activity);
        new Thread(() -> delete(old)).start();
        // For this time, so that the thread above can't delete new ones.
        folder = Long.toString(System.currentTimeMillis());
    }

    private static volatile String folder = "0";

    private static File cache(Context context) {
        return new File(context.getCacheDir(), "files");
    }

    private static void delete(File file) {
        File[] inside = file.listFiles();
        if (inside != null) for (File f : inside) if (!f.getName().equals(folder)) delete(f);
        file.delete();
    }

    public static void open(Activity activity, boolean sounds) {
        ask(activity, OPEN, new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .setType(sounds ? "audio/*" : "*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, sounds));
    }

    public static void create(Activity activity, String name) {
        ask(activity, CREATE, new Intent(Intent.ACTION_CREATE_DOCUMENT).setType("*/*").putExtra(Intent.EXTRA_TITLE, name));
    }

    private static void ask(Activity activity, int request, Intent intent) {
        FragmentManager fragments = activity.getFragmentManager();
        Fragment files = fragments.findFragmentByTag("files");
        if (files == null) {
            files = new Files();
            fragments.beginTransaction().add(files, "files").commitAllowingStateLoss();
            fragments.executePendingTransactions();
        }
        try {
            files.startActivityForResult(intent.addCategory(Intent.CATEGORY_OPENABLE), request);
        } catch (ActivityNotFoundException e) {
            Toast.makeText(activity, Texts.of("This device has no file picker", "این دستگاه برنامه‌ای برای انتخاب فایل ندارد"), Toast.LENGTH_LONG).show();
            answer();
        }
    }

    private static void answer(String... what) {
        try {
            onChosen(what);
        } catch (UnsatisfiedLinkError e) {
            // Android ended the app while the picker was open, and has only just started it again.
            Log.w("DuskHope", "file chosen too late");
        }
    }

    @Override
    public void onActivityResult(int request, int result, Intent data) {
        if (result != Activity.RESULT_OK || data == null) {
            answer();
            return;
        }
        Context context = getActivity().getApplicationContext();
        if (request == CREATE) {
            File copy = copy(context, "download");
            if (copy == null || data.getData() == null) answer();
            else answer(data.getData().toString(), copy.getPath());
            return;
        }
        List<Uri> chosen = new ArrayList<>();
        ClipData many = data.getClipData();
        if (many != null) for (int i = 0; i < many.getItemCount(); i++) chosen.add(many.getItemAt(i).getUri());
        else if (data.getData() != null) chosen.add(data.getData());
        new Thread(() -> {
            List<String> copies = new ArrayList<>();
            for (Uri uri : chosen) {
                File copy = copy(context, name(context, uri));
                try (InputStream in = context.getContentResolver().openInputStream(uri); OutputStream out = new FileOutputStream(copy)) {
                    move(in, out);
                    copies.add(copy.getPath());
                } catch (IOException | RuntimeException e) {
                    failed(context, Texts.of("Could not read the file", "فایل خوانده نشد"), e);
                }
            }
            answer(copies.toArray(new String[0]));
        }).start();
    }

    /** The download is complete: put it where the user wants it. Not on the main thread. */
    public static void export(Context context, String copy, String to) {
        try (InputStream in = new FileInputStream(copy); OutputStream out = context.getContentResolver().openOutputStream(Uri.parse(to), "wt")) {
            move(in, out);
            new android.os.Handler(android.os.Looper.getMainLooper()).post(() -> Toast.makeText(context, Texts.of("Saved", "ذخیره شد"), Toast.LENGTH_SHORT).show());
        } catch (IOException | RuntimeException e) {
            failed(context, Texts.of("Could not save the file", "فایل ذخیره نشد"), e);
        }
        new File(copy).delete();
    }

    private static void failed(Context context, String what, Exception e) {
        Log.w("DuskHope", what, e);
        new android.os.Handler(android.os.Looper.getMainLooper()).post(() -> Toast.makeText(context, what, Toast.LENGTH_LONG).show());
    }

    private static void move(InputStream in, OutputStream out) throws IOException {
        if (in == null || out == null) throw new IOException("nothing there");
        byte[] buffer = new byte[1 << 16];
        for (int n; (n = in.read(buffer)) > 0; ) out.write(buffer, 0, n);
    }

    /** A new file with this name, in a folder of its own. */
    private static File copy(Context context, String name) {
        File in = new File(new File(cache(context), folder), Long.toString(System.nanoTime()));
        in.mkdirs();
        return new File(in, name);
    }

    private static String name(Context context, Uri uri) {
        String name = null;
        try (Cursor c = context.getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) name = c.getString(0);
        } catch (RuntimeException e) {
            Log.w("DuskHope", "file without a name", e);
        }
        if (name == null) name = "file";
        name = name.replace('/', '_');
        return name.isEmpty() || name.equals(".") || name.equals("..") ? "file" : name;
    }
}
