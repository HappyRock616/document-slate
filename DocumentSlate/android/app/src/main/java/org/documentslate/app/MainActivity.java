package org.documentslate.app;

import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.print.PrintManager;
import android.provider.OpenableColumns;
import android.util.Log;

import com.google.androidgamesdk.GameActivity;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;

/**
 * Thin Java shell around the Rust app.
 * GameActivity loads libdocument_slate.so (see android.app.lib_name in the manifest)
 * and gives the on-screen keyboard a proper text connection.
 * Public methods here are called from Rust over JNI (src/android_print.rs).
 *
 * Opening files: Android hands apps a content:// address, not a file path. This class reads
 * the bytes (on a background thread) and parks them until Rust collects them with
 * takePendingName() / takePendingBytes(). Two ways in:
 *  - "Open with" / tapping a file in another app: an ACTION_VIEW intent (onCreate / onNewIntent).
 *  - The app's Open button: openDocumentPicker() shows Android's own file picker.
 */
public class MainActivity extends GameActivity {
    private static final String TAG = "DocumentSlate";
    private static final int PICK_DOCUMENT = 1;
    private static final int CREATE_DOCUMENT = 2;
    private static final int PICK_IMAGE = 3;
    private static final int PICK_ID_FILE = 4;
    private static final int CREATE_COPY = 5;
    private static final int CONFIRM_CREDENTIAL = 6;
    /** Refuse files bigger than this, so a huge file can't run the phone out of memory. */
    private static final long MAX_BYTES = 200L * 1024 * 1024;

    private final Object pendingLock = new Object();
    private String pendingName;
    private String pendingUri;
    private byte[] pendingBytes;
    private String pendingError;

    // ---- Back button / back gesture -------------------------------------------------------
    // We always catch "back" ourselves:
    //  - document open  -> raise a flag; Rust closes search / returns to the start screen.
    //  - start screen   -> send the app to the background (like Home) instead of finishing it.
    //    Finishing would destroy the activity while the process lives on, and the Rust side
    //    (android-activity) can't start again inside the same process: relaunching would hang
    //    on the splash screen.
    // Android 13+ delivers the back gesture through OnBackInvokedCallback, older versions as
    // KEYCODE_BACK.
    private volatile boolean backHandled;
    private volatile boolean backPressed;

    /** Called from Rust: true while a document is open (back = close document). */
    public void setBackHandled(boolean on) {
        backHandled = on;
    }

    /** Called from Rust: was back pressed since the last call? */
    public boolean takeBackPressed() {
        boolean b = backPressed;
        backPressed = false;
        return b;
    }

    private void onBack() {
        if (backHandled) {
            backPressed = true;
        } else {
            moveTaskToBack(true);
        }
    }

    private void registerBackCallback() {
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::onBack);
        }
    }

    @Override
    public boolean dispatchKeyEvent(android.view.KeyEvent e) {
        if (e.getKeyCode() == android.view.KeyEvent.KEYCODE_BACK) {
            if (e.getAction() == android.view.KeyEvent.ACTION_UP) {
                onBack();
            }
            return true;
        }
        return super.dispatchKeyEvent(e);
    }

    // ---- Share ----------------------------------------------------------------------------

    /**
     * Called from Rust: offer a file (written by Rust under files/share/) to other apps through
     * Android's share sheet. FileProvider gives the receiving app temporary read access only.
     */
    public void shareFile(String path, String mime) {
        runOnUiThread(() -> {
            try {
                java.io.File f = new java.io.File(path);
                Uri uri = androidx.core.content.FileProvider.getUriForFile(this, getPackageName() + ".files", f);
                Intent send = new Intent(Intent.ACTION_SEND);
                send.setType(mime);
                send.putExtra(Intent.EXTRA_STREAM, uri);
                send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(Intent.createChooser(send, f.getName()));
            } catch (RuntimeException e) {
                Log.w(TAG, "share failed: " + e);
            }
        });
    }

    /** Open a file under files/share/ in the app that handles its type (a .vcf: the contacts
     *  app, which asks where to add the contact). False when no app takes it. */
    public boolean viewFile(String path, String mime) {
        java.io.File f = new java.io.File(path);
        Uri uri;
        try {
            uri = androidx.core.content.FileProvider.getUriForFile(this, getPackageName() + ".files", f);
        } catch (RuntimeException e) {
            Log.w(TAG, "view failed: " + e);
            return false;
        }
        Intent view = new Intent(Intent.ACTION_VIEW);
        view.setDataAndType(uri, mime);
        view.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        // This app opens any text file itself: leave it out, so the card goes to the contacts app.
        java.util.List<android.content.ComponentName> others = new java.util.ArrayList<>();
        java.util.List<android.content.ComponentName> excluded = new java.util.ArrayList<>();
        for (android.content.pm.ResolveInfo r : getPackageManager().queryIntentActivities(view, 0)) {
            android.content.ComponentName c = new android.content.ComponentName(r.activityInfo.packageName, r.activityInfo.name);
            (r.activityInfo.packageName.equals(getPackageName()) ? excluded : others).add(c);
        }
        if (others.isEmpty()) {
            return false;
        }
        // Office apps open any text file too: when a contacts app (one that makes new contacts)
        // is among them, only contacts apps are offered.
        java.util.Set<String> contactApps = new java.util.HashSet<>();
        Intent insert = new Intent(Intent.ACTION_INSERT).setType(android.provider.ContactsContract.Contacts.CONTENT_TYPE);
        for (android.content.pm.ResolveInfo r : getPackageManager().queryIntentActivities(insert, 0)) {
            contactApps.add(r.activityInfo.packageName);
        }
        java.util.List<android.content.ComponentName> contacts = new java.util.ArrayList<>();
        for (android.content.ComponentName c : others) {
            if (contactApps.contains(c.getPackageName())) contacts.add(c);
            else excluded.add(c);
        }
        if (contacts.isEmpty()) {
            excluded.removeAll(others);
        } else {
            others = contacts;
        }
        final Intent open;
        if (others.size() == 1) {
            view.setComponent(others.get(0));
            open = view;
        } else {
            open = Intent.createChooser(view, f.getName());
            open.putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS, excluded.toArray(new android.content.ComponentName[0]));
        }
        runOnUiThread(() -> {
            try {
                startActivity(open);
            } catch (RuntimeException e) {
                Log.w(TAG, "view failed: " + e);
            }
        });
        return true;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // Started with a physical keyboard in use, Android would lay its focus highlight (a white
        // tint) over the whole app, and keep it there.
        if (mSurfaceView != null) mSurfaceView.setDefaultFocusHighlightEnabled(false);
        registerBackCallback();
        // A scan interrupted by the app closing may have left a file in the cache, or photos.
        new Thread(() -> {
            emptyImportCache();
            removeLeftoverPhotos();
        }, "scan-clean").start();
        handleViewIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        // This closed the scan camera if it was open: its pages go into the scan first.
        pendingImages.addAll(ScanCameraActivity.takeUnfinished());
        handleViewIntent(intent);
    }

    private void handleViewIntent(Intent intent) {
        if (intent != null && Intent.ACTION_VIEW.equals(intent.getAction()) && intent.getData() != null) {
            readInBackground(intent.getData());
        }
    }

    /** Called from Rust: show Android's file picker for the document types above. */
    public void openDocumentPicker() {
        openDocumentPickerAt(null);
    }

    /** The file picker, starting in the folder `initialUri` (a DocumentsContract URI) if given. */
    public void openDocumentPickerAt(String initialUri) {
        pickerOpen = true;
        runOnUiThread(() -> {
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            // Ask for read + write access that survives restarts, so Recent files can reopen it
            // later and Save can write changes back to the same file.
            pick.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            pick.setType("*/*");
            // Any file: the engines read many more formats than MIME types can list (any text
            // file, templates, macro-enabled files), and Android often labels them wrongly.
            // Rust picks the app by extension/content and says so if it can't open one.
            if (initialUri != null && android.os.Build.VERSION.SDK_INT >= 26) {
                pick.putExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, android.net.Uri.parse(initialUri));
            }
            try {
                startActivityForResult(pick, PICK_DOCUMENT);
            } catch (android.content.ActivityNotFoundException e) {
                pickerOpen = false;
                Log.w(TAG, "no file picker: " + e);
            }
        });
    }

    // ---- All files access ("full" flavor only) --------------------------------------------
    // The full flavor (GitHub / F-Droid) declares MANAGE_EXTERNAL_STORAGE, so the folder tabs can
    // list folders inside the app once the user turns "All files access" on in Android's
    // settings. The Play flavor has no such permission and always uses the picker.

    private volatile boolean allFilesGranted;

    /** Called from Rust: this build can list folders itself (full flavor on Android 11+). */
    public boolean hasAllFilesFlavor() {
        return BuildConfig.ALL_FILES && android.os.Build.VERSION.SDK_INT >= 30;
    }

    /** Called from Rust: has the user granted "All files access"? Re-checked on every resume. */
    public boolean hasAllFilesAccess() {
        return allFilesGranted;
    }

    private void refreshAllFilesAccess() {
        allFilesGranted = hasAllFilesFlavor() && android.os.Environment.isExternalStorageManager();
    }

    @Override
    protected void onResume() {
        super.onResume();
        refreshAllFilesAccess();
    }

    /** Called from Rust: Android's "All files access" switch for this app. */
    public void openAllFilesSettings() {
        if (!hasAllFilesFlavor()) {
            return;
        }
        runOnUiThread(() -> {
            try {
                Intent i = new Intent(android.provider.Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                        Uri.parse("package:" + getPackageName()));
                startActivity(i);
            } catch (android.content.ActivityNotFoundException e) {
                // Some phones only have the list of all apps.
                try {
                    startActivity(new Intent(android.provider.Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                } catch (android.content.ActivityNotFoundException e2) {
                    Log.w(TAG, "no all-files settings screen: " + e2);
                }
            }
        });
    }

    /** Called from Rust after a save by path: tell Android's media index the file changed. */
    public void scanFile(String path) {
        android.media.MediaScannerConnection.scanFile(this, new String[]{path}, null, null);
    }

    /** True while the document picker is on screen (the folder tab that opened it stays lit). */
    private volatile boolean pickerOpen;

    public boolean isPickerOpen() {
        return pickerOpen;
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == PICK_DOCUMENT) {
            pickerOpen = false;
        }
        if (requestCode == CREATE_DOCUMENT) {
            finishSaveAs(resultCode, data);
            return;
        }
        if (requestCode == PICK_IMAGE) {
            finishPickImage(resultCode, data);
            return;
        }
        if (requestCode == TAKE_PHOTO) {
            finishTakePhoto(resultCode, data);
            return;
        }
        if (requestCode == PICK_SCAN_FILES) {
            finishPickScanFiles(resultCode, data);
            return;
        }
        if (requestCode == PICK_ID_FILE) {
            finishPickIdFile(resultCode, data);
            return;
        }
        if (requestCode == CREATE_COPY) {
            finishSaveCopy(resultCode, data);
            return;
        }
        if (requestCode == CONFIRM_CREDENTIAL) {
            authResult = resultCode == RESULT_OK ? "ok" : "!cancelled";
            return;
        }
        if (requestCode == PICK_DOCUMENT && resultCode == RESULT_OK && data != null && data.getData() != null) {
            Uri uri = data.getData();
            try {
                getContentResolver().takePersistableUriPermission(uri,
                        Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            } catch (SecurityException e) {
                // Some providers only allow reading; keep read access at least.
                try {
                    getContentResolver().takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                } catch (SecurityException e2) {
                    Log.w(TAG, "no lasting access to " + uri + ": " + e2);
                }
            }
            readInBackground(uri);
        }
    }

    // ---- Insert › Picture -----------------------------------------------------------------
    // Android's image picker; the chosen image is copied into the app's private folder
    // (files/insert/) and Rust inserts it from there with the engine's insert.picture.
    // A queue: Scan Slate's import can hand over several files at once.
    private final java.util.concurrent.ConcurrentLinkedQueue<String> pendingImages = new java.util.concurrent.ConcurrentLinkedQueue<>();

    /** Called from Rust: show Android's image picker. The copy arrives via takePendingImage(). */
    public void pickImage() {
        runOnUiThread(() -> {
            Intent pick = new Intent(Intent.ACTION_GET_CONTENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            pick.setType("image/*");
            pick.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"image/png", "image/jpeg", "image/gif", "image/bmp", "image/webp"});
            startActivityForResult(pick, PICK_IMAGE);
        });
    }

    private void finishPickImage(int resultCode, Intent data) {
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            return;
        }
        Uri uri = data.getData();
        new Thread(() -> {
            String mime = getContentResolver().getType(uri);
            String ext = mime == null ? "png" : mime.substring(mime.indexOf('/') + 1).replace("jpeg", "jpg");
            java.io.File dir = new java.io.File(getFilesDir(), "insert");
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
            java.io.File out = new java.io.File(dir, "picture-" + System.currentTimeMillis() + "." + ext);
            try (InputStream in = getContentResolver().openInputStream(uri);
                 java.io.OutputStream os = new java.io.FileOutputStream(out)) {
                if (in == null) {
                    throw new IOException("could not open the picture");
                }
                byte[] buf = new byte[64 * 1024];
                long total = 0;
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > 50L * 1024 * 1024) {
                        throw new IOException("picture is larger than 50 MB");
                    }
                    os.write(buf, 0, n);
                }
                pendingImages.add(out.getAbsolutePath());
            } catch (IOException | SecurityException e) {
                Log.w(TAG, "picture failed: " + e);
            }
        }, "pick-image").start();
    }

    // ---- Scan Slate › Camera ---------------------------------------------------------------
    // ScanCameraActivity takes one or more pages and keeps them as files/scan/photo-….jpg. On Done
    // each path arrives like a picked picture, with the page's paper size on a second line; Rust
    // reads the file and removes it.
    private static final int TAKE_PHOTO = 7;

    /**
     * Called from Rust: open the scan camera. `pages`: how many pages the scan has already;
     * `size`: the paper size to start with. The photos arrive via takePendingImage().
     */
    public void takePhoto(int pages, String size) {
        runOnUiThread(() -> startActivityForResult(new Intent(this, ScanCameraActivity.class)
                .putExtra(ScanCameraActivity.EXTRA_PAGES, pages)
                .putExtra(ScanCameraActivity.EXTRA_SIZE, size), TAKE_PHOTO));
    }

    private void finishTakePhoto(int resultCode, Intent data) {
        if (resultCode != RESULT_OK || data == null) {
            // Nothing after Discard; the pages if Android closed the camera screen.
            pendingImages.addAll(ScanCameraActivity.takeUnfinished());
            return;
        }
        java.util.ArrayList<String> paths = data.getStringArrayListExtra(ScanCameraActivity.EXTRA_PATHS);
        java.util.ArrayList<String> sizes = data.getStringArrayListExtra(ScanCameraActivity.EXTRA_SIZES);
        if (paths == null || sizes == null || paths.size() != sizes.size()) {
            return;
        }
        for (int i = 0; i < paths.size(); i++) {
            pendingImages.add(paths.get(i) + "\n" + sizes.get(i));
        }
    }

    /** Photos left behind when Android closed the app in the middle of a scan: remove them. */
    private void removeLeftoverPhotos() {
        java.io.File[] left = new java.io.File(getFilesDir(), "scan").listFiles((d, name) -> name.startsWith("photo-"));
        for (java.io.File f : left == null ? new java.io.File[0] : left) {
            //noinspection ResultOfMethodCallIgnored
            f.delete();
        }
    }

    // ---- Scan Slate › Import ---------------------------------------------------------------
    // Saved pictures and PDFs, several at once, through Android's file picker (no storage
    // permission). They are copied ONE AT A TIME into a single cache file, files/scan/import-cache,
    // so the app never holds more than one imported file: each copy overwrites the last. Rust
    // takes the path (takePendingImage), reads the bytes into memory and empties the file; the
    // next takePendingImage call tells the copier the cache is free for the next file. A failed
    // copy is emptied at once. The cache is emptied at app start too.
    private static final int PICK_SCAN_FILES = 8;
    private static final String IMPORT_CACHE = "import-cache";
    /** Released when the cache file may be overwritten with the next import. */
    private final java.util.concurrent.Semaphore importCacheFree = new java.util.concurrent.Semaphore(1);
    /** The cache's path was handed to Rust and not yet confirmed as read. */
    private volatile boolean importCacheOut = false;

    private java.io.File importCache() {
        java.io.File dir = new java.io.File(getFilesDir(), "scan");
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        return new java.io.File(dir, IMPORT_CACHE);
    }

    /** Empty the cache file (truncate to zero bytes): nothing imported stays on the phone. */
    private void emptyImportCache() {
        java.io.File f = importCache();
        if (f.length() > 0) {
            try (java.io.FileOutputStream os = new java.io.FileOutputStream(f)) {
                os.flush();
            } catch (IOException e) {
                Log.w(TAG, "could not empty the import cache: " + e);
            }
        }
    }

    /** Called from Rust: pick pictures and PDFs for Scan Slate. */
    public void pickScanFiles() {
        runOnUiThread(() -> {
            Intent pick = new Intent(Intent.ACTION_GET_CONTENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            pick.setType("*/*");
            pick.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"image/jpeg", "image/png", "image/webp", "image/heic", "image/heif", "application/pdf"});
            pick.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            startActivityForResult(pick, PICK_SCAN_FILES);
        });
    }

    private void finishPickScanFiles(int resultCode, Intent data) {
        if (resultCode != RESULT_OK || data == null) {
            return;
        }
        java.util.List<Uri> uris = new java.util.ArrayList<>();
        if (data.getClipData() != null) {
            for (int i = 0; i < data.getClipData().getItemCount(); i++) {
                uris.add(data.getClipData().getItemAt(i).getUri());
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        new Thread(() -> {
            for (Uri uri : uris) {
                try {
                    importCacheFree.acquire(); // wait until Rust has read the previous file
                } catch (InterruptedException e) {
                    return;
                }
                if (copyToImportCache(uri)) {
                    // Queue first, then mark: takePendingImage frees the cache only once the
                    // path has left the queue.
                    pendingImages.add(importCache().getAbsolutePath());
                    importCacheOut = true;
                } else {
                    emptyImportCache();
                    importCacheFree.release();
                }
            }
        }, "scan-import").start();
    }

    /** Copy one picked file over the cache file. False (and a log line) when it fails. */
    private boolean copyToImportCache(Uri uri) {
        try (InputStream in = getContentResolver().openInputStream(uri);
             java.io.OutputStream os = new java.io.FileOutputStream(importCache())) {
            if (in == null) {
                throw new IOException("could not open the file");
            }
            byte[] buf = new byte[64 * 1024];
            long total = 0;
            int n;
            while ((n = in.read(buf)) > 0) {
                total += n;
                if (total > 100L * 1024 * 1024) {
                    throw new IOException("file is larger than 100 MB");
                }
                os.write(buf, 0, n);
            }
            return true;
        } catch (IOException | SecurityException e) {
            Log.w(TAG, "scan import failed: " + e);
            return false;
        }
    }

    /** Called from Rust (every frame while editing): path of a picked picture or imported file
     *  (then cleared), or null. Rust reads a returned file before it calls again, so a call
     *  after the import cache was handed out means the cache is free for the next file. */
    public String takePendingImage() {
        if (importCacheOut && !pendingImages.contains(importCache().getAbsolutePath())) {
            importCacheOut = false;
            emptyImportCache(); // Rust empties it too; this covers a read that failed
            importCacheFree.release();
        }
        return pendingImages.poll();
    }

    // ---- Save as / Export: Android's "save to" screen --------------------------------------
    // Rust writes the new file to a temporary path first; after the user picks where it goes,
    // Java copies it there and reports the new address (or an error / "cancelled").
    private String saveSource;
    private volatile String savedUri;
    private volatile String savedName;
    private volatile String saveError;

    /** Called from Rust: show the "save to" screen for a file Rust already wrote to sourcePath. */
    public void saveAsPicker(String suggestedName, String mime, String sourcePath, String initialUri) {
        runOnUiThread(() -> {
            saveSource = sourcePath;
            Intent create = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            create.addCategory(Intent.CATEGORY_OPENABLE);
            create.setType(mime);
            create.putExtra(Intent.EXTRA_TITLE, suggestedName);
            // Start in the folder of the document being saved (the picker ignores addresses it
            // can't place, e.g. files that came from another app).
            if (initialUri != null) {
                create.putExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, Uri.parse(initialUri));
            }
            create.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            startActivityForResult(create, CREATE_DOCUMENT);
        });
    }

    private void finishSaveAs(int resultCode, Intent data) {
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            saveError = "cancelled";
            return;
        }
        Uri uri = data.getData();
        try {
            getContentResolver().takePersistableUriPermission(uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        } catch (SecurityException e) {
            Log.w(TAG, "no lasting access to " + uri + ": " + e);
        }
        String source = saveSource;
        new Thread(() -> {
            String err = writeUri(uri.toString(), source);
            if (err != null) {
                saveError = err;
            } else {
                savedName = displayName(uri);
                savedUri = uri.toString();
            }
        }, "save-as").start();
    }

    /**
     * Called from Rust: first Save of a new document. Writes it straight into the phone's
     * Documents folder (MediaStore, no permission needed on Android 10+), keeping the name or
     * letting Android add " (1)" if it's taken. Older Android: the "save to" screen instead.
     * The outcome arrives through takeSaveResult(), like a Save as.
     */
    public void saveToDocuments(String name, String mime, String sourcePath) {
        if (android.os.Build.VERSION.SDK_INT < 29) {
            saveAsPicker(name, mime, sourcePath, null);
            return;
        }
        new Thread(() -> {
            try {
                android.content.ContentValues v = new android.content.ContentValues();
                v.put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, name);
                v.put(android.provider.MediaStore.MediaColumns.MIME_TYPE, mime);
                v.put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, android.os.Environment.DIRECTORY_DOCUMENTS + "/");
                Uri uri = getContentResolver().insert(
                        android.provider.MediaStore.Files.getContentUri(android.provider.MediaStore.VOLUME_EXTERNAL_PRIMARY), v);
                if (uri == null) {
                    saveError = "Android refused a new file in Documents";
                    return;
                }
                String err = writeUri(uri.toString(), sourcePath);
                if (err != null) {
                    getContentResolver().delete(uri, null, null);
                    saveError = err;
                } else {
                    savedName = displayName(uri);
                    savedUri = uri.toString();
                }
            } catch (RuntimeException e) {
                saveError = String.valueOf(e.getMessage());
            }
        }, "save-documents").start();
    }

    /** Called from Rust: "uri\nname" of a finished Save as, "!error" (incl. "!cancelled"), or null. */
    public String takeSaveResult() {
        String e = saveError;
        if (e != null) {
            saveError = null;
            return "!" + e;
        }
        String u = savedUri;
        if (u != null) {
            savedUri = null;
            return u + "\n" + savedName;
        }
        return null;
    }

    /**
     * Called from Rust: reopen a document by its content:// address (Recent files).
     * Works while Android still grants access (always for files picked with Open; files that
     * came from another app's "Open with" may lose access after a restart).
     */
    public void openUri(String uri) {
        readInBackground(Uri.parse(uri));
    }

    private void readInBackground(Uri uri) {
        new Thread(() -> {
            String name = displayName(uri);
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) {
                    throw new IOException("could not open " + name);
                }
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] buf = new byte[64 * 1024];
                long total = 0;
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > MAX_BYTES) {
                        throw new IOException(name + " is larger than 200 MB");
                    }
                    out.write(buf, 0, n);
                }
                synchronized (pendingLock) {
                    pendingName = name;
                    pendingUri = uri.toString();
                    pendingBytes = out.toByteArray();
                    pendingError = null;
                }
            } catch (SecurityException e) {
                // Android withdrew access (a Recent file that came from another app, or whose
                // permission expired). "noaccess" + newline + uri lets Rust explain and drop it
                // from Recent.
                Log.w(TAG, "open failed: " + e);
                synchronized (pendingLock) {
                    pendingError = "noaccess\n" + uri;
                }
            } catch (IOException e) {
                Log.w(TAG, "open failed: " + e);
                synchronized (pendingLock) {
                    pendingError = String.valueOf(e.getMessage());
                }
            }
        }, "open-document").start();
    }

    /** File name as the user sees it (the engine uses the extension to pick the reader). */
    private String displayName(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                String s = c.getString(0);
                if (s != null && !s.isEmpty()) {
                    return s;
                }
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "display name: " + e);
        }
        String last = uri.getLastPathSegment();
        return last != null ? last : "document";
    }

    /** Called from Rust: name of a file waiting to be opened, or null. Call before takePendingBytes(). */
    public String takePendingName() {
        synchronized (pendingLock) {
            return pendingBytes != null ? pendingName : null;
        }
    }

    /** Called from Rust: content:// address of the waiting file (for Recent files), or null. */
    public String takePendingUri() {
        synchronized (pendingLock) {
            return pendingBytes != null ? pendingUri : null;
        }
    }

    /** Called from Rust: true if the app was launched to open a file ("Open with"), so skip the start screen. */
    public boolean launchedWithFile() {
        Intent i = getIntent();
        return i != null && Intent.ACTION_VIEW.equals(i.getAction()) && i.getData() != null;
    }

    /** Called from Rust: the waiting file's bytes (then cleared), or null. */
    public byte[] takePendingBytes() {
        synchronized (pendingLock) {
            byte[] b = pendingBytes;
            pendingBytes = null;
            return b;
        }
    }

    /** Called from Rust: a reading error to show (then cleared), or null. */
    public String takePendingError() {
        synchronized (pendingLock) {
            String e = pendingError;
            pendingError = null;
            return e;
        }
    }

    /**
     * Called from Rust. Height in pixels of the system bars at the top
     * (status bar, camera cut-out). Android 15+ draws apps edge-to-edge, so the app must keep
     * its own top bar clear of these.
     */
    public int topInsetPx() {
        android.view.View decor = getWindow().getDecorView();
        android.view.WindowInsets insets = decor.getRootWindowInsets();
        if (insets == null) {
            return 0;
        }
        return insets.getInsets(android.view.WindowInsets.Type.systemBars()
                | android.view.WindowInsets.Type.displayCutout()).top;
    }

    /**
     * Called from Rust (Save): copy a file Rust just wrote over the document at a content://
     * address. Returns null on success, or a short error message.
     * "wt" = write + truncate, so a shorter new version leaves no old bytes at the end.
     */
    public String writeUri(String uri, String path) {
        try (InputStream in = new java.io.FileInputStream(path);
             java.io.OutputStream out = getContentResolver().openOutputStream(Uri.parse(uri), "wt")) {
            if (out == null) {
                return "could not open the file for writing";
            }
            byte[] buf = new byte[64 * 1024];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
            }
            return null;
        } catch (IOException | SecurityException | IllegalArgumentException e) {
            Log.w(TAG, "save failed: " + e);
            return e instanceof SecurityException ? "no permission to change this file" : String.valueOf(e.getMessage());
        }
    }

    /**
     * Called from Rust: height in pixels covered at the bottom (on-screen keyboard when open,
     * else the navigation bar), so the edit toolbar can sit just above it.
     */
    public int bottomInsetPx() {
        android.view.WindowInsets insets = getWindow().getDecorView().getRootWindowInsets();
        if (insets == null) {
            return 0;
        }
        return insets.getInsets(android.view.WindowInsets.Type.ime()
                | android.view.WindowInsets.Type.navigationBars()).bottom;
    }

    /**
     * Called from Rust: dark status-bar icons (clock, battery) on light backgrounds,
     * light icons on dark or coloured ones.
     */
    public void setDarkStatusIcons(boolean dark) {
        runOnUiThread(() -> {
            android.view.WindowInsetsController c = getWindow().getInsetsController();
            if (c != null) {
                int flag = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
                c.setSystemBarsAppearance(dark ? flag : 0, flag);
            }
        });
    }

    /** Called from Rust after the keyboard type changed (code view turns suggestions off): the
     *  keyboard only reads the new type when its input connection restarts. */
    public void restartIme() {
        runOnUiThread(() -> {
            android.view.inputmethod.InputMethodManager imm =
                    (android.view.inputmethod.InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null && mSurfaceView != null) imm.restartInput(mSurfaceView);
        });
    }

    /** Called from Rust: keep the screen on (preference "keep screen on", while a document is open). */
    public void setKeepScreenOn(boolean on) {
        runOnUiThread(() -> {
            int flag = android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON;
            if (on) getWindow().addFlags(flag); else getWindow().clearFlags(flag);
        });
    }

    /** Called from Rust. Opens Android's system print dialog. */
    public void printPdf(String path, String jobName) {
        runOnUiThread(() -> {
            PrintManager pm = (PrintManager) getSystemService(Context.PRINT_SERVICE);
            pm.print(jobName, new PdfPrintAdapter(path, jobName), null);
        });
    }

    // ---- Links ----------------------------------------------------------------------------

    /**
     * Called from Rust: open a link. Web links go to the default browser (never an app that
     * claims the address); mailto:, tel:, geo: go to the app Android picks for them. Returns null,
     * or why it failed.
     */
    public String openLink(String url) {
        Uri uri = Uri.parse(url);
        String scheme = uri.getScheme() == null ? "" : uri.getScheme().toLowerCase(java.util.Locale.ROOT);
        Intent view;
        switch (scheme) {
            case "http":
            case "https":
                view = new Intent(Intent.ACTION_VIEW, uri);
                view.addCategory(Intent.CATEGORY_BROWSABLE);
                // The user's default browser: what a plain web address resolves to (an app that
                // claims this particular site, e.g. a maps or video app, is skipped).
                String browser = defaultBrowser();
                if (browser != null) {
                    view.setPackage(browser);
                }
                break;
            case "tel":
                view = new Intent(Intent.ACTION_DIAL, uri);
                break;
            case "mailto":
            case "geo":
            case "sms":
            case "smsto":
                view = new Intent(Intent.ACTION_VIEW, uri);
                break;
            default:
                return "links of this kind can't be opened";
        }
        view.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        final Intent first = view;
        runOnUiThread(() -> {
            try {
                startActivity(first);
            } catch (RuntimeException e) {
                // No app answers the browser selector (rare): let Android choose any web viewer.
                try {
                    Intent plain = new Intent(Intent.ACTION_VIEW, uri);
                    plain.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    startActivity(plain);
                } catch (RuntimeException e2) {
                    Log.w(TAG, "no app to open " + scheme + " link: " + e2);
                    linkError = "No app on this phone can open that link";
                }
            }
        });
        return null;
    }

    private volatile String linkError;

    /** Package of the default browser, or null when none is set (Android then shows its chooser). */
    private String defaultBrowser() {
        Intent probe = new Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com/"));
        probe.addCategory(Intent.CATEGORY_BROWSABLE);
        android.content.pm.ResolveInfo ri = getPackageManager().resolveActivity(probe, android.content.pm.PackageManager.MATCH_DEFAULT_ONLY);
        if (ri == null || ri.activityInfo == null) {
            return null;
        }
        String pkg = ri.activityInfo.packageName;
        // "android" = the system chooser: no default browser chosen yet.
        return "android".equals(pkg) ? null : pkg;
    }

    /** Called from Rust: why the last openLink failed on the UI thread, once. */
    public String takeLinkError() {
        String e = linkError;
        linkError = null;
        return e;
    }

    // ---- Clipboard ------------------------------------------------------------------------

    /** Most characters handed to the clipboard: Android refuses more than about 1 MB (2 bytes each). */
    private static final int CLIP_MAX = 400_000;

    /**
     * Called from Rust: put text on the clipboard, with the same text as HTML when it has
     * formatting. 0 = too big (nothing copied), 1 = copied, 2 = copied and Android shows its own
     * preview of it (Android 13 and later).
     */
    public int clipPut(String text, String html) {
        android.content.ClipboardManager cm = (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (cm == null || text.length() > CLIP_MAX) {
            return 0;
        }
        boolean rich = html != null && text.length() + html.length() <= CLIP_MAX;
        try {
            cm.setPrimaryClip(rich
                    ? android.content.ClipData.newHtmlText("Document Slate", text, html)
                    : android.content.ClipData.newPlainText("Document Slate", text));
        } catch (RuntimeException e) {
            return 0;
        }
        return android.os.Build.VERSION.SDK_INT >= 33 ? 2 : 1;
    }

    /** Called from Rust: {text, HTML or null} from the clipboard, or null when it holds no text. */
    public String[] clipGet() {
        try {
            android.content.ClipboardManager cm = (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            android.content.ClipData clip = cm == null ? null : cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return null;
            }
            android.content.ClipData.Item item = clip.getItemAt(0);
            String html = item.getHtmlText();
            CharSequence text = item.getText();
            if (text == null && html != null) {
                text = item.coerceToText(this);
            }
            return text == null ? null : new String[] {text.toString(), html};
        } catch (RuntimeException e) {
            return null;
        }
    }

    // ---- Screen lock confirmation (digital IDs) ------------------------------------------
    // Rust asks for the user's fingerprint / face / PIN / pattern / password before a digital
    // ID's key is created or used; the Keystore keys then work for SecureKeys.AUTH_SECONDS.

    private volatile String authResult;

    /** Called from Rust: has the phone a screen lock (PIN, pattern, password)? Keys need one. */
    public boolean deviceSecure() {
        android.app.KeyguardManager km = (android.app.KeyguardManager) getSystemService(Context.KEYGUARD_SERVICE);
        return km != null && km.isDeviceSecure();
    }

    /** Called from Rust: show the system unlock prompt. The outcome arrives via takeAuthResult(). */
    @SuppressWarnings("deprecation")
    public void authenticate(String title, String subtitle) {
        authResult = null;
        runOnUiThread(() -> {
            try {
                if (android.os.Build.VERSION.SDK_INT >= 28) {
                    android.hardware.biometrics.BiometricPrompt.Builder b = new android.hardware.biometrics.BiometricPrompt.Builder(this)
                            .setTitle(title)
                            .setSubtitle(subtitle);
                    if (android.os.Build.VERSION.SDK_INT >= 30) {
                        b.setAllowedAuthenticators(android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_STRONG
                                | android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL);
                    } else {
                        b.setDeviceCredentialAllowed(true);
                    }
                    b.build().authenticate(new android.os.CancellationSignal(), getMainExecutor(),
                            new android.hardware.biometrics.BiometricPrompt.AuthenticationCallback() {
                                @Override
                                public void onAuthenticationSucceeded(android.hardware.biometrics.BiometricPrompt.AuthenticationResult r) {
                                    authResult = "ok";
                                }

                                @Override
                                public void onAuthenticationError(int code, CharSequence msg) {
                                    boolean cancelled = code == android.hardware.biometrics.BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED
                                            || code == android.hardware.biometrics.BiometricPrompt.BIOMETRIC_ERROR_CANCELED;
                                    authResult = cancelled ? "!cancelled" : "!" + msg;
                                }
                            });
                } else {
                    android.app.KeyguardManager km = (android.app.KeyguardManager) getSystemService(Context.KEYGUARD_SERVICE);
                    Intent i = km == null ? null : km.createConfirmDeviceCredentialIntent(title, subtitle);
                    if (i == null) {
                        authResult = "!nolock";
                    } else {
                        startActivityForResult(i, CONFIRM_CREDENTIAL);
                    }
                }
            } catch (RuntimeException e) {
                authResult = "!" + e.getMessage();
            }
        });
    }

    /** Called from Rust: "ok", "!cancelled", "!message", or null while the prompt is up. */
    public String takeAuthResult() {
        String r = authResult;
        authResult = null;
        return r;
    }

    public boolean ksImport(String alias, byte[] pkcs8, String family, byte[] certDer) {
        return SecureKeys.importKey(alias, pkcs8, family, certDer);
    }

    public byte[] ksGenerate(String alias) {
        return SecureKeys.generateRsa(alias);
    }

    public byte[] ksSign(String alias, String digest, byte[] msg) {
        return SecureKeys.sign(alias, digest, msg);
    }

    public boolean ksHas(String alias) {
        return SecureKeys.has(alias);
    }

    public boolean ksDelete(String alias) {
        return SecureKeys.delete(alias);
    }

    public String ksError() {
        String e = SecureKeys.lastError;
        SecureKeys.lastError = null;
        return e;
    }

    // ---- Pick a digital ID file (.p12 / .pfx) ---------------------------------------------
    // Separate from the document picker: the bytes go to Rust's digital-ID import, not the viewer.

    private volatile byte[] pendingIdBytes;
    private volatile String pendingIdName;

    public void pickIdFile() {
        runOnUiThread(() -> {
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            pick.setType("*/*");
            startActivityForResult(pick, PICK_ID_FILE);
        });
    }

    private void finishPickIdFile(int resultCode, Intent data) {
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            return;
        }
        Uri uri = data.getData();
        new Thread(() -> {
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) return;
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] buf = new byte[16 * 1024];
                int n;
                while ((n = in.read(buf)) > 0) {
                    out.write(buf, 0, n);
                    if (out.size() > 1024 * 1024) throw new IOException("too large for a digital ID");
                }
                pendingIdName = displayName(uri);
                pendingIdBytes = out.toByteArray();
            } catch (IOException e) {
                Log.w(TAG, "digital ID read failed: " + e);
            }
        }, "read-id").start();
    }

    public String takePendingIdName() {
        return pendingIdName;
    }

    public byte[] takePendingIdBytes() {
        byte[] b = pendingIdBytes;
        pendingIdBytes = null;
        pendingIdName = null;
        return b;
    }

    // ---- Save a copy (digital ID backup) --------------------------------------------------
    // Like saveAsPicker, but the result is kept apart so it never becomes "the open document".

    private volatile String copySource;
    private volatile String copyResult;

    public void saveCopyPicker(String suggestedName, String mime, String sourcePath) {
        runOnUiThread(() -> {
            copySource = sourcePath;
            Intent create = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            create.addCategory(Intent.CATEGORY_OPENABLE);
            create.setType(mime);
            create.putExtra(Intent.EXTRA_TITLE, suggestedName);
            startActivityForResult(create, CREATE_COPY);
        });
    }

    private void finishSaveCopy(int resultCode, Intent data) {
        String source = copySource;
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            copyResult = "!cancelled";
            new java.io.File(source).delete();
            return;
        }
        Uri uri = data.getData();
        new Thread(() -> {
            String err = writeUri(uri.toString(), source);
            new java.io.File(source).delete();
            copyResult = err == null ? displayName(uri) : "!" + err;
        }, "save-copy").start();
    }

    /** Called from Rust: the saved copy's name, "!error" ("!cancelled"), or null while waiting. */
    public String takeCopyResult() {
        String r = copyResult;
        copyResult = null;
        return r;
    }
}
