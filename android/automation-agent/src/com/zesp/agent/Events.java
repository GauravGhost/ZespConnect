package com.zesp.agent;

import android.app.UiAutomation;
import android.os.SystemClock;
import android.view.accessibility.AccessibilityEvent;

/**
 * Counts accessibility events that mean the screen changed, so Zesp Connect can tell when the
 * screen has settled after an action without fixed sleeps. Zesp Connect takes a mark before acting,
 * then asks to settle since that mark; injecting input on another socket can't race the count.
 */
final class Events implements UiAutomation.OnAccessibilityEventListener {
    private static final int CHANGES = AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED
            | AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED
            | AccessibilityEvent.TYPE_WINDOWS_CHANGED
            | AccessibilityEvent.TYPE_VIEW_SCROLLED
            | AccessibilityEvent.TYPE_VIEW_TEXT_CHANGED
            | AccessibilityEvent.TYPE_VIEW_SELECTED
            | AccessibilityEvent.TYPE_VIEW_CLICKED
            | AccessibilityEvent.TYPE_VIEW_FOCUSED;

    private long seq;
    private long lastAt;

    @Override
    public synchronized void onAccessibilityEvent(AccessibilityEvent event) {
        if ((event.getEventType() & CHANGES) == 0) {
            return;
        }
        seq++;
        lastAt = SystemClock.uptimeMillis();
        notifyAll();
    }

    /** Appends the count so far, and how long ago the last change was, so a still-changing screen can be waited out first. */
    synchronized void mark(StringBuilder out) {
        long idle = seq == 0 ? Integer.MAX_VALUE : SystemClock.uptimeMillis() - lastAt;
        out.append("\"seq\":").append(seq).append(",\"idleMs\":").append(idle);
    }

    /**
     * Waits up to `firstMs` for a change after `since`, then for `quietMs` without one. Never runs
     * past `capMs`, so an endlessly animating screen still answers, marked unsettled.
     */
    synchronized String settle(long since, long firstMs, long quietMs, long capMs) throws InterruptedException {
        long now = SystemClock.uptimeMillis();
        long cap = now + capMs;
        long firstBy = Math.min(now + firstMs, cap);
        while (seq <= since && now < firstBy) {
            wait(firstBy - now);
            now = SystemClock.uptimeMillis();
        }
        boolean changed = seq > since;
        boolean settled = true;
        while (changed) {
            long quietAt = lastAt + quietMs;
            if (now >= quietAt) {
                break;
            }
            if (now >= cap) {
                settled = false;
                break;
            }
            wait(Math.min(quietAt, cap) - now);
            now = SystemClock.uptimeMillis();
        }
        return "{\"seq\":" + seq + ",\"changed\":" + changed + ",\"settled\":" + settled + "}";
    }
}
