package dev.applemusicrust;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.text.InputType;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.FrameLayout;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Native UI activity. Playback and the Rust audio engine live in the process
 * alongside {@link PlaybackService} and survive Activity recreation.
 */
public class MainActivity extends NativeActivity {
    private static final String TAG = "AppleMusicRust";
    private static final String KEY_ALIAS = "dev.applemusicrust.session_key";
    private static final byte[] MAGIC = "AMR2".getBytes(StandardCharsets.US_ASCII);
    private static final int GCM_IV_LEN = 12;
    private static final int GCM_TAG_BITS = 128;
    private static final int REQ_PICK_FILE = 4101;

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private volatile CountDownLatch pickLatch;
    private final AtomicReference<String> pickedPath = new AtomicReference<>(null);
    private ImeView imeView;
    private volatile boolean imeWanted = false;

    private static native void nativeCommitText(String text);
    private static native void nativeImeKey(int keycode);

    private final class ImeView extends View {
        ImeView(Context context) {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_ACTION_DONE;
            return new BaseInputConnection(this, false) {
                private final Composition composition = new Composition();

                /** Puts {@code text} where the word being composed is. */
                private void replaceComposed(CharSequence text) {
                    String typed = composition.replace(text != null ? text.toString() : "");
                    for (int i = 0; i < composition.erased(); i++) {
                        nativeImeKey(KeyEvent.KEYCODE_DEL);
                    }
                    if (!typed.isEmpty()) {
                        nativeCommitText(typed);
                    }
                }

                @Override
                public boolean setComposingText(CharSequence text, int newCursorPosition) {
                    replaceComposed(text);
                    return true;
                }

                @Override
                public boolean finishComposingText() {
                    composition.finish();
                    return true;
                }

                @Override
                public boolean commitText(CharSequence text, int newCursorPosition) {
                    replaceComposed(text);
                    composition.finish();
                    return true;
                }

                @Override
                public boolean deleteSurroundingText(int beforeLength, int afterLength) {
                    for (int i = 0; i < beforeLength; i++) {
                        nativeImeKey(KeyEvent.KEYCODE_DEL);
                    }
                    return true;
                }

                @Override
                public boolean sendKeyEvent(KeyEvent event) {
                    if (event.getAction() == KeyEvent.ACTION_DOWN) {
                        int code = event.getKeyCode();
                        if (code == KeyEvent.KEYCODE_DEL || code == KeyEvent.KEYCODE_ENTER
                                || code == KeyEvent.KEYCODE_TAB || code == KeyEvent.KEYCODE_FORWARD_DEL) {
                            nativeImeKey(code);
                            return true;
                        }
                        int ch = event.getUnicodeChar();
                        if (ch > 0) {
                            nativeCommitText(new String(Character.toChars(ch)));
                            return true;
                        }
                    }
                    return super.sendKeyEvent(event);
                }
            };
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        if (Build.VERSION.SDK_INT >= 28) {
            WindowManager.LayoutParams lp = getWindow().getAttributes();
            lp.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(lp);
        }
        super.onCreate(savedInstanceState);
        imeView = new ImeView(this);
        addContentView(imeView, new FrameLayout.LayoutParams(1, 1));
    }

    /** Called from Rust JNI to show or hide the Android soft keyboard. */
    public void keepScreenAwake(boolean awake) {
        runOnUiThread(() -> {
            if (awake) getWindow().addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            else getWindow().clearFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        });
    }

    public void showSoftKeyboard(boolean show) {
        imeWanted = show;
        mainHandler.post(() -> {
            InputMethodManager imm = getSystemService(InputMethodManager.class);
            if (imm == null || imeView == null) {
                return;
            }
            if (show) {
                imeView.setFocusable(true);
                imeView.setFocusableInTouchMode(true);
                imeView.requestFocus();
                // A tap may have moved to another place or field: the word that
                // was being composed is no longer the one before the cursor.
                imm.restartInput(imeView);
                boolean shown = imm.showSoftInput(imeView, 0);
                Log.i(TAG, "showSoftKeyboard(true) -> " + shown);
            } else {
                imm.hideSoftInputFromWindow(imeView.getWindowToken(), 0);
            }
        });
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && imeWanted) {
            showSoftKeyboard(true);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        Intent service = new Intent(this, PlaybackService.class);
        if (Build.VERSION.SDK_INT >= 26) {
            startForegroundService(service);
        } else {
            startService(service);
        }
    }

    @Override
    protected void onDestroy() {
        Log.i(TAG, "MainActivity onDestroy (isChangingConfigurations=" + isChangingConfigurations() + ")");
        if (pickLatch != null) {
            pickLatch.countDown();
        }
        super.onDestroy();
    }

    /** Called from Rust JNI to open an https/http URL in the Android browser. */
    public boolean openUrl(String url) {
        if (url == null || url.isEmpty()) {
            return false;
        }
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(intent);
            return true;
        } catch (Exception e) {
            Log.w(TAG, "openUrl failed", e);
            return false;
        }
    }

    /** Called from Rust JNI to encrypt sensitive bytes using AndroidKeyStore AES-256-GCM. */
    public byte[] protectSecret(byte[] plain) {
        if (plain == null) {
            return null;
        }
        try {
            SecretKey key = getOrCreateKey();
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.ENCRYPT_MODE, key);
            byte[] iv = cipher.getIV();
            byte[] ciphertext = cipher.doFinal(plain);
            ByteBuffer buf = ByteBuffer.allocate(MAGIC.length + iv.length + ciphertext.length);
            buf.put(MAGIC);
            buf.put(iv);
            buf.put(ciphertext);
            return buf.array();
        } catch (Exception e) {
            Log.e(TAG, "protectSecret failed", e);
            return null;
        }
    }

    /** Called from Rust JNI to decrypt bytes previously encrypted by {@link #protectSecret}. */
    public byte[] unprotectSecret(byte[] blob) {
        if (blob == null || blob.length <= MAGIC.length + GCM_IV_LEN) {
            return null;
        }
        for (int i = 0; i < MAGIC.length; i++) {
            if (blob[i] != MAGIC[i]) {
                return null;
            }
        }
        try {
            SecretKey key = getOrCreateKey();
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            GCMParameterSpec spec = new GCMParameterSpec(GCM_TAG_BITS, blob, MAGIC.length, GCM_IV_LEN);
            cipher.init(Cipher.DECRYPT_MODE, key, spec);
            int offset = MAGIC.length + GCM_IV_LEN;
            return cipher.doFinal(blob, offset, blob.length - offset);
        } catch (Exception e) {
            Log.e(TAG, "unprotectSecret failed", e);
            return null;
        }
    }

    private SecretKey getOrCreateKey() throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (ks.containsAlias(KEY_ALIAS)) {
            return ((KeyStore.SecretKeyEntry) ks.getEntry(KEY_ALIAS, null)).getSecretKey();
        }
        KeyGenerator gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        gen.init(new KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return gen.generateKey();
    }

    /**
     * Called from a background Rust thread to open Android's Storage Access Framework
     * document picker and copy the selected file into app-private storage.
     */
    public String pickFile(String mimeType) {
        CountDownLatch latch = new CountDownLatch(1);
        pickedPath.set(null);
        pickLatch = latch;
        mainHandler.post(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType(mimeType != null && !mimeType.isEmpty() ? mimeType : "*/*");
                startActivityForResult(intent, REQ_PICK_FILE);
            } catch (Exception e) {
                Log.w(TAG, "pickFile launch failed", e);
                latch.countDown();
            }
        });
        try {
            latch.await(120, TimeUnit.SECONDS);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
        return pickedPath.get();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_PICK_FILE) {
            String path = null;
            if (resultCode == Activity.RESULT_OK && data != null && data.getData() != null) {
                path = copyPickedDocument(data.getData());
            }
            pickedPath.set(path);
            CountDownLatch latch = pickLatch;
            if (latch != null) {
                latch.countDown();
            }
        }
    }

    private String copyPickedDocument(Uri uri) {
        try {
            String name = queryDisplayName(uri);
            File dir = new File(getFilesDir(), "imports");
            if (!dir.exists() && !dir.mkdirs()) {
                return null;
            }
            File dst = new File(dir, name);
            try (InputStream in = getContentResolver().openInputStream(uri);
                 FileOutputStream out = new FileOutputStream(dst)) {
                if (in == null) {
                    return null;
                }
                byte[] buf = new byte[16384];
                int n;
                while ((n = in.read(buf)) > 0) {
                    out.write(buf, 0, n);
                }
            }
            return dst.getAbsolutePath();
        } catch (Exception e) {
            Log.w(TAG, "Failed to copy picked document", e);
            return null;
        }
    }

    private String queryDisplayName(Uri uri) {
        String fallback = "imported_" + System.currentTimeMillis();
        try (Cursor cursor = getContentResolver().query(uri, null, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    String raw = cursor.getString(idx);
                    if (raw != null && !raw.isEmpty()) {
                        return new File(raw).getName();
                    }
                }
            }
        } catch (Exception ignored) {
        }
        return fallback;
    }

    /** Called from Rust JNI to read plain text from the Android clipboard. */
    public String getClipboardText() {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            return readClipboardOnMainThread();
        }
        AtomicReference<String> result = new AtomicReference<>("");
        CountDownLatch latch = new CountDownLatch(1);
        mainHandler.post(() -> {
            try {
                result.set(readClipboardOnMainThread());
            } finally {
                latch.countDown();
            }
        });
        try {
            latch.await(500, TimeUnit.MILLISECONDS);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
        return result.get();
    }

    /** Called from Rust JNI to write plain text to the Android clipboard. */
    public void setClipboardText(String text) {
        String safe = text != null ? text : "";
        if (Looper.myLooper() == Looper.getMainLooper()) {
            writeClipboardOnMainThread(safe);
            return;
        }
        mainHandler.post(() -> writeClipboardOnMainThread(safe));
    }

    private String readClipboardOnMainThread() {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        if (cm == null || !cm.hasPrimaryClip()) {
            return "";
        }
        ClipData clip = cm.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            return "";
        }
        CharSequence seq = clip.getItemAt(0).coerceToText(this);
        return seq != null ? seq.toString() : "";
    }

    private void writeClipboardOnMainThread(String text) {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        if (cm != null) {
            cm.setPrimaryClip(ClipData.newPlainText("Soundjam", text));
        }
    }
}
