package com.zesp.agent;

import android.app.UiAutomation;
import android.graphics.Bitmap;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Build;
import android.os.HandlerThread;
import android.os.Looper;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;

/**
 * The phone agent: run as the shell user through `app_process`, it holds the device's one
 * UiAutomation connection and answers tree, screenshot and settle requests from Zesp Connect over a
 * local socket that adb reverses to the computer. It exits as soon as that socket closes.
 * Usage: Main <socket name> <token> <protocol version>
 */
public final class Main {
    private static final int PROTOCOL_VERSION = 3;
    private static final long HEARTBEAT_MS = 2000;

    private static final int DEFAULT_MAX_NODES = 2000;
    private static final int DEFAULT_MAX_DEPTH = 80;
    private static final int DEFAULT_BUDGET_MS = 1500;
    private static final int DEFAULT_JPEG_QUALITY = 80;
    private static final int DEFAULT_FIRST_MS = 500;
    private static final int DEFAULT_QUIET_MS = 250;
    private static final int DEFAULT_CAP_MS = 3000;

    private Main() {
    }

    public static void main(String[] args) {
        if (args.length != 3) {
            System.err.println("Usage: Main <socket name> <token> <protocol version>");
            System.exit(2);
        }
        Looper.prepareMainLooper();

        Frames frames;
        try {
            LocalSocket socket = new LocalSocket();
            socket.connect(new LocalSocketAddress(args[0]));
            frames = new Frames(socket.getInputStream(), socket.getOutputStream());
        } catch (IOException e) {
            System.err.println("Error: could not reach Zesp Connect: " + e.getMessage());
            System.exit(1);
            return;
        }

        UiAutomation automation = null;
        try {
            automation = start(frames, args[1], parseVersion(args[2]));
            Events events = new Events();
            automation.setOnAccessibilityEventListener(events);
            serve(automation, events, frames);
        } catch (IOException | InterruptedException ignored) {
            // Zesp Connect closed the link or refused the handshake.
        } finally {
            if (automation != null) {
                Compat.disconnect(automation);
            }
        }
        System.exit(0);
    }

    private static UiAutomation start(Frames frames, String token, int version) throws IOException {
        if (version != PROTOCOL_VERSION) {
            frames.write(Frames.HELLO, 0, hello(token, Compat.FAILED,
                    "Protocol " + version + " requested, the agent speaks " + PROTOCOL_VERSION));
            throw new IOException("Protocol mismatch");
        }

        UiAutomation automation;
        try {
            HandlerThread thread = new HandlerThread("zesp-agent");
            thread.start();
            automation = Compat.connect(thread.getLooper());
        } catch (Throwable e) {
            frames.write(Frames.HELLO, 0, hello(token, Compat.failureReason(e), Compat.describe(e)));
            throw new IOException("UiAutomation unavailable");
        }

        frames.write(Frames.HELLO, 0, hello(token, null, null));
        startHeartbeat(frames);
        return automation;
    }

    private static void serve(UiAutomation automation, Events events, Frames frames)
            throws IOException, InterruptedException {
        TreeWriter tree = new TreeWriter(automation);
        while (true) {
            Frames.Frame request = frames.read();
            if (request.kind == Frames.BYE) {
                return;
            }
            try {
                JSONObject options = request.payload.length == 0 ? new JSONObject() : new JSONObject(request.text());
                switch (request.kind) {
                    case Frames.TREE:
                        frames.write(Frames.RESULT, request.seq, tree.read(
                                options.optInt("maxNodes", DEFAULT_MAX_NODES),
                                options.optInt("maxDepth", DEFAULT_MAX_DEPTH),
                                options.optInt("budgetMs", DEFAULT_BUDGET_MS)));
                        break;
                    case Frames.MARK:
                        frames.write(Frames.RESULT, request.seq, mark(events));
                        break;
                    case Frames.SETTLE:
                        frames.write(Frames.RESULT, request.seq, events.settle(
                                options.optLong("since", 0),
                                options.optInt("firstMs", DEFAULT_FIRST_MS),
                                options.optInt("quietMs", DEFAULT_QUIET_MS),
                                options.optInt("capMs", DEFAULT_CAP_MS)));
                        break;
                    case Frames.SCREENSHOT:
                        frames.write(Frames.IMAGE, request.seq, screenshot(automation, options));
                        break;
                    default:
                        frames.write(Frames.ERROR, request.seq, Json.error("Unknown request " + request.kind));
                }
            } catch (JSONException | RuntimeException e) {
                frames.write(Frames.ERROR, request.seq, Json.error(Compat.describe(e)));
            }
        }
    }

    /** The screen-change count plus whether the screen is on and locked, which every action checks first. */
    private static String mark(Events events) {
        StringBuilder out = new StringBuilder("{");
        events.mark(out);
        Compat.appendScreenState(out);
        return out.append('}').toString();
    }

    private static byte[] screenshot(UiAutomation automation, JSONObject options) {
        Bitmap shot = automation.takeScreenshot();
        if (shot == null) {
            throw new IllegalStateException("The screen could not be captured");
        }
        Bitmap image = downscale(Compat.software(shot), options.optInt("maxSide", 0));
        boolean jpeg = "jpeg".equals(options.optString("format"));
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        image.compress(jpeg ? Bitmap.CompressFormat.JPEG : Bitmap.CompressFormat.PNG,
                options.optInt("quality", DEFAULT_JPEG_QUALITY), out);
        return out.toByteArray();
    }

    /** `maxSide` 0 keeps the full size, which matches node bounds pixel for pixel. */
    private static Bitmap downscale(Bitmap bitmap, int maxSide) {
        int longest = Math.max(bitmap.getWidth(), bitmap.getHeight());
        if (maxSide <= 0 || longest <= maxSide) {
            return bitmap;
        }
        float scale = (float) maxSide / longest;
        return Bitmap.createScaledBitmap(bitmap, Math.round(bitmap.getWidth() * scale),
                Math.round(bitmap.getHeight() * scale), true);
    }

    /** Lets Zesp Connect tell a stuck agent from an idle one without spawning adb. */
    private static void startHeartbeat(Frames frames) {
        Thread thread = new Thread(() -> {
            try {
                while (true) {
                    Thread.sleep(HEARTBEAT_MS);
                    frames.heartbeat();
                }
            } catch (IOException | InterruptedException ignored) {
                // The request loop sees the closed socket too and shuts down.
            }
        }, "zesp-agent-heartbeat");
        thread.setDaemon(true);
        thread.start();
    }

    private static String hello(String token, String reason, String message) {
        StringBuilder out = new StringBuilder("{\"token\":");
        Json.string(out, token).append(",\"version\":").append(PROTOCOL_VERSION)
                .append(",\"sdk\":").append(Build.VERSION.SDK_INT);
        if (reason != null) {
            out.append(",\"failure\":{\"reason\":");
            Json.string(out, reason).append(",\"message\":");
            Json.string(out, message).append('}');
        }
        return out.append('}').toString();
    }

    private static int parseVersion(String value) {
        try {
            return Integer.parseInt(value);
        } catch (NumberFormatException e) {
            return -1;
        }
    }
}
