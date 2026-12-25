package app.duskhope.client;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Insets;
import android.os.Build;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/**
 * Takes what the on-screen keyboard types and hands it to the UI. NativeActivity alone only sees key
 * codes, which exist for Latin letters but not for Persian, emoji or word suggestions.
 *
 * All methods run on the main thread. android.rs makes and calls it.
 */
public final class TextInput extends View {
    // Kinds of onInput, as in android.rs.
    private static final int COMMIT = 0, COMPOSE = 1, DELETE = 2, ENTER = 3, LAYOUT = 4;

    private static native void onInput(int kind, String text, int before, int after);

    private static native void onVisible(boolean visible);

    private boolean password;

    public TextInput(Activity activity) {
        super(activity);
        setOpen(false);
        activity.addContentView(this, new ViewGroup.LayoutParams(1, 1));
        // From Android 15 on, windows reach under the system's bars and the keyboard. Padding makes
        // NativeActivity's view as small as it was before, and it tells android.rs its size.
        if (Build.VERSION.SDK_INT >= 35) {
            View content = activity.findViewById(android.R.id.content);
            content.setOnApplyWindowInsetsListener((view, insets) -> {
                Insets used = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                view.setPadding(used.left, used.top, used.right, used.bottom);
                return insets;
            });
            content.requestApplyInsets();
        }
        // Posted, so that NativeActivity has passed on the new size by then.
        getViewTreeObserver().addOnGlobalLayoutListener(() -> postDelayed(() -> onInput(LAYOUT, "", 0, 0), 50));
    }

    /** Without a text field in use this can't have the focus, or Android opens the keyboard on its own. */
    private void setOpen(boolean open) {
        setFocusable(open);
        setFocusableInTouchMode(open);
    }

    /** Not visible: another app is in front, or the screen is off. */
    @Override
    protected void onWindowVisibilityChanged(int visibility) {
        super.onWindowVisibilityChanged(visibility);
        onVisible(visibility == VISIBLE);
    }

    private InputMethodManager keyboard() {
        return (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    /** `restart` when another field has the focus, so that nothing carries over from the last one. */
    public void show(boolean password, boolean restart) {
        this.password = password;
        setOpen(true);
        requestFocus();
        if (restart) keyboard().restartInput(this);
        keyboard().showSoftInput(this, 0);
    }

    public void hide() {
        keyboard().hideSoftInputFromWindow(getWindowToken(), 0);
        setOpen(false);
    }

    public void copy(String text) {
        ClipboardManager clipboard = (ClipboardManager) getContext().getSystemService(Context.CLIPBOARD_SERVICE);
        clipboard.setPrimaryClip(ClipData.newPlainText("DuskHope", text));
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        info.inputType = InputType.TYPE_CLASS_TEXT
                | (password ? InputType.TYPE_TEXT_VARIATION_PASSWORD : InputType.TYPE_TEXT_FLAG_AUTO_CORRECT);
        info.imeOptions = EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_FULLSCREEN;
        return new Connection(this);
    }

    /** Not a full editor: it only remembers the word being composed, the UI holds the real text. */
    private static final class Connection extends BaseInputConnection {
        private String composing = "";

        Connection(View view) {
            super(view, false);
        }

        @Override
        public boolean commitText(CharSequence text, int cursor) {
            composing = "";
            getEditable().clear();
            if (text.toString().equals("\n")) onInput(ENTER, "", 0, 0);
            else onInput(COMMIT, text.toString(), 0, 0);
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int cursor) {
            super.setComposingText(text, cursor);
            composing = text.toString();
            onInput(COMPOSE, composing, 0, 0);
            return true;
        }

        @Override
        public boolean finishComposingText() {
            if (!composing.isEmpty()) commitText(composing, 1);
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            onInput(DELETE, "", before, after);
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int before, int after) {
            return deleteSurroundingText(before, after);
        }

        @Override
        public boolean performEditorAction(int action) {
            finishComposingText();
            onInput(ENTER, "", 0, 0);
            return true;
        }

        @Override
        @SuppressWarnings("deprecation")
        public boolean sendKeyEvent(KeyEvent event) {
            // Text without a key code. Native code would get the event, but not its characters.
            if (event.getAction() == KeyEvent.ACTION_MULTIPLE && event.getCharacters() != null) {
                return commitText(event.getCharacters(), 1);
            }
            return super.sendKeyEvent(event);
        }
    }
}
