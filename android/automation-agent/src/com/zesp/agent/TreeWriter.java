package com.zesp.agent;

import android.app.UiAutomation;
import android.graphics.Rect;
import android.os.SystemClock;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import java.util.List;

/**
 * Writes every window's nodes as JSON, depth-first with a depth per node. The shape and flag bits
 * are mirrored in services/automation/protocol.rs.
 */
final class TreeWriter {
    private static final int CLICKABLE = 1;
    private static final int LONG_CLICKABLE = 1 << 1;
    private static final int SCROLLABLE = 1 << 2;
    private static final int CHECKABLE = 1 << 3;
    private static final int CHECKED = 1 << 4;
    private static final int FOCUSABLE = 1 << 5;
    private static final int FOCUSED = 1 << 6;
    private static final int SELECTED = 1 << 7;
    private static final int ENABLED = 1 << 8;
    private static final int PASSWORD = 1 << 9;
    private static final int EDITABLE = 1 << 10;
    private static final int VISIBLE = 1 << 11;

    private static final int TYPE_APPLICATION = AccessibilityWindowInfo.TYPE_APPLICATION;

    private final UiAutomation automation;
    private final Rect bounds = new Rect();
    private StringBuilder out;
    private int nodes;
    private int maxNodes;
    private int maxDepth;
    private long deadline;
    private boolean truncated;

    TreeWriter(UiAutomation automation) {
        this.automation = automation;
    }

    String read(int maxNodes, int maxDepth, long budgetMs) {
        try {
            return attempt(maxNodes, maxDepth, budgetMs);
        } catch (RuntimeException e) {
            // A node of a window that closed mid-read can throw; one read from a clean cache recovers.
            Compat.clearCache(automation);
            return attempt(maxNodes, maxDepth, budgetMs);
        }
    }

    private String attempt(int maxNodes, int maxDepth, long budgetMs) {
        this.maxNodes = maxNodes;
        this.maxDepth = maxDepth;
        deadline = SystemClock.uptimeMillis() + budgetMs;
        nodes = 0;
        truncated = false;
        out = new StringBuilder(64 * 1024).append("{\"windows\":[");

        int hidden = 0;
        boolean first = true;
        List<AccessibilityWindowInfo> windows = automation.getWindows();
        for (AccessibilityWindowInfo window : windows) {
            AccessibilityNodeInfo root = Compat.root(window);
            if (root == null) {
                // The system withholds some windows (secure or other users' windows).
                hidden++;
                continue;
            }
            first = window(first, window.getType(), window.isActive(), root);
        }
        if (windows.isEmpty()) {
            AccessibilityNodeInfo root = automation.getRootInActiveWindow();
            if (root != null) {
                window(true, TYPE_APPLICATION, true, root);
            }
        }

        out.append("],\"truncated\":").append(truncated).append(",\"hidden\":").append(hidden).append('}');
        String json = out.toString();
        out = null;
        return json;
    }

    private boolean window(boolean first, int type, boolean active, AccessibilityNodeInfo root) {
        if (!first) {
            out.append(',');
        }
        out.append("{\"type\":").append(type).append(",\"active\":").append(active).append(",\"nodes\":[");
        walk(root, 0);
        out.append("]}");
        return false;
    }

    private void walk(AccessibilityNodeInfo node, int depth) {
        if (nodes >= maxNodes || depth > maxDepth || SystemClock.uptimeMillis() > deadline) {
            truncated = true;
            return;
        }
        nodes++;
        // The window's root comes first in its flat node list.
        if (depth > 0) {
            out.append(',');
        }
        node.getBoundsInScreen(bounds);
        out.append("{\"d\":").append(depth);
        field("c", node.getClassName());
        field("p", node.getPackageName());
        field("t", node.getText());
        field("s", node.getContentDescription());
        field("i", node.getViewIdResourceName());
        out.append(",\"b\":[").append(bounds.left).append(',').append(bounds.top).append(',')
                .append(bounds.right).append(',').append(bounds.bottom).append("],\"f\":").append(flags(node)).append('}');

        int count = node.getChildCount();
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo child = Compat.child(node, i);
            if (child != null) {
                walk(child, depth + 1);
            }
        }
    }

    private void field(String key, CharSequence value) {
        if (value != null && value.length() > 0) {
            out.append(",\"").append(key).append("\":");
            Json.string(out, value);
        }
    }

    private static int flags(AccessibilityNodeInfo node) {
        int flags = 0;
        if (node.isClickable()) flags |= CLICKABLE;
        if (node.isLongClickable()) flags |= LONG_CLICKABLE;
        if (node.isScrollable()) flags |= SCROLLABLE;
        if (node.isCheckable()) flags |= CHECKABLE;
        if (node.isChecked()) flags |= CHECKED;
        if (node.isFocusable()) flags |= FOCUSABLE;
        if (node.isFocused()) flags |= FOCUSED;
        if (node.isSelected()) flags |= SELECTED;
        if (node.isEnabled()) flags |= ENABLED;
        if (node.isPassword()) flags |= PASSWORD;
        if (node.isEditable()) flags |= EDITABLE;
        if (node.isVisibleToUser()) flags |= VISIBLE;
        return flags;
    }
}
