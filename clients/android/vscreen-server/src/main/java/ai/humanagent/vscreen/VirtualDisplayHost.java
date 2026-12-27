package ai.humanagent.vscreen;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.Process;
import android.util.Base64;
import android.view.Display;
import android.view.Surface;

import java.io.ByteArrayOutputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executor;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Manages VirtualDisplay instances backed by RGBA_8888 ImageReaders inside app_process.
 * Compatible with Android 12..16 (SDK 31..36) using reflection over DisplayManager /
 * VirtualDisplayConfig / DisplayManagerGlobal with graceful flag fallback for UID 2000.
 * Clean-room MIT implementation.
 */
public final class VirtualDisplayHost {
    public static final int DEFAULT_WIDTH = 1080;
    public static final int DEFAULT_HEIGHT = 2400;
    public static final int DEFAULT_DPI = 420;

    // AOSP DisplayManager virtual display flag constants
    private static final int FLAG_PUBLIC = 1 << 0;
    private static final int FLAG_PRESENTATION = 1 << 1;
    private static final int FLAG_OWN_CONTENT_ONLY = 1 << 3;
    private static final int FLAG_SUPPORTS_TOUCH = 1 << 6;
    private static final int FLAG_ROTATES_WITH_CONTENT = 1 << 7;
    private static final int FLAG_DESTROY_CONTENT_ON_REMOVAL = 1 << 8;
    private static final int FLAG_SHOULD_SHOW_SYSTEM_DECORATIONS = 1 << 9;
    private static final int FLAG_TRUSTED = 1 << 10;
    private static final int FLAG_OWN_DISPLAY_GROUP = 1 << 11;

    private static final int MAX_DISPLAYS = 4;

    public static final class FrameSnapshot {
        public final byte[] rgba;
        public final int width;
        public final int height;
        public final int rowStride;
        public final int pixelStride;
        public final long timestampMs;

        FrameSnapshot(byte[] rgba, int width, int height, int rowStride, int pixelStride, long timestampMs) {
            this.rgba = rgba;
            this.width = width;
            this.height = height;
            this.rowStride = rowStride;
            this.pixelStride = pixelStride;
            this.timestampMs = timestampMs;
        }
    }

    public static final class DisplayEntry {
        public final int displayId;
        public final int width;
        public final int height;
        public final int dpi;
        public final String name;
        public final VirtualDisplay virtualDisplay;
        public final ImageReader imageReader;
        final Object frameLock = new Object();
        public volatile String lastPackageName = "";
        public volatile String lastActivity = "";
        public volatile FrameSnapshot latestFrame = null;

        DisplayEntry(
            int displayId,
            int width,
            int height,
            int dpi,
            String name,
            VirtualDisplay virtualDisplay,
            ImageReader imageReader
        ) {
            this.displayId = displayId;
            this.width = width;
            this.height = height;
            this.dpi = dpi;
            this.name = name;
            this.virtualDisplay = virtualDisplay;
            this.imageReader = imageReader;
        }
    }

    private final HandlerThread frameThread;
    private final Handler frameHandler;
    private final Map<Integer, DisplayEntry> displays = new ConcurrentHashMap<>();
    private final AtomicInteger nameSeq = new AtomicInteger(1);
    private volatile Context systemContext;
    private volatile Context displayContext;
    private volatile DisplayManager displayManager;

    public VirtualDisplayHost() {
        exemptHiddenApis();
        this.frameThread = new HandlerThread("ha-vscreen-frames");
        this.frameThread.start();
        this.frameHandler = new Handler(frameThread.getLooper());
    }

    private static void exemptHiddenApis() {
        try {
            Class<?> vmRuntimeClass = Class.forName("dalvik.system.VMRuntime");
            Object vmRuntime = vmRuntimeClass.getMethod("getRuntime").invoke(null);
            Method setExemptions = vmRuntimeClass.getMethod("setHiddenApiExemptions", String[].class);
            setExemptions.invoke(vmRuntime, (Object) new String[] { "L" });
        } catch (Throwable t) {
            System.err.println("[vscreen] setHiddenApiExemptions skipped: " + t.getMessage());
        }
    }

    public Context getDisplayContext() {
        ensureContext();
        return displayContext != null ? displayContext : systemContext;
    }

    public synchronized void ensureContext() {
        if (displayManager != null && systemContext != null) {
            return;
        }
        exemptHiddenApis();
        try {
            if (Looper.getMainLooper() == null) {
                Looper.prepareMainLooper();
            }
        } catch (Throwable ignored) {}

        try {
            Class<?> atClass = Class.forName("android.app.ActivityThread");
            Method currentMethod = atClass.getMethod("currentActivityThread");
            Object at = currentMethod.invoke(null);
            if (at == null) {
                Method sysMain = atClass.getMethod("systemMain");
                at = sysMain.invoke(null);
            }
            if (at != null) {
                Method getSysCtx = atClass.getMethod("getSystemContext");
                Context ctx = (Context) getSysCtx.invoke(at);
                if (ctx != null) {
                    this.systemContext = ctx;
                    Context resolvedCtx = ctx;
                    // UID 2000 (shell) throws SecurityException("Package android does not belong to 2000")
                    // when using raw systemContext; switch to com.android.shell context.
                    if (Process.myUid() == 2000) {
                        try {
                            Context shellCtx = ctx.createPackageContext(
                                "com.android.shell",
                                Context.CONTEXT_IGNORE_SECURITY
                            );
                            if (shellCtx != null) {
                                resolvedCtx = shellCtx;
                            }
                        } catch (Throwable t) {
                            System.err.println("[vscreen] createPackageContext(com.android.shell) warning: " + t);
                        }
                    }
                    this.displayContext = resolvedCtx;
                    Object dm = resolvedCtx.getSystemService(Context.DISPLAY_SERVICE);
                    if (!(dm instanceof DisplayManager)) {
                        dm = ctx.getSystemService(Context.DISPLAY_SERVICE);
                    }
                    if (dm instanceof DisplayManager) {
                        this.displayManager = (DisplayManager) dm;
                    }
                }
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] ensureContext warning: " + t);
        }
    }

    public synchronized DisplayEntry createDisplay(
        int reqWidth,
        int reqHeight,
        int reqDpi,
        String reqName
    ) throws Exception {
        if (displays.size() >= MAX_DISPLAYS) {
            throw new IllegalStateException("max virtual displays reached (" + MAX_DISPLAYS + ")");
        }
        ensureContext();

        int width = reqWidth > 0 ? Math.min(Math.max(reqWidth, 240), 2160) : DEFAULT_WIDTH;
        int height = reqHeight > 0 ? Math.min(Math.max(reqHeight, 320), 3840) : DEFAULT_HEIGHT;
        int dpi = reqDpi > 0 ? Math.min(Math.max(reqDpi, 120), 640) : DEFAULT_DPI;
        String name = (reqName != null && !reqName.trim().isEmpty())
            ? reqName.trim()
            : ("ha-vscreen-" + nameSeq.getAndIncrement());

        ImageReader reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 3);
        Surface surface = reader.getSurface();
        int uid = Process.myUid();

        int[] flagCandidates;
        if (uid == 0) {
            flagCandidates = new int[] {
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_ROTATES_WITH_CONTENT
                    | FLAG_DESTROY_CONTENT_ON_REMOVAL | FLAG_SHOULD_SHOW_SYSTEM_DECORATIONS
                    | FLAG_TRUSTED | FLAG_OWN_DISPLAY_GROUP,
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_ROTATES_WITH_CONTENT
                    | FLAG_DESTROY_CONTENT_ON_REMOVAL | FLAG_TRUSTED,
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_DESTROY_CONTENT_ON_REMOVAL,
                FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_DESTROY_CONTENT_ON_REMOVAL,
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY,
            };
        } else {
            // Non-FLAG_PUBLIC private/presentation modes avoid CAPTURE_VIDEO_OUTPUT restrictions on Android 14-16.
            flagCandidates = new int[] {
                FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_ROTATES_WITH_CONTENT
                    | FLAG_DESTROY_CONTENT_ON_REMOVAL | FLAG_TRUSTED,
                FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_DESTROY_CONTENT_ON_REMOVAL,
                FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH,
                FLAG_OWN_CONTENT_ONLY | FLAG_PRESENTATION | FLAG_SUPPORTS_TOUCH,
                FLAG_OWN_CONTENT_ONLY | FLAG_PRESENTATION,
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY | FLAG_SUPPORTS_TOUCH | FLAG_DESTROY_CONTENT_ON_REMOVAL,
                FLAG_PUBLIC | FLAG_OWN_CONTENT_ONLY,
            };
        }

        VirtualDisplay vd = null;
        Throwable lastErr = null;
        for (int flags : flagCandidates) {
            try {
                vd = tryCreateWithDisplayManagerConfig(name, width, height, dpi, surface, flags);
                if (vd != null && vd.getDisplay() != null) {
                    break;
                }
            } catch (Throwable t) {
                lastErr = t;
            }
            try {
                vd = tryCreateWithDisplayManager(name, width, height, dpi, surface, flags);
                if (vd != null && vd.getDisplay() != null) {
                    break;
                }
            } catch (Throwable t) {
                lastErr = t;
            }
            try {
                vd = tryCreateWithDisplayManagerGlobal(name, width, height, dpi, surface, flags);
                if (vd != null && vd.getDisplay() != null) {
                    break;
                }
            } catch (Throwable t) {
                lastErr = t;
            }
        }

        if (vd == null || vd.getDisplay() == null) {
            try { reader.close(); } catch (Throwable ignored) {}
            String detail = lastErr != null ? lastErr.toString() : "unknown display creation error";
            throw new IllegalStateException("Failed to create VirtualDisplay: " + detail);
        }

        Display display = vd.getDisplay();
        int displayId = display.getDisplayId();
        DisplayEntry entry = new DisplayEntry(displayId, width, height, dpi, name, vd, reader);

        reader.setOnImageAvailableListener(r -> cacheLatestImage(entry, r), frameHandler);
        displays.put(displayId, entry);
        return entry;
    }

    private VirtualDisplay tryCreateWithDisplayManagerConfig(
        String name,
        int width,
        int height,
        int dpi,
        Surface surface,
        int flags
    ) throws Exception {
        DisplayManager dm = this.displayManager;
        if (dm == null) return null;
        Class<?> vdcClass = Class.forName("android.hardware.display.VirtualDisplayConfig");
        Class<?> builderClass = Class.forName("android.hardware.display.VirtualDisplayConfig$Builder");
        Constructor<?> builderCtor = builderClass.getConstructor(String.class, int.class, int.class, int.class);
        Object builder = builderCtor.newInstance(name, width, height, dpi);
        builderClass.getMethod("setFlags", int.class).invoke(builder, flags);
        builderClass.getMethod("setSurface", Surface.class).invoke(builder, surface);
        Object config = builderClass.getMethod("build").invoke(builder);

        Method m = DisplayManager.class.getMethod(
            "createVirtualDisplay",
            vdcClass,
            Handler.class,
            VirtualDisplay.Callback.class
        );
        return (VirtualDisplay) m.invoke(dm, config, frameHandler, null);
    }

    private VirtualDisplay tryCreateWithDisplayManager(
        String name,
        int width,
        int height,
        int dpi,
        Surface surface,
        int flags
    ) throws Exception {
        DisplayManager dm = this.displayManager;
        if (dm == null) return null;
        return dm.createVirtualDisplay(name, width, height, dpi, surface, flags, null, frameHandler);
    }

    private VirtualDisplay tryCreateWithDisplayManagerGlobal(
        String name,
        int width,
        int height,
        int dpi,
        Surface surface,
        int flags
    ) throws Exception {
        Class<?> dmgClass = Class.forName("android.hardware.display.DisplayManagerGlobal");
        Object dmg = dmgClass.getMethod("getInstance").invoke(null);
        Class<?> vdcClass = Class.forName("android.hardware.display.VirtualDisplayConfig");
        Class<?> builderClass = Class.forName("android.hardware.display.VirtualDisplayConfig$Builder");
        Constructor<?> builderCtor = builderClass.getConstructor(String.class, int.class, int.class, int.class);
        Object builder = builderCtor.newInstance(name, width, height, dpi);
        builderClass.getMethod("setFlags", int.class).invoke(builder, flags);
        builderClass.getMethod("setSurface", Surface.class).invoke(builder, surface);
        Object config = builderClass.getMethod("build").invoke(builder);

        Context ctx = this.displayContext != null ? this.displayContext : this.systemContext;
        for (Method m : dmgClass.getMethods()) {
            if (!"createVirtualDisplay".equals(m.getName())) continue;
            Class<?>[] params = m.getParameterTypes();
            if (params.length == 5
                && Context.class.isAssignableFrom(params[0])
                && vdcClass.isAssignableFrom(params[2])) {
                if (params[4].isAssignableFrom(Executor.class)) {
                    return (VirtualDisplay) m.invoke(dmg, ctx, null, config, null, null);
                }
                return (VirtualDisplay) m.invoke(dmg, ctx, null, config, null, frameHandler);
            }
        }
        return null;
    }

    private void cacheLatestImage(DisplayEntry entry, ImageReader reader) {
        synchronized (entry.frameLock) {
            Image image = null;
            try {
                image = reader.acquireLatestImage();
                if (image == null) return;
                Image.Plane[] planes = image.getPlanes();
                if (planes == null || planes.length == 0) return;
                ByteBuffer buffer = planes[0].getBuffer();
                if (buffer == null) return;
                int w = image.getWidth();
                int h = image.getHeight();
                int rowStride = planes[0].getRowStride();
                int pixelStride = planes[0].getPixelStride();
                byte[] copy = new byte[buffer.remaining()];
                buffer.get(copy);
                entry.latestFrame = new FrameSnapshot(
                    copy,
                    w,
                    h,
                    rowStride,
                    pixelStride,
                    System.currentTimeMillis()
                );
            } catch (Throwable ignored) {
            } finally {
                if (image != null) {
                    try { image.close(); } catch (Throwable ignored) {}
                }
            }
        }
    }

    public DisplayEntry getDisplay(int displayId) {
        return displays.get(displayId);
    }

    public List<DisplayEntry> listDisplays() {
        return new ArrayList<>(displays.values());
    }

    public boolean destroyDisplay(int displayId) {
        DisplayEntry entry = displays.remove(displayId);
        if (entry == null) {
            return false;
        }
        synchronized (entry.frameLock) {
            try { entry.virtualDisplay.release(); } catch (Throwable ignored) {}
            try { entry.imageReader.close(); } catch (Throwable ignored) {}
            entry.latestFrame = null;
        }
        return true;
    }

    public void destroyAll() {
        for (Integer id : new ArrayList<>(displays.keySet())) {
            destroyDisplay(id);
        }
        frameThread.quitSafely();
    }

    /**
     * Captures the latest frame from the VirtualDisplay ImageReader, scales down to maxWidth,
     * and encodes as JPEG base64. Returns null if no frame has arrived yet.
     */
    public String captureJpegBase64(int displayId, int maxWidth, int quality) {
        DisplayEntry entry = displays.get(displayId);
        if (entry == null) return null;

        // Pull synchronously in case listener hasn't drained the latest image yet
        cacheLatestImage(entry, entry.imageReader);

        FrameSnapshot snap = entry.latestFrame;
        if (snap == null || snap.rgba == null || snap.width <= 0 || snap.height <= 0 || snap.pixelStride <= 0) {
            return null;
        }

        int rowPadding = snap.rowStride - snap.pixelStride * snap.width;
        int bmpWidth = snap.width + Math.max(0, rowPadding / snap.pixelStride);
        Bitmap raw = null;
        Bitmap cropped = null;
        Bitmap scaled = null;
        try {
            raw = Bitmap.createBitmap(bmpWidth, snap.height, Bitmap.Config.ARGB_8888);
            raw.copyPixelsFromBuffer(ByteBuffer.wrap(snap.rgba));
            Bitmap base = raw;
            if (bmpWidth != snap.width) {
                cropped = Bitmap.createBitmap(raw, 0, 0, snap.width, snap.height);
                base = cropped;
            }
            int clampedMax = maxWidth > 0 ? Math.min(Math.max(maxWidth, 160), 1440) : 720;
            Bitmap outBmp = base;
            if (base.getWidth() > clampedMax) {
                int targetH = Math.max(1, (int) ((long) base.getHeight() * clampedMax / base.getWidth()));
                scaled = Bitmap.createScaledBitmap(base, clampedMax, targetH, true);
                outBmp = scaled;
            }
            int clampedQuality = quality > 0 ? Math.min(Math.max(quality, 20), 95) : 75;
            ByteArrayOutputStream baos = new ByteArrayOutputStream();
            outBmp.compress(Bitmap.CompressFormat.JPEG, clampedQuality, baos);
            return Base64.encodeToString(baos.toByteArray(), Base64.NO_WRAP);
        } catch (Throwable t) {
            System.err.println("[vscreen] captureJpegBase64 error: " + t);
            return null;
        } finally {
            if (scaled != null && scaled != raw && scaled != cropped) scaled.recycle();
            if (cropped != null && cropped != raw) cropped.recycle();
            if (raw != null) raw.recycle();
        }
    }
}
