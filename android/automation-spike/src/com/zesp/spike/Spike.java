package com.zesp.spike;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.os.Build;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import java.io.ByteArrayOutputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Phase 0 throwaway spike: connects UiAutomation as the shell user and reports timings.
 * Run with `app_process` over adb. Delete once Phase 1 starts.
 */
public final class Spike {
    private static final int FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES = 1;
    private static final int MAX_NODES = 2000;
    private static final int MAX_DEPTH = 80;
    private static final int RUNS = 8;
    private static final int SAMPLE_LINES = 25;
    private static final String[] TREE_MODES = {"cleared", "warm", "prefetch"};
    private static final int WARM = 1;
    private static final int PREFETCH = 2;
    // AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_DEPTH_FIRST | FLAG_PREFETCH_UNINTERRUPTIBLE (API 33).
    private static final int PREFETCH_STRATEGY = 0x08 | 0x20;
    private static boolean prefetchChildren;

    private static int sampleLeft;

    private Spike() {
    }

    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        print("device sdk=" + Build.VERSION.SDK_INT + " release=" + Build.VERSION.RELEASE
                + " model=" + Build.MANUFACTURER + " " + Build.MODEL);

        HandlerThread thread = new HandlerThread("zesp-spike");
        thread.start();

        long t = SystemClock.elapsedRealtimeNanos();
        UiAutomation automation = create(thread.getLooper());
        print("create " + ms(t) + " ms");

        t = SystemClock.elapsedRealtimeNanos();
        connect(automation);
        print("connect " + ms(t) + " ms");

        AccessibilityServiceInfo info = automation.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS
                | AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
        automation.setServiceInfo(info);

        AtomicInteger events = new AtomicInteger();
        automation.setOnAccessibilityEventListener(e -> events.incrementAndGet());

        print("clearCache via " + clearCache(automation));

        sampleLeft = SAMPLE_LINES;
        for (int mode = 0; mode < TREE_MODES.length; mode++) {
            if (mode == PREFETCH && Build.VERSION.SDK_INT < 33) {
                continue;
            }
            for (int i = 0; i < RUNS; i++) {
                if (mode != WARM) {
                    clearCache(automation);
                }
                t = SystemClock.elapsedRealtimeNanos();
                int[] counts = readTree(automation, mode == PREFETCH);
                print("tree " + TREE_MODES[mode] + " run " + i + ": " + ms(t) + " ms, windows=" + counts[0]
                        + " nodes=" + counts[1]);
            }
        }

        for (int i = 0; i < RUNS; i++) {
            t = SystemClock.elapsedRealtimeNanos();
            Bitmap shot = automation.takeScreenshot();
            long capture = ms(t);
            if (shot == null) {
                print("screenshot run " + i + ": null");
                continue;
            }
            long tScale = SystemClock.elapsedRealtimeNanos();
            Bitmap small = downscale(shot, 720);
            ByteArrayOutputStream jpeg = new ByteArrayOutputStream();
            small.compress(Bitmap.CompressFormat.JPEG, 70, jpeg);
            print("screenshot run " + i + ": capture " + capture + " ms (" + shot.getWidth() + "x" + shot.getHeight()
                    + "), scale+jpeg " + ms(tScale) + " ms, " + jpeg.size() / 1024 + " KB");

            t = SystemClock.elapsedRealtimeNanos();
            Bitmap region = Bitmap.createBitmap(shot, shot.getWidth() / 2 - 32, shot.getHeight() / 2 - 32, 64, 64);
            int pixel = region.getPixel(32, 32);
            print("  region 64x64 crop " + ms(t) + " ms, center=#" + Integer.toHexString(pixel & 0xFFFFFF));
        }

        if (Build.VERSION.SDK_INT >= 34) {
            for (float scale : new float[]{1f, 0.5f, 0.25f}) {
                scaledCapture(scale, null);
            }
            scaledCapture(1f, new Rect(500, 1150, 580, 1250));
        }

        if (Build.VERSION.SDK_INT >= 34) {
            probeCaptureApi();
        }

        print("stale-cache test: warm read, open shade, warm read, close shade, warm read");
        sampleLeft = 0;
        print("  before: " + signature(automation) + ", events=" + events.get());
        events.set(0);
        shell("cmd statusbar expand-notifications");
        SystemClock.sleep(800);
        print("  shade open: " + signature(automation) + ", events=" + events.get());
        events.set(0);
        shell("cmd statusbar collapse");
        SystemClock.sleep(800);
        print("  shade closed: " + signature(automation) + ", events=" + events.get());

        automation.getClass().getMethod("disconnect").invoke(automation);
        print("done");
        System.exit(0);
    }

    private static UiAutomation create(Looper looper) throws Exception {
        Class<?> connectionClass = Class.forName("android.app.UiAutomationConnection");
        Class<?> connectionInterface = Class.forName("android.app.IUiAutomationConnection");
        Object connection = connectionClass.getDeclaredConstructor().newInstance();
        try {
            Constructor<UiAutomation> ctor = UiAutomation.class.getDeclaredConstructor(Looper.class, connectionInterface);
            ctor.setAccessible(true);
            print("constructor Looper");
            return ctor.newInstance(looper, connection);
        } catch (NoSuchMethodException e) {
            Constructor<UiAutomation> ctor = UiAutomation.class.getDeclaredConstructor(Context.class, connectionInterface);
            ctor.setAccessible(true);
            print("constructor Context");
            return ctor.newInstance(systemContext(), connection);
        }
    }

    private static void connect(UiAutomation automation) throws Exception {
        Method connect = UiAutomation.class.getDeclaredMethod("connect", int.class);
        connect.setAccessible(true);
        connect.invoke(automation, FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
    }

    private static String clearCache(UiAutomation automation) {
        try {
            Method m = UiAutomation.class.getDeclaredMethod("clearCache");
            m.setAccessible(true);
            m.invoke(automation);
            return "UiAutomation.clearCache()";
        } catch (Exception ignored) {
        }
        try {
            Class<?> client = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
            Object instance = client.getMethod("getInstance").invoke(null);
            try {
                client.getMethod("clearCache").invoke(instance);
                return "AccessibilityInteractionClient.clearCache()";
            } catch (NoSuchMethodException e) {
                Method idField = UiAutomation.class.getDeclaredMethod("getConnectionId");
                idField.setAccessible(true);
                client.getMethod("clearCache", int.class).invoke(instance, idField.invoke(automation));
                return "AccessibilityInteractionClient.clearCache(int)";
            }
        } catch (Exception e) {
            return "none (" + e + ")";
        }
    }

    private static int[] readTree(UiAutomation automation, boolean prefetch) {
        int[] nodes = {0};
        List<AccessibilityWindowInfo> windows = automation.getWindows();
        for (AccessibilityWindowInfo window : windows) {
            AccessibilityNodeInfo root = prefetch ? window.getRoot(PREFETCH_STRATEGY) : window.getRoot();
            if (root == null) {
                log("window type=" + window.getType() + " (root withheld)");
                continue;
            }
            log("window type=" + window.getType() + " " + root.getPackageName());
            prefetchChildren = prefetch;
            walk(root, 0, nodes);
            prefetchChildren = false;
        }
        return new int[]{windows.size(), nodes[0]};
    }

    private static void walk(AccessibilityNodeInfo node, int depth, int[] count) {
        if (count[0] >= MAX_NODES || depth > MAX_DEPTH) {
            return;
        }
        count[0]++;
        CharSequence text = node.getText();
        CharSequence desc = node.getContentDescription();
        if (text != null || desc != null || node.isClickable()) {
            Rect bounds = new Rect();
            node.getBoundsInScreen(bounds);
            log(indent(depth) + shortClass(node.getClassName()) + (node.isClickable() ? " clickable" : "")
                    + (text != null ? " \"" + text + "\"" : "") + (desc != null ? " desc=\"" + desc + "\"" : "")
                    + " " + bounds.toShortString());
        }
        for (int i = 0; i < node.getChildCount(); i++) {
            AccessibilityNodeInfo child = prefetchChildren ? node.getChild(i, PREFETCH_STRATEGY) : node.getChild(i);
            if (child != null) {
                walk(child, depth + 1, count);
            }
        }
    }

    private static String signature(UiAutomation automation) {
        long t = SystemClock.elapsedRealtimeNanos();
        StringBuilder sb = new StringBuilder();
        int nodes = 0;
        for (AccessibilityWindowInfo window : automation.getWindows()) {
            AccessibilityNodeInfo root = window.getRoot();
            sb.append(root == null ? "?" : shortClass(root.getPackageName())).append(' ');
            if (root != null) {
                int[] count = {0};
                walk(root, 0, count);
                nodes += count[0];
            }
        }
        return sb + "nodes=" + nodes + " (" + ms(t) + " ms)";
    }

    private static void shell(String command) throws Exception {
        Runtime.getRuntime().exec(new String[]{"sh", "-c", command}).waitFor();
    }

    private static void probeCaptureApi() {
        try {
            for (Class<?> c : Class.forName("android.window.ScreenCapture").getDeclaredClasses()) {
                print("  ScreenCapture inner: " + c.getName());
            }
        } catch (Throwable e) {
            print("  ScreenCapture: " + e);
        }
        try {
            Object wm = Class.forName("android.view.WindowManagerGlobal").getMethod("getWindowManagerService").invoke(null);
            for (Method m : wm.getClass().getMethods()) {
                if (m.getName().toLowerCase().contains("capture") || m.getName().toLowerCase().contains("screenshot")) {
                    print("  IWindowManager." + m.getName() + java.util.Arrays.toString(m.getParameterTypes()));
                }
            }
        } catch (Throwable e) {
            print("  IWindowManager: " + e);
        }
    }

    /** Hidden API 34+: WindowManager.captureDisplay with GPU-side scale and crop. */
    private static void scaledCapture(float scale, Rect crop) {
        String label = "captureDisplay scale=" + scale + (crop != null ? " crop=" + crop.toShortString() : "");
        try {
            Class<?> capture = Class.forName("android.window.ScreenCapture");
            Class<?> builderClass = Class.forName("android.window.ScreenCapture$CaptureArgs$Builder");
            Class<?> argsClass = Class.forName("android.window.ScreenCapture$CaptureArgs");
            Class<?> listenerClass = Class.forName("android.window.ScreenCapture$ScreenCaptureListener");
            Object wm = Class.forName("android.view.WindowManagerGlobal").getMethod("getWindowManagerService").invoke(null);
            Method captureDisplay = wm.getClass().getMethod("captureDisplay", int.class, argsClass, listenerClass);

            for (int i = 0; i < 3; i++) {
                long t = SystemClock.elapsedRealtimeNanos();
                Object builder = builderClass.getDeclaredConstructor().newInstance();
                builderClass.getMethod("setFrameScale", float.class).invoke(builder, scale);
                if (crop != null) {
                    builderClass.getMethod("setSourceCrop", Rect.class).invoke(builder, crop);
                }
                Object args = builderClass.getMethod("build").invoke(builder);
                Object listener = capture.getMethod("createSyncCaptureListener").invoke(null);
                captureDisplay.invoke(wm, 0, args, listener);
                Object buffer = listener.getClass().getMethod("getBuffer").invoke(listener);
                Bitmap hw = (Bitmap) buffer.getClass().getMethod("asBitmap").invoke(buffer);
                long captured = ms(t);
                Bitmap sw = hw.copy(Bitmap.Config.ARGB_8888, false);
                print(label + " run " + i + ": capture " + captured + " ms, +copy " + ms(t) + " ms ("
                        + sw.getWidth() + "x" + sw.getHeight() + ")");
            }
        } catch (Throwable e) {
            print(label + ": failed " + e);
        }
    }

    private static Bitmap downscale(Bitmap bitmap, int maxSide) {
        float scale = (float) maxSide / Math.max(bitmap.getWidth(), bitmap.getHeight());
        if (scale >= 1) {
            return bitmap;
        }
        return Bitmap.createScaledBitmap(bitmap, Math.round(bitmap.getWidth() * scale),
                Math.round(bitmap.getHeight() * scale), true);
    }

    private static Context systemContext() throws Exception {
        Class<?> threadClass = Class.forName("android.app.ActivityThread");
        Object thread = threadClass.getMethod("systemMain").invoke(null);
        return (Context) threadClass.getMethod("getSystemContext").invoke(thread);
    }

    private static String shortClass(CharSequence name) {
        if (name == null) {
            return "?";
        }
        String s = name.toString();
        return s.substring(s.lastIndexOf('.') + 1);
    }

    private static String indent(int depth) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < Math.min(depth, 12); i++) {
            sb.append("  ");
        }
        return sb.toString();
    }

    private static void log(String line) {
        if (sampleLeft > 0) {
            sampleLeft--;
            print("  | " + line);
        }
    }

    private static long ms(long startNanos) {
        return (SystemClock.elapsedRealtimeNanos() - startNanos) / 1_000_000;
    }

    private static void print(String line) {
        System.out.println(line);
        System.out.flush();
    }
}
