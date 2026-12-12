package com.zesp.agent;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.content.Context;
import android.graphics.Bitmap;
import android.os.Build;
import android.os.IBinder;
import android.os.Looper;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;

/**
 * Every hidden or version-dependent API call lives here, behind SDK gates, so a breaking Android
 * release changes this one file. Minimum API 24 (connect(int) appeared there).
 */
final class Compat {
    static final String BUSY = "busy";
    static final String UNSUPPORTED = "unsupported";
    static final String FAILED = "failed";

    /** connect(0) would turn TalkBack and other accessibility services off while we are connected. */
    private static final int FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES = 1;
    /** AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_DEPTH_FIRST | FLAG_PREFETCH_UNINTERRUPTIBLE (API 33). */
    private static final int PREFETCH = 0x08 | 0x20;

    private static Object power;
    private static Object window;

    private Compat() {
    }

    /**
     * Appends `"screenOn"`, `"locked"` and `"secure"` (a PIN, pattern or password) to a JSON object
     * being built. A value the system won't report is left out, so Zesp Connect treats it as unknown.
     */
    static void appendScreenState(StringBuilder out) {
        appendFlag(out, "screenOn", call(power(), "isInteractive"));
        Object windows = window();
        appendFlag(out, "locked", call(windows, "isKeyguardLocked"));
        Object secure = call(windows, "isKeyguardSecure", 0);
        appendFlag(out, "secure", secure != null ? secure : call(windows, "isKeyguardSecure"));
    }

    private static void appendFlag(StringBuilder out, String name, Object value) {
        if (value instanceof Boolean) {
            out.append(",\"").append(name).append("\":").append(value);
        }
    }

    private static synchronized Object power() {
        if (power == null) {
            power = service("power", "android.os.IPowerManager$Stub");
        }
        return power;
    }

    private static synchronized Object window() {
        if (window == null) {
            window = service("window", "android.view.IWindowManager$Stub");
        }
        return window;
    }

    private static Object service(String name, String stub) {
        try {
            IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                    .getMethod("getService", String.class).invoke(null, name);
            return Class.forName(stub).getMethod("asInterface", IBinder.class).invoke(null, binder);
        } catch (Exception e) {
            return null;
        }
    }

    /** isKeyguardSecure takes the user id from API 28; the int overload is tried first. */
    private static Object call(Object target, String method, int userId) {
        if (target == null) {
            return null;
        }
        try {
            return target.getClass().getMethod(method, int.class).invoke(target, userId);
        } catch (Exception e) {
            return null;
        }
    }

    private static Object call(Object target, String method) {
        if (target == null) {
            return null;
        }
        try {
            return target.getClass().getMethod(method).invoke(target);
        } catch (Exception e) {
            return null;
        }
    }

    static UiAutomation connect(Looper looper) throws Exception {
        UiAutomation automation = create(looper);
        Method connect = UiAutomation.class.getDeclaredMethod("connect", int.class);
        connect.setAccessible(true);
        connect.invoke(automation, FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);

        AccessibilityServiceInfo info = automation.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS
                | AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
        automation.setServiceInfo(info);
        return automation;
    }

    /** Releases the device's single UiAutomation registration for other tools. */
    static void disconnect(UiAutomation automation) {
        try {
            Method disconnect = UiAutomation.class.getDeclaredMethod("disconnect");
            disconnect.setAccessible(true);
            disconnect.invoke(automation);
        } catch (Exception ignored) {
            // The process exits next; binder death releases the registration anyway.
        }
    }

    /** The reason a connect failure is reported with: someone else holds UiAutomation, the API is missing, or other. */
    static String failureReason(Throwable error) {
        for (Throwable e = error; e != null; e = e.getCause()) {
            String message = e.getMessage();
            if (message != null && message.contains("already registered")) {
                return BUSY;
            }
        }
        boolean missingApi = error instanceof ReflectiveOperationException
                && !(error instanceof InvocationTargetException);
        return missingApi ? UNSUPPORTED : FAILED;
    }

    static String describe(Throwable error) {
        Throwable root = error;
        while (root.getCause() != null) {
            root = root.getCause();
        }
        return root.getMessage() != null ? root.getClass().getSimpleName() + ": " + root.getMessage() : root.toString();
    }

    /** Cold reads prefetch whole subtrees in one IPC on API 33+; warm reads come from the event-maintained cache. */
    static AccessibilityNodeInfo root(AccessibilityWindowInfo window) {
        return Build.VERSION.SDK_INT >= 33 ? window.getRoot(PREFETCH) : window.getRoot();
    }

    static AccessibilityNodeInfo child(AccessibilityNodeInfo node, int index) {
        return Build.VERSION.SDK_INT >= 33 ? node.getChild(index, PREFETCH) : node.getChild(index);
    }

    /** Only for recovery: accessibility events keep the cache valid, and a cleared cache makes the next read 10x slower. */
    static void clearCache(UiAutomation automation) {
        try {
            Method clear = UiAutomation.class.getDeclaredMethod("clearCache");
            clear.setAccessible(true);
            clear.invoke(automation);
            return;
        } catch (Exception ignored) {
            // Not public before API 34; fall through to the interaction client.
        }
        try {
            Class<?> client = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
            Object instance = client.getMethod("getInstance").invoke(null);
            try {
                client.getMethod("clearCache").invoke(instance);
            } catch (NoSuchMethodException e) {
                // API 31+ keeps one cache per connection.
                Method connectionId = UiAutomation.class.getDeclaredMethod("getConnectionId");
                connectionId.setAccessible(true);
                client.getMethod("clearCache", int.class).invoke(instance, connectionId.invoke(automation));
            }
        } catch (Exception ignored) {
            // Nothing else to try; the next read may be stale until events catch up.
        }
    }

    /** Screenshots are hardware bitmaps on newer versions, which cannot be scaled or compressed directly everywhere. */
    static Bitmap software(Bitmap bitmap) {
        if (Build.VERSION.SDK_INT >= 26 && bitmap.getConfig() == Bitmap.Config.HARDWARE) {
            return bitmap.copy(Bitmap.Config.ARGB_8888, false);
        }
        return bitmap;
    }

    private static UiAutomation create(Looper looper) throws Exception {
        Class<?> connectionClass = Class.forName("android.app.UiAutomationConnection");
        Class<?> connectionInterface = Class.forName("android.app.IUiAutomationConnection");
        Object connection = connectionClass.getDeclaredConstructor().newInstance();
        try {
            Constructor<UiAutomation> constructor =
                    UiAutomation.class.getDeclaredConstructor(Looper.class, connectionInterface);
            constructor.setAccessible(true);
            return constructor.newInstance(looper, connection);
        } catch (NoSuchMethodException e) {
            // Newer versions take a Context instead of a Looper.
            Constructor<UiAutomation> constructor =
                    UiAutomation.class.getDeclaredConstructor(Context.class, connectionInterface);
            constructor.setAccessible(true);
            return constructor.newInstance(systemContext(), connection);
        }
    }

    private static Context systemContext() throws Exception {
        Class<?> threadClass = Class.forName("android.app.ActivityThread");
        Object thread = threadClass.getMethod("systemMain").invoke(null);
        return (Context) threadClass.getMethod("getSystemContext").invoke(thread);
    }
}
