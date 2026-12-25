package app.duskhope.client;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Opens invite links: passes them to android.rs, brings the app to the front and is gone. */
public final class LinkActivity extends Activity {
    /** A link that started the app, until android.rs is there to take it. */
    private static String waiting;

    private static native void onLink(String link);

    static synchronized String take() {
        String link = waiting;
        waiting = null;
        return link;
    }

    private static synchronized void open(String link) {
        try {
            onLink(link);
        } catch (UnsatisfiedLinkError e) {
            waiting = link;
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        String link = getIntent().getDataString();
        // Not when Android shows the activity again from the list of recent apps.
        if (link != null && state == null && (getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) open(link);
        startActivity(getPackageManager().getLaunchIntentForPackage(getPackageName()));
        finish();
    }
}
