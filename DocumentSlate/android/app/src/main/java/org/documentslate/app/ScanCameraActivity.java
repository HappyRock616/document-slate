package org.documentslate.app;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.ImageFormat;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CameraMetadata;
import android.hardware.camera2.CaptureFailure;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.CaptureResult;
import android.hardware.camera2.TotalCaptureResult;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.ExifInterface;
import android.media.Image;
import android.media.ImageReader;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.provider.Settings;
import android.util.Log;
import android.util.Size;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.PopupMenu;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

/**
 * Scan Slate's camera: take page after page without leaving the camera. The title counts the
 * pages, "Re-do" takes the last page again (tap a small picture to check any page and re-do that
 * one), and a frame hung from the top left corner, like the glass of a photocopier, shows where
 * each paper size ends.
 *
 * Uses Android's own camera2 interface (no library). The photos go into files/scan/ and nowhere
 * else: MainActivity hands their paths to Rust, which reads and removes them.
 */
public class ScanCameraActivity extends Activity {
    private static final String TAG = "DocumentSlate";
    /** In: how many pages the scan has already (the counter goes on from there). */
    static final String EXTRA_PAGES = "pages";
    /** In: the paper size to start with, a name from SIZES. */
    static final String EXTRA_SIZE = "size";
    /** Out: the photos' paths, and each one's paper size. */
    static final String EXTRA_PATHS = "paths";
    static final String EXTRA_SIZES = "sizes";

    private static final int ASK_CAMERA = 1;
    private static final int BACKDROP = 0xFF1E2124;
    private static final int SURFACE = 0xFF2B2F33;
    private static final int TEXT = 0xFFD9DDE0;
    private static final int ACCENT = 0xFF7B4FC4;
    private static final int ON_ACCENT = 0xFFF7F8F9;
    private static final int LIT = 0xFFFFD866;

    /** A paper size as it lies in the frame (mm): cards and envelopes lie on their side. */
    private static final class Paper {
        final String name;
        final String label;
        final float w;
        final float h;

        Paper(String name, String label, float w, float h) {
            this.name = name;
            this.label = label;
            this.w = w;
            this.h = h;
        }
    }

    // The names are the ones Rust knows (scan::SIZES, "auto", "as-shot"); a Rust test compares them.
    private static final Paper[] SIZES = {
            new Paper("auto", "Automatic", 0, 0),
            new Paper("Letter", "Letter", 215.9f, 279.4f),
            new Paper("A4", "A4", 210, 297),
            new Paper("Legal", "Legal", 215.9f, 355.6f),
            new Paper("A5", "A5", 148, 210),
            new Paper("Business card (US)", "Business card (US)", 88.9f, 50.8f),
            new Paper("Business card (EU)", "Business card (EU)", 85, 55),
            new Paper("ID card", "ID card", 85.6f, 53.98f),
            new Paper("Envelope #10", "Envelope #10", 241.3f, 104.8f),
            new Paper("Envelope DL", "Envelope DL", 220, 110),
            new Paper("Envelope C5", "Envelope C5", 229, 162),
            new Paper("Envelope C6", "Envelope C6", 162, 114),
            new Paper("as-shot", "No frame", 0, 0),
    };

    private static final class Page {
        File file;
        Paper size;
        Bitmap thumb;
    }

    private final List<Page> pages = new ArrayList<>();
    /** The pages of the camera session that is open, until Done or Discard. */
    private static List<Page> unfinished;
    private int pagesBefore;
    private Paper size = SIZES[0];
    /** The page (index into `pages`) the next photo replaces; -1: the next photo is a new page. */
    private int redo = -1;

    private FrameLayout root;
    private LinearLayout screen;
    private TextView title;
    private Button sizeButton;
    private Button lightButton;
    private Button redoButton;
    private Button doneButton;
    private View shutter;
    private LinearLayout strip;
    private HorizontalScrollView stripScroll;
    private PreviewBox box;
    private TextureView preview;
    private PaperFrame frame;
    private View blink;
    private LinearLayout message;
    private TextView messageText;
    private Button messageButton;
    private FrameLayout check;

    private HandlerThread cameraThread;
    private Handler camera;
    private CameraDevice device;
    private CameraCaptureSession session;
    private CaptureRequest.Builder previewRequest;
    private ImageReader reader;
    private Surface previewSurface;
    private Size previewSize = new Size(1440, 1080);
    private int sensorOrientation = 90;
    private boolean canFocus;
    private boolean hasLight;
    private boolean light;
    private boolean resumed;
    private boolean opening;
    /** A photo is being taken or saved: the shutter waits. */
    private boolean shooting;
    /** The number of the photo being taken; a late answer for an older one is ignored. */
    private int shot;
    /** Done was pressed while the last photo was still being saved. */
    private boolean finishAfterShot;
    private boolean asked;
    /** Counts camera openings: callbacks of an older one are ignored. */
    private int generation;

    // ---- Life cycle ------------------------------------------------------------------------

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) {
            // Android closed the whole app behind this screen: the scan it belongs to is gone.
            setResult(RESULT_CANCELED);
            finish();
            return;
        }
        pagesBefore = Math.max(0, getIntent().getIntExtra(EXTRA_PAGES, 0));
        String wanted = getIntent().getStringExtra(EXTRA_SIZE);
        for (Paper p : SIZES) {
            if (p.name.equals(wanted)) {
                size = p;
            }
        }
        unfinished = pages;
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        buildScreen();
        refresh();
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::goBack);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (isFinishing()) {
            return;
        }
        resumed = true;
        if (allowed()) {
            hideMessage();
            startThread();
            openCamera();
        } else if (!asked) {
            asked = true;
            requestPermissions(new String[]{Manifest.permission.CAMERA}, ASK_CAMERA);
        } else {
            showNoPermission();
        }
    }

    private boolean allowed() {
        return checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED;
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        // Granted: onResume follows and opens the camera.
        if (code == ASK_CAMERA && !allowed()) {
            showNoPermission();
        }
    }

    @Override
    protected void onPause() {
        resumed = false;
        closeCamera();
        stopThread();
        super.onPause();
    }

    /** Android 12 and older (newer ones use the callback registered in onCreate). */
    @SuppressWarnings("deprecation")
    @Override
    public void onBackPressed() {
        goBack();
    }

    private void goBack() {
        if (check.getVisibility() == View.VISIBLE) {
            closeCheck();
        } else if (redo >= 0) {
            redo = -1;
            refresh();
        } else {
            cancel();
        }
    }

    /** Leave without the photos (asks first when there are any). */
    private void cancel() {
        if (pages.isEmpty()) {
            discard();
            return;
        }
        String what = pages.size() == 1 ? "the page" : "the " + pages.size() + " pages";
        new AlertDialog.Builder(this)
                .setMessage("Discard " + what + " you just took?")
                .setPositiveButton("Discard", (d, w) -> discard())
                .setNegativeButton("Keep scanning", null)
                .show();
    }

    private void discard() {
        for (Page p : pages) {
            remove(p.file);
        }
        pages.clear();
        setResult(RESULT_CANCELED);
        finish();
    }

    /**
     * Android closes this screen when the app is opened again from its icon or with a file. The
     * pages taken so far still belong to the scan: this hands them over ("path\nsize"), once.
     */
    static List<String> takeUnfinished() {
        List<String> left = new ArrayList<>();
        if (unfinished != null) {
            for (Page p : unfinished) {
                left.add(p.file.getAbsolutePath() + "\n" + p.size.name);
            }
            unfinished = null;
        }
        return left;
    }

    private void done() {
        if (shooting) {
            finishAfterShot = true;
            return;
        }
        ArrayList<String> paths = new ArrayList<>();
        ArrayList<String> sizes = new ArrayList<>();
        for (Page p : pages) {
            paths.add(p.file.getAbsolutePath());
            sizes.add(p.size.name);
        }
        unfinished = null;
        setResult(paths.isEmpty() ? RESULT_CANCELED : RESULT_OK,
                new Intent().putStringArrayListExtra(EXTRA_PATHS, paths).putStringArrayListExtra(EXTRA_SIZES, sizes));
        finish();
    }

    /** Remove one of this screen's own temporary photos (re-done or discarded). */
    private static void remove(File f) {
        if (f != null) {
            //noinspection ResultOfMethodCallIgnored
            f.delete();
        }
    }

    // ---- The screen ------------------------------------------------------------------------

    private int dp(float v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    private Button button(String label, boolean filled, View.OnClickListener click) {
        int[][] states = {{-android.R.attr.state_enabled}, {}};
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextSize(15);
        b.setTextColor(new ColorStateList(states, new int[]{0x66D9DDE0, filled ? ON_ACCENT : TEXT}));
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(dp(22));
        shape.setColor(new ColorStateList(states, new int[]{SURFACE, filled ? ACCENT : SURFACE}));
        b.setBackground(new RippleDrawable(ColorStateList.valueOf(0x40FFFFFF), shape, null));
        b.setStateListAnimator(null);
        b.setMinWidth(0);
        b.setMinimumWidth(0);
        b.setMinHeight(0);
        b.setMinimumHeight(0);
        b.setPadding(dp(14), 0, dp(14), 0);
        b.setSingleLine(true);
        b.setOnClickListener(click);
        return b;
    }

    private void buildScreen() {
        root = new FrameLayout(this);
        root.setBackgroundColor(BACKDROP);
        screen = new LinearLayout(this);
        screen.setOrientation(LinearLayout.VERTICAL);
        root.addView(screen, new FrameLayout.LayoutParams(-1, -1));

        // Top: close, the page counter, paper size, light.
        LinearLayout top = new LinearLayout(this);
        top.setGravity(Gravity.CENTER_VERTICAL);
        top.setPadding(dp(8), dp(6), dp(8), dp(6));
        Button close = button("\u2715", false, v -> cancel());
        close.setContentDescription("Close the camera");
        top.addView(close, new LinearLayout.LayoutParams(dp(44), dp(44)));
        title = new TextView(this);
        title.setTextColor(ON_ACCENT);
        title.setTextSize(20);
        title.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        title.setSingleLine(true);
        title.setPadding(dp(12), 0, dp(8), 0);
        title.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        top.addView(title, new LinearLayout.LayoutParams(0, -2, 1));
        sizeButton = button("", false, v -> pickSize());
        top.addView(sizeButton, new LinearLayout.LayoutParams(-2, dp(44)));
        lightButton = button("Light", false, v -> {
            light = !light;
            refresh();
            repeatPreview();
        });
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, dp(44));
        lp.leftMargin = dp(6);
        top.addView(lightButton, lp);
        screen.addView(top, new LinearLayout.LayoutParams(-1, -2));

        // Middle: what the camera sees, all of it, with the paper frame on top.
        box = new PreviewBox(this);
        preview = new TextureView(this);
        box.addView(preview);
        frame = new PaperFrame(this);
        box.addView(frame);
        blink = new View(this);
        blink.setBackgroundColor(0xFF000000);
        blink.setAlpha(0);
        box.addView(blink);
        screen.addView(box, new LinearLayout.LayoutParams(-1, 0, 1));
        preview.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture t, int w, int h) {
                openCamera();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture t, int w, int h) {
                turnPreview();
            }

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture t) {
                closeCamera();
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture t) {
            }
        });

        // The pages so far.
        stripScroll = new HorizontalScrollView(this);
        stripScroll.setHorizontalScrollBarEnabled(false);
        strip = new LinearLayout(this);
        strip.setPadding(dp(10), dp(6), dp(10), 0);
        stripScroll.addView(strip);
        screen.addView(stripScroll, new LinearLayout.LayoutParams(-1, dp(74)));

        // Bottom: re-do, shutter, done.
        LinearLayout bottom = new LinearLayout(this);
        bottom.setGravity(Gravity.CENTER_VERTICAL);
        bottom.setPadding(dp(14), dp(8), dp(14), dp(12));
        redoButton = button("Re-do", false, v -> {
            redo = redo >= 0 ? -1 : pages.size() - 1;
            refresh();
        });
        FrameLayout left = new FrameLayout(this);
        left.addView(redoButton, new FrameLayout.LayoutParams(-2, dp(46), Gravity.CENTER));
        bottom.addView(left, new LinearLayout.LayoutParams(0, -2, 1));
        shutter = new View(this);
        GradientDrawable ring = new GradientDrawable();
        ring.setShape(GradientDrawable.OVAL);
        ring.setColor(ON_ACCENT);
        ring.setStroke(dp(5), ACCENT);
        shutter.setBackground(new RippleDrawable(ColorStateList.valueOf(0x807B4FC4), ring, null));
        shutter.setFocusable(true);
        shutter.setOnClickListener(v -> shoot());
        bottom.addView(shutter, new LinearLayout.LayoutParams(dp(74), dp(74)));
        doneButton = button("Done", true, v -> done());
        FrameLayout right = new FrameLayout(this);
        right.addView(doneButton, new FrameLayout.LayoutParams(-2, dp(46), Gravity.CENTER));
        bottom.addView(right, new LinearLayout.LayoutParams(0, -2, 1));
        screen.addView(bottom, new LinearLayout.LayoutParams(-1, -2));

        // In place of the picture: no permission, no camera.
        message = new LinearLayout(this);
        message.setOrientation(LinearLayout.VERTICAL);
        message.setGravity(Gravity.CENTER);
        message.setBackgroundColor(BACKDROP);
        message.setPadding(dp(32), 0, dp(32), 0);
        messageText = new TextView(this);
        messageText.setTextColor(TEXT);
        messageText.setTextSize(17);
        messageText.setGravity(Gravity.CENTER);
        message.addView(messageText, new LinearLayout.LayoutParams(-1, -2));
        messageButton = button("Open settings", true, v -> {
            try {
                startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName())));
            } catch (android.content.ActivityNotFoundException e) {
                Log.w(TAG, "no settings screen: " + e);
            }
        });
        LinearLayout.LayoutParams mb = new LinearLayout.LayoutParams(-2, dp(46));
        mb.topMargin = dp(18);
        message.addView(messageButton, mb);
        message.setVisibility(View.GONE);
        box.addView(message);

        // One page, large, to see whether it is sharp.
        check = new FrameLayout(this);
        check.setBackgroundColor(BACKDROP);
        check.setClickable(true);
        check.setVisibility(View.GONE);
        root.addView(check, new FrameLayout.LayoutParams(-1, -1));

        root.setOnApplyWindowInsetsListener((v, in) -> {
            keepClear(in);
            return in;
        });
        setContentView(root);
    }

    /** Keep the buttons out from under the status bar, the camera cut-out and the navigation bar. */
    @SuppressWarnings("deprecation") // the replacement needs Android 11
    private void keepClear(WindowInsets in) {
        int l = in.getSystemWindowInsetLeft();
        int t = in.getSystemWindowInsetTop();
        int r = in.getSystemWindowInsetRight();
        int b = in.getSystemWindowInsetBottom();
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            android.graphics.Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            l = i.left;
            t = i.top;
            r = i.right;
            b = i.bottom;
        }
        screen.setPadding(l, t, r, b);
        check.setPadding(l, t, r, b);
    }

    /** Bring the counter, the buttons and the small pictures up to date. */
    private void refresh() {
        int next = pagesBefore + pages.size() + 1;
        int again = pagesBefore + redo + 1;
        title.setText(redo >= 0 ? "Re-do page " + again : "Page " + next);
        shutter.setContentDescription(redo >= 0 ? "Take page " + again + " again" : "Take page " + next);
        sizeButton.setText(size == SIZES[0] ? "Size: Auto" : size.label.replace("Business card", "Card"));
        sizeButton.setContentDescription("Paper size: " + size.label);
        lightButton.setTextColor(light ? LIT : TEXT);
        lightButton.setContentDescription(light ? "Light is on" : "Light is off");
        lightButton.setVisibility(hasLight ? View.VISIBLE : View.GONE);
        redoButton.setText(redo >= 0 ? "Cancel" : "Re-do");
        redoButton.setEnabled(!pages.isEmpty());
        doneButton.setEnabled(!pages.isEmpty());
        doneButton.setText(pages.isEmpty() ? "Done" : "Done (" + pages.size() + ")");

        strip.removeAllViews();
        for (int i = 0; i < pages.size(); i++) {
            final int at = i;
            FrameLayout cell = new FrameLayout(this);
            GradientDrawable border = new GradientDrawable();
            border.setColor(SURFACE);
            border.setCornerRadius(dp(6));
            border.setStroke(dp(2), i == redo ? LIT : 0xFF565D64);
            cell.setBackground(border);
            cell.setPadding(dp(2), dp(2), dp(2), dp(2));
            ImageView img = new ImageView(this);
            img.setScaleType(ImageView.ScaleType.CENTER_CROP);
            img.setImageBitmap(pages.get(i).thumb);
            cell.addView(img, new FrameLayout.LayoutParams(-1, -1));
            TextView n = new TextView(this);
            n.setText(String.format(Locale.US, "%d", pagesBefore + i + 1));
            n.setTextColor(ON_ACCENT);
            n.setTextSize(12);
            n.setPadding(dp(5), 0, dp(5), 0);
            n.setBackgroundColor(0xC01E2124);
            cell.addView(n, new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.END));
            cell.setContentDescription("Page " + (pagesBefore + i + 1) + ", tap to check it");
            cell.setOnClickListener(v -> openCheck(at));
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(dp(48), dp(62));
            lp.rightMargin = dp(6);
            strip.addView(cell, lp);
        }
        frame.invalidate();
    }

    private void pickSize() {
        PopupMenu menu = new PopupMenu(this, sizeButton);
        for (int i = 0; i < SIZES.length; i++) {
            menu.getMenu().add(0, i, i, (SIZES[i] == size ? "\u2022 " : "") + SIZES[i].label);
        }
        menu.setOnMenuItemClickListener(item -> {
            size = SIZES[item.getItemId()];
            refresh();
            return true;
        });
        menu.show();
    }

    private void openCheck(int at) {
        if (at >= pages.size()) {
            return;
        }
        check.removeAllViews();
        LinearLayout col = new LinearLayout(this);
        col.setOrientation(LinearLayout.VERTICAL);
        TextView name = new TextView(this);
        name.setText("Page " + (pagesBefore + at + 1));
        name.setTextColor(ON_ACCENT);
        name.setTextSize(20);
        name.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        name.setGravity(Gravity.CENTER);
        col.addView(name, new LinearLayout.LayoutParams(-1, dp(56)));
        ImageView img = new ImageView(this);
        img.setScaleType(ImageView.ScaleType.FIT_CENTER);
        img.setImageBitmap(load(pages.get(at).file, 2000));
        col.addView(img, new LinearLayout.LayoutParams(-1, 0, 1));
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.CENTER);
        row.setPadding(dp(14), dp(14), dp(14), dp(18));
        Button again = button("Re-do this page", false, v -> {
            closeCheck();
            redo = at;
            refresh();
        });
        row.addView(again, new LinearLayout.LayoutParams(-2, dp(46)));
        Button ok = button("Looks good", true, v -> closeCheck());
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, dp(46));
        lp.leftMargin = dp(14);
        row.addView(ok, lp);
        col.addView(row, new LinearLayout.LayoutParams(-1, -2));
        check.addView(col, new FrameLayout.LayoutParams(-1, -1));
        check.setVisibility(View.VISIBLE);
    }

    private void closeCheck() {
        check.setVisibility(View.GONE);
        check.removeAllViews();
    }

    private void showNoPermission() {
        showMessage("Document Slate needs the camera to take pages. The photos stay on this phone.\n\n"
                + "You can also close this and import saved pictures.", true);
    }

    private void showMessage(String text, boolean settings) {
        messageText.setText(text);
        messageButton.setVisibility(settings ? View.VISIBLE : View.GONE);
        message.setVisibility(View.VISIBLE);
        shutter.setEnabled(false);
        shutter.setAlpha(0.35f);
    }

    private void hideMessage() {
        message.setVisibility(View.GONE);
        shutter.setEnabled(true);
        shutter.setAlpha(1);
    }

    /** Holds the picture at the photo's own shape, so the screen shows exactly what is taken. */
    private final class PreviewBox extends FrameLayout {
        PreviewBox(Context c) {
            super(c);
        }

        @Override
        protected void onMeasure(int ws, int hs) {
            int w = MeasureSpec.getSize(ws);
            int h = MeasureSpec.getSize(hs);
            setMeasuredDimension(w, h);
            float shape = previewShape();
            int pw = w;
            int ph = Math.round(w / shape);
            if (ph > h) {
                ph = h;
                pw = Math.round(h * shape);
            }
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                boolean full = c == message;
                c.measure(MeasureSpec.makeMeasureSpec(full ? w : pw, MeasureSpec.EXACTLY),
                        MeasureSpec.makeMeasureSpec(full ? h : ph, MeasureSpec.EXACTLY));
            }
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                int x = (r - l - c.getMeasuredWidth()) / 2;
                int y = (b - t - c.getMeasuredHeight()) / 2;
                c.layout(x, y, x + c.getMeasuredWidth(), y + c.getMeasuredHeight());
            }
        }
    }

    /** The picture's width over its height, as the screen is held now. */
    private float previewShape() {
        boolean turned = (sensorOrientation - screenDegrees() + 360) % 180 == 90;
        float s = (float) previewSize.getWidth() / previewSize.getHeight();
        return turned ? 1 / s : s;
    }

    /**
     * The photocopier frame: paper goes against the thick corner at the top left. All sizes are
     * drawn at one scale, so with the paper's side edges on the lines its bottom edge shows the
     * size. One picked size fills the picture instead.
     */
    private final class PaperFrame extends View {
        private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);

        PaperFrame(Context c) {
            super(c);
            text.setTextSize(dp(12));
            text.setColor(ON_ACCENT);
            text.setShadowLayer(dp(2), 0, 0, 0xFF000000);
            text.setTextAlign(Paint.Align.LEFT);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            if ("as-shot".equals(size.name)) {
                return;
            }
            List<Paper> shown = new ArrayList<>();
            if (size.w > 0) {
                shown.add(size);
            } else {
                for (Paper p : SIZES) {
                    if (p.name.equals("Letter") || p.name.equals("A4") || p.name.equals("Legal")) {
                        shown.add(p);
                    }
                }
            }
            float mw = 0;
            float mh = 0;
            for (Paper p : shown) {
                mw = Math.max(mw, p.w);
                mh = Math.max(mh, p.h);
            }
            float margin = 0.04f * Math.min(getWidth(), getHeight());
            float scale = Math.min((getWidth() - 2 * margin) / mw, (getHeight() - 2 * margin) / mh);
            for (Paper p : shown) {
                RectF r = new RectF(margin, margin, margin + p.w * scale, margin + p.h * scale);
                // Dark under light: visible on white paper and on a dark table.
                stroke(canvas, r, dp(3), 0x80000000);
                stroke(canvas, r, dp(1.5f), 0xE6FFFFFF);
                // On the left, where no other size's edge runs through it.
                canvas.drawText(p.label, r.left + dp(8), r.bottom - dp(6), text);
            }
            float arm = dp(44);
            line.setStrokeCap(Paint.Cap.SQUARE);
            for (int pass = 0; pass < 2; pass++) {
                line.setStrokeWidth(dp(pass == 0 ? 8 : 5));
                line.setColor(pass == 0 ? 0x90000000 : 0xFFB08CF0);
                canvas.drawLine(margin, margin, margin + arm, margin, line);
                canvas.drawLine(margin, margin, margin, margin + arm, line);
            }
        }

        private void stroke(Canvas canvas, RectF r, float width, int color) {
            line.setStyle(Paint.Style.STROKE);
            line.setStrokeCap(Paint.Cap.BUTT);
            line.setStrokeWidth(width);
            line.setColor(color);
            canvas.drawRect(r, line);
        }
    }

    // ---- The camera ------------------------------------------------------------------------

    private void startThread() {
        if (cameraThread == null) {
            cameraThread = new HandlerThread("scan-camera");
            cameraThread.start();
            camera = new Handler(cameraThread.getLooper());
        }
    }

    private void stopThread() {
        if (cameraThread != null) {
            cameraThread.quitSafely(); // a photo being saved is still finished
            cameraThread = null;
            camera = null;
        }
    }

    @SuppressWarnings("deprecation")
    private int screenDegrees() {
        switch (getWindowManager().getDefaultDisplay().getRotation()) {
            case Surface.ROTATION_90:
                return 90;
            case Surface.ROTATION_180:
                return 180;
            case Surface.ROTATION_270:
                return 270;
            default:
                return 0;
        }
    }

    /** The largest size of this shape with at most `most` pixels, else the largest there is. */
    private static Size pick(Size[] all, long most, float shape) {
        Size best = null;
        Size any = null;
        for (Size s : all) {
            long n = (long) s.getWidth() * s.getHeight();
            if (n > most) {
                continue;
            }
            if (any == null || n > (long) any.getWidth() * any.getHeight()) {
                any = s;
            }
            boolean fits = Math.abs((float) s.getWidth() / s.getHeight() / shape - 1) < 0.02f;
            if (fits && (best == null || n > (long) best.getWidth() * best.getHeight())) {
                best = s;
            }
        }
        return best != null ? best : any != null ? any : all[0];
    }

    private void openCamera() {
        if (!resumed || opening || device != null || camera == null || !preview.isAvailable() || !allowed()) {
            return;
        }
        final int mine = ++generation;
        CameraManager manager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
        try {
            String id = null;
            for (String c : manager.getCameraIdList()) {
                Integer facing = manager.getCameraCharacteristics(c).get(CameraCharacteristics.LENS_FACING);
                if (facing != null && facing == CameraMetadata.LENS_FACING_BACK) {
                    id = c;
                    break;
                }
                if (id == null) {
                    id = c;
                }
            }
            if (id == null) {
                showMessage("This device has no camera. Close this and import saved pictures instead.", false);
                return;
            }
            CameraCharacteristics about = manager.getCameraCharacteristics(id);
            StreamConfigurationMap map = about.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            if (map == null) {
                showMessage("The camera can't be used here. Close this and import saved pictures instead.", false);
                return;
            }
            // 4:3 is the whole sensor; more than 17 MP adds nothing to a page.
            Size photo = pick(map.getOutputSizes(ImageFormat.JPEG), 17_000_000L, 4 / 3f);
            previewSize = pick(map.getOutputSizes(SurfaceTexture.class), 1440L * 1080, (float) photo.getWidth() / photo.getHeight());
            Integer so = about.get(CameraCharacteristics.SENSOR_ORIENTATION);
            sensorOrientation = so == null ? 90 : so;
            Boolean flash = about.get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
            hasLight = flash != null && flash;
            int[] af = about.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
            canFocus = false;
            for (int m : af == null ? new int[0] : af) {
                canFocus |= m == CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_PICTURE;
            }
            box.requestLayout();
            refresh();
            reader = ImageReader.newInstance(photo.getWidth(), photo.getHeight(), ImageFormat.JPEG, 2);
            reader.setOnImageAvailableListener(this::photoArrived, camera);
            opening = true;
            manager.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice d) {
                    runOnUiThread(() -> {
                        if (mine != generation || !resumed) {
                            d.close();
                            return;
                        }
                        opening = false;
                        device = d;
                        startPreview(mine);
                    });
                }

                @Override
                public void onDisconnected(CameraDevice d) {
                    d.close();
                    failed(mine, "Another app is using the camera. Close this and try again.");
                }

                @Override
                public void onError(CameraDevice d, int error) {
                    d.close();
                    Log.w(TAG, "camera error " + error);
                    failed(mine, "The camera stopped. Close this and try again.");
                }
            }, camera);
        } catch (CameraAccessException | RuntimeException e) {
            Log.w(TAG, "camera failed: " + e);
            failed(mine, "The camera couldn't be opened. Close this and try again.");
        }
    }

    private void failed(int mine, String text) {
        runOnUiThread(() -> {
            if (mine != generation) {
                return;
            }
            closeCamera();
            if (resumed) {
                showMessage(text, false);
            }
        });
    }

    @SuppressWarnings("deprecation") // the replacement needs Android 9
    private void startPreview(int mine) {
        SurfaceTexture texture = preview.getSurfaceTexture();
        if (texture == null || device == null) {
            return;
        }
        texture.setDefaultBufferSize(previewSize.getWidth(), previewSize.getHeight());
        turnPreview();
        previewSurface = new Surface(texture);
        try {
            previewRequest = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            previewRequest.addTarget(previewSurface);
            device.createCaptureSession(Arrays.asList(previewSurface, reader.getSurface()), new CameraCaptureSession.StateCallback() {
                @Override
                public void onConfigured(CameraCaptureSession s) {
                    runOnUiThread(() -> {
                        if (mine == generation && device != null) {
                            session = s;
                            repeatPreview();
                        }
                    });
                }

                @Override
                public void onConfigureFailed(CameraCaptureSession s) {
                    failed(mine, "The camera couldn't be started. Close this and try again.");
                }
            }, camera);
        } catch (CameraAccessException | RuntimeException e) {
            Log.w(TAG, "camera preview: " + e);
            failed(mine, "The camera couldn't be started. Close this and try again.");
        }
    }

    /** Focus and light, the same for the picture on the screen and the photo. */
    private void common(CaptureRequest.Builder b) {
        b.set(CaptureRequest.CONTROL_MODE, CameraMetadata.CONTROL_MODE_AUTO);
        b.set(CaptureRequest.CONTROL_AE_MODE, CameraMetadata.CONTROL_AE_MODE_ON);
        if (canFocus) {
            b.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
        }
        b.set(CaptureRequest.FLASH_MODE, light && hasLight ? CameraMetadata.FLASH_MODE_TORCH : CameraMetadata.FLASH_MODE_OFF);
    }

    private void repeatPreview() {
        if (session == null || previewRequest == null) {
            return;
        }
        try {
            common(previewRequest);
            session.setRepeatingRequest(previewRequest.build(), null, camera);
        } catch (CameraAccessException | IllegalStateException e) {
            Log.w(TAG, "camera preview: " + e);
        }
    }

    /** Turn the picture upright when the screen isn't in its natural position. */
    private void turnPreview() {
        int turn = screenDegrees();
        float w = preview.getWidth();
        float h = preview.getHeight();
        Matrix m = new Matrix();
        if (turn == 90 || turn == 270) {
            RectF view = new RectF(0, 0, w, h);
            RectF buffer = new RectF(0, 0, h, w);
            buffer.offset(view.centerX() - buffer.centerX(), view.centerY() - buffer.centerY());
            m.setRectToRect(view, buffer, Matrix.ScaleToFit.FILL);
            m.postRotate(turn == 90 ? -90 : 90, view.centerX(), view.centerY());
        } else if (turn == 180) {
            m.postRotate(180, w / 2, h / 2);
        }
        preview.setTransform(m);
    }

    private void closeCamera() {
        generation++;
        opening = false;
        if (session != null) {
            session.close();
            session = null;
        }
        if (device != null) {
            device.close();
            device = null;
        }
        if (previewSurface != null) {
            previewSurface.release();
            previewSurface = null;
        }
        if (reader != null) {
            // On the camera thread, after a photo that is still being saved.
            ImageReader old = reader;
            reader = null;
            if (camera == null || !camera.post(old::close)) {
                old.close();
            }
        }
        previewRequest = null;
        finishAfterShot = false; // the last page may still be on its way: Done can be pressed again
        shotOver();
    }

    // ---- Taking a page ---------------------------------------------------------------------

    private void shoot() {
        if (shooting || session == null || check.getVisibility() == View.VISIBLE) {
            return;
        }
        shooting = true;
        final int mine = ++shot;
        shutter.setAlpha(0.35f);
        shutter.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
        // Never stuck: a camera that doesn't answer gives the shutter back.
        root.postDelayed(() -> {
            if (shooting && shot == mine) {
                Log.w(TAG, "camera: no photo arrived");
                shotOver();
                Toast.makeText(this, "That photo didn't work. Try again.", Toast.LENGTH_SHORT).show();
            }
        }, 8000);
        if (!canFocus) {
            capture(mine);
            return;
        }
        // Settle the focus first, then take the photo (at the latest after 1.5 s).
        final boolean[] taken = {false};
        final Runnable take = () -> {
            if (!taken[0]) {
                taken[0] = true;
                capture(mine);
            }
        };
        try {
            CameraCaptureSession.CaptureCallback watch = new CameraCaptureSession.CaptureCallback() {
                @Override
                public void onCaptureCompleted(CameraCaptureSession s, CaptureRequest r, TotalCaptureResult result) {
                    Integer af = result.get(CaptureResult.CONTROL_AF_STATE);
                    if (af == null || af == CameraMetadata.CONTROL_AF_STATE_FOCUSED_LOCKED
                            || af == CameraMetadata.CONTROL_AF_STATE_NOT_FOCUSED_LOCKED) {
                        runOnUiThread(take);
                    }
                }
            };
            session.setRepeatingRequest(previewRequest.build(), watch, camera);
            focusTrigger(CameraMetadata.CONTROL_AF_TRIGGER_START, watch);
            root.postDelayed(take, 1500);
        } catch (CameraAccessException | IllegalStateException e) {
            Log.w(TAG, "camera focus: " + e);
            shotOver();
        }
    }

    private void focusTrigger(int trigger, CameraCaptureSession.CaptureCallback watch) throws CameraAccessException {
        previewRequest.set(CaptureRequest.CONTROL_AF_TRIGGER, trigger);
        session.capture(previewRequest.build(), watch, camera);
        previewRequest.set(CaptureRequest.CONTROL_AF_TRIGGER, CameraMetadata.CONTROL_AF_TRIGGER_IDLE);
    }

    private void capture(int mine) {
        if (!shooting || mine != shot || device == null || session == null || reader == null) {
            return;
        }
        try {
            CaptureRequest.Builder b = device.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE);
            b.addTarget(reader.getSurface());
            common(b);
            b.set(CaptureRequest.JPEG_QUALITY, (byte) 95);
            b.set(CaptureRequest.JPEG_ORIENTATION, (sensorOrientation - screenDegrees() + 360) % 360);
            session.capture(b.build(), new CameraCaptureSession.CaptureCallback() {
                @Override
                public void onCaptureFailed(CameraCaptureSession s, CaptureRequest r, CaptureFailure f) {
                    runOnUiThread(() -> {
                        if (mine == shot) {
                            shotOver();
                        }
                    });
                }
            }, camera);
            blink.setAlpha(1);
            blink.animate().alpha(0).setDuration(220).start();
        } catch (CameraAccessException | RuntimeException e) {
            Log.w(TAG, "camera photo: " + e);
            shotOver();
        }
    }

    /** On the camera thread: keep the photo as a file, then show it as a page. */
    private void photoArrived(ImageReader from) {
        File out = null;
        Bitmap thumb = null;
        try (Image image = from.acquireNextImage()) {
            if (image == null) {
                return;
            }
            ByteBuffer data = image.getPlanes()[0].getBuffer();
            byte[] bytes = new byte[data.remaining()];
            data.get(bytes);
            File dir = new File(getFilesDir(), "scan");
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
            out = new File(dir, "photo-" + System.currentTimeMillis() + ".jpg");
            try (FileOutputStream os = new FileOutputStream(out)) {
                os.write(bytes);
            }
            thumb = load(out, 320);
        } catch (IOException | RuntimeException e) {
            Log.w(TAG, "camera photo not saved: " + e);
            remove(out);
            out = null;
        }
        final File file = out;
        final Bitmap small = thumb;
        runOnUiThread(() -> pageTaken(file, small));
    }

    private void pageTaken(File file, Bitmap thumb) {
        if (isFinishing() || isDestroyed()) {
            remove(file);
            return;
        }
        if (file == null) {
            Toast.makeText(this, "That photo couldn't be saved. Try again.", Toast.LENGTH_SHORT).show();
        } else {
            Page p = new Page();
            p.file = file;
            p.size = size;
            p.thumb = thumb;
            if (redo >= 0 && redo < pages.size()) {
                remove(pages.set(redo, p).file);
            } else {
                pages.add(p);
                stripScroll.post(() -> stripScroll.fullScroll(View.FOCUS_RIGHT));
            }
            redo = -1;
        }
        shotOver();
        refresh();
    }

    /** The shutter is free again. */
    private void shotOver() {
        if (!shooting) {
            return;
        }
        shooting = false;
        shot++;
        shutter.setAlpha(1);
        if (session != null && canFocus) {
            try {
                focusTrigger(CameraMetadata.CONTROL_AF_TRIGGER_CANCEL, null);
            } catch (CameraAccessException | IllegalStateException e) {
                Log.w(TAG, "camera focus: " + e);
            }
        }
        repeatPreview();
        if (finishAfterShot) {
            finishAfterShot = false;
            root.post(this::done);
        }
    }

    /** A photo, upright, its longer side at least `side` pixels (and less than twice that). */
    private static Bitmap load(File f, int side) {
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(f.getPath(), o);
        int s = 1;
        while (Math.max(o.outWidth, o.outHeight) / (s * 2) >= side) {
            s *= 2;
        }
        o.inJustDecodeBounds = false;
        o.inSampleSize = s;
        Bitmap b = BitmapFactory.decodeFile(f.getPath(), o);
        int turn = 0;
        try {
            int how = new ExifInterface(f.getPath()).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
            turn = how == ExifInterface.ORIENTATION_ROTATE_90 ? 90
                    : how == ExifInterface.ORIENTATION_ROTATE_180 ? 180
                    : how == ExifInterface.ORIENTATION_ROTATE_270 ? 270 : 0;
        } catch (IOException e) {
            Log.w(TAG, "photo orientation: " + e);
        }
        if (b == null || turn == 0) {
            return b;
        }
        Matrix m = new Matrix();
        m.postRotate(turn);
        return Bitmap.createBitmap(b, 0, 0, b.getWidth(), b.getHeight(), m, true);
    }
}
