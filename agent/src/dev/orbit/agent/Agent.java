/*
 * Orbit on-device agent. MIT License, see the repository's LICENSE.
 *
 * Runs on the phone through `app_process` (no APK, nothing installed), started by the host:
 *
 *   adb shell CLASSPATH=/data/local/tmp/orbit-agent-<hash>.jar app_process / dev.orbit.agent.Agent
 *
 * It connects to UiAutomation the way the `uiautomator` shell command does and then answers
 * requests on stdin/stdout of that same `adb shell`. There is no socket and no `adb forward`,
 * so nothing can outlive the host: when the host's adb process ends, stdin closes and the
 * agent exits (and the shell kills it anyway).
 *
 * Why: `uiautomator dump` starts a new process for every read (~2 s) and refuses screens that
 * never go idle. The agent stays connected, reads the accessibility tree without waiting for
 * idle, and injects input itself instead of starting `input` (another process) for every tap.
 *
 * Protocol: one request per line; each response is `OK <n>\n` followed by n bytes of UTF-8, or
 * `ERR <message>\n`. Lines that start with neither are not responses (the host skips them).
 *
 *   PING                      -> "orbit-agent <version>"
 *   DUMP                      -> uiautomator-compatible XML of the active window
 *   TAP x y
 *   SWIPE x1 y1 x2 y2 ms      (also long press: same start and end point)
 *   FINGER DOWN|MOVE|UP x y   one live touch event, not waited for; x and y are parts of the
 *                             screen, from 0 to 1
 *   TYPE <base64 UTF-8>       key events when the keyboard map can produce every character,
 *                             otherwise appended to the focused field's text (any language)
 *   KEY <keycode> [<keycode>...]  pressed in order (one round trip for many deletes)
 *   ERASE <count>             delete the focused field's last characters (sets its text if it can)
 *   KEYBOARD                  -> "true" if the soft keyboard window is shown, else "false"
 *   FRAME <maxWidth> <quality>  -> base64 JPEG of the screen, scaled down to at most maxWidth
 *                             pixels wide (0 = full size); for live previews, not reports
 *   QUIT                      -> then the process exits
 *
 * DUMP and TAP first wait until no list has scrolled for SCROLL_QUIET_MS (at most
 * SCROLL_WAIT_MAX_MS). A list still coasting after a swipe can look still for a moment (it
 * moves less than a pixel between reads), and a tap on it only stops the scroll; scroll events
 * are a sure sign. Other changes (clocks, spinners) send no scroll events and do not delay.
 */
package dev.orbit.agent;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.List;
import java.util.function.BooleanSupplier;

public final class Agent {
    static final String VERSION = "1";
    /** Deep trees are cut here; real screens are far shallower. */
    static final int MAX_DEPTH = 80;

    static final long SCROLL_QUIET_MS = 250;
    static final long SCROLL_WAIT_MAX_MS = 1500;

    private final UiAutomation ui;
    private final OutputStream out;
    /** Uptime of the last scroll event from any window. */
    private volatile long lastScroll;

    private Agent(UiAutomation ui, OutputStream out) {
        this.ui = ui;
        this.out = out;
        ui.setOnAccessibilityEventListener(e -> {
            if (e.getEventType() == AccessibilityEvent.TYPE_VIEW_SCROLLED) {
                lastScroll = SystemClock.uptimeMillis();
            }
        });
    }

    void waitForScrollToStop() {
        long deadline = SystemClock.uptimeMillis() + SCROLL_WAIT_MAX_MS;
        while (true) {
            long now = SystemClock.uptimeMillis();
            long quietFor = now - lastScroll;
            if (quietFor >= SCROLL_QUIET_MS || now >= deadline) {
                return;
            }
            SystemClock.sleep(Math.min(SCROLL_QUIET_MS - quietFor, deadline - now));
        }
    }

    public static void main(String[] args) {
        // Responses go to the raw stdout descriptor, written and flushed one at a time.
        OutputStream out = new FileOutputStream(FileDescriptor.out);
        try {
            // The accessibility client posts to the main looper; app_process does not make one.
            Looper.prepareMainLooper();
            HandlerThread thread = new HandlerThread("orbit-a11y");
            thread.start();
            UiAutomation ui = connect(thread.getLooper());
            AccessibilityServiceInfo info = ui.getServiceInfo();
            if (info != null) {
                // Like `uiautomator dump --compressed`: important views only, with view ids.
                // UiAutomation includes unimportant views by default; `--compressed` clears it.
                info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
                        | AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS;
                info.flags &= ~AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
                ui.setServiceInfo(info);
            }
            final Agent agent = new Agent(ui, out);
            Thread reader = new Thread(agent::serve, "orbit-requests");
            reader.start();
            agent.send("READY " + VERSION + "\n", null);
            Looper.loop();
        } catch (Throwable t) {
            try {
                out.write(("FAILED " + oneLine(t) + "\n").getBytes(StandardCharsets.UTF_8));
                out.flush();
            } catch (Throwable ignored) {
                // Nothing left to report to.
            }
            System.exit(1);
        }
    }

    /** Same steps as the platform's UiAutomationShellWrapper, through reflection (hidden API). */
    static UiAutomation connect(Looper looper) throws Exception {
        Class<?> connClass = Class.forName("android.app.UiAutomationConnection");
        Class<?> connIface = Class.forName("android.app.IUiAutomationConnection");
        Object connection = connClass.getConstructor().newInstance();
        UiAutomation ui;
        try {
            Constructor<UiAutomation> c = UiAutomation.class.getConstructor(Looper.class, connIface);
            ui = c.newInstance(looper, connection);
        } catch (NoSuchMethodException e) {
            Constructor<UiAutomation> c =
                    UiAutomation.class.getDeclaredConstructor(int.class, Looper.class, connIface);
            c.setAccessible(true);
            ui = c.newInstance(0, looper, connection);
        }
        UiAutomation.class.getMethod("connect").invoke(ui);
        return ui;
    }

    static String oneLine(Throwable t) {
        return String.valueOf(t).replace('\n', ' ').replace('\r', ' ');
    }

    synchronized void send(String head, byte[] body) {
        try {
            out.write(head.getBytes(StandardCharsets.UTF_8));
            if (body != null) {
                out.write(body);
            }
            out.flush();
        } catch (Throwable t) {
            // The host is gone.
            System.exit(0);
        }
    }

    void serve() {
        try {
            BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
            String line;
            while ((line = in.readLine()) != null) {
                handle(line.trim());
            }
        } catch (Throwable ignored) {
            // stdin broke: the host is gone.
        }
        try {
            if (fingerDown != 0) {
                finger("UP", fingerX, fingerY);
            }
        } catch (Throwable ignored) {
            // Nothing more to do.
        }
        System.exit(0);
    }

    void handle(String line) {
        if (line.isEmpty()) {
            return;
        }
        String[] p = line.split(" ");
        byte[] body = new byte[0];
        try {
            switch (p[0]) {
                case "PING":
                    body = ("orbit-agent " + VERSION).getBytes(StandardCharsets.UTF_8);
                    break;
                case "DUMP":
                    waitForScrollToStop();
                    body = dump().getBytes(StandardCharsets.UTF_8);
                    break;
                case "TAP":
                    waitForScrollToStop();
                    tap(Integer.parseInt(p[1]), Integer.parseInt(p[2]));
                    break;
                case "STILL":
                    windowsStill();
                    break;
                case "SWIPE":
                    swipe(Integer.parseInt(p[1]), Integer.parseInt(p[2]), Integer.parseInt(p[3]),
                            Integer.parseInt(p[4]), Long.parseLong(p[5]));
                    break;
                case "FINGER":
                    finger(p[1], Float.parseFloat(p[2]), Float.parseFloat(p[3]));
                    break;
                case "TYPE":
                    type(new String(Base64.getDecoder().decode(p.length > 1 ? p[1] : ""), StandardCharsets.UTF_8));
                    break;
                case "KEY":
                    for (int i = 1; i < p.length; i++) {
                        key(Integer.parseInt(p[i]));
                    }
                    break;
                case "ERASE":
                    erase(Integer.parseInt(p[1]));
                    break;
                case "KEYBOARD":
                    body = String.valueOf(keyboardShown()).getBytes(StandardCharsets.UTF_8);
                    break;
                case "FRAME":
                    body = frame(p.length > 1 ? Integer.parseInt(p[1]) : 0, p.length > 2 ? Integer.parseInt(p[2]) : 70);
                    break;
                case "QUIT":
                    send("OK 0\n", null);
                    System.exit(0);
                    return;
                default:
                    throw new IllegalArgumentException("unknown request " + p[0]);
            }
        } catch (Throwable t) {
            send("ERR " + oneLine(t) + "\n", null);
            return;
        }
        send("OK " + body.length + "\n", body);
    }

    // ------------------------------------------------------------------ frames

    /** A JPEG of the screen as base64 (ASCII, so the shell pipe cannot alter it). */
    byte[] frame(int maxWidth, int quality) {
        Bitmap shot = ui.takeScreenshot();
        if (shot == null) {
            throw new IllegalStateException("the screen could not be captured (secure window or screen off)");
        }
        screenWidth = shot.getWidth();
        screenHeight = shot.getHeight();
        Bitmap out = shot;
        if (maxWidth > 0 && shot.getWidth() > maxWidth) {
            int h = Math.max(1, Math.round(shot.getHeight() * (maxWidth / (float) shot.getWidth())));
            out = Bitmap.createScaledBitmap(shot, maxWidth, h, true);
        }
        ByteArrayOutputStream jpeg = new ByteArrayOutputStream(256 * 1024);
        out.compress(Bitmap.CompressFormat.JPEG, Math.max(1, Math.min(100, quality)), jpeg);
        if (out != shot) {
            out.recycle();
        }
        shot.recycle();
        return Base64.getEncoder().encode(jpeg.toByteArray());
    }

    // ------------------------------------------------------------------ hierarchy

    /** When the last empty window was nudged (see {@link #wakeIfEmpty}). */
    long lastWake;

    /**
     * Flutter sends its accessibility tree along with a frame. An app that has just started and
     * sits idle (a login screen) draws no frame, so the window shows one empty view for as long
     * as nobody touches it; uiautomator sees the same. Moving accessibility focus onto that view
     * and off again draws a frame without any input reaching the app. At most every 3 s.
     */
    AccessibilityNodeInfo wakeIfEmpty(AccessibilityNodeInfo root) {
        AccessibilityNodeInfo host = emptyHost(root, 0);
        long now = SystemClock.uptimeMillis();
        if (host == null || now - lastWake < 3000) {
            return root;
        }
        lastWake = now;
        host.performAction(AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS);
        host.performAction(AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS);
        for (int i = 0; i < 20; i++) {
            SystemClock.sleep(50);
            if (Build.VERSION.SDK_INT >= 34) {
                ui.clearCache();
            }
            AccessibilityNodeInfo r = ui.getRootInActiveWindow();
            if (r == null) {
                r = appWindowRoot();
            }
            if (r != null && emptyHost(r, 0) == null) {
                return r;
            }
        }
        return root;
    }

    /** The childless, unlabeled, focusable view that is a window's only content, or null. */
    static AccessibilityNodeInfo emptyHost(AccessibilityNodeInfo n, int depth) {
        int count = n.getChildCount();
        if (count == 0) {
            Rect r = new Rect();
            n.getBoundsInScreen(r);
            boolean unlabeled = (n.getText() == null || n.getText().length() == 0)
                    && (n.getContentDescription() == null || n.getContentDescription().length() == 0);
            return depth > 0 && n.isFocusable() && unlabeled && r.width() > 200 && r.height() > 200 ? n : null;
        }
        if (count != 1 || depth >= 3) {
            return null;
        }
        AccessibilityNodeInfo c = n.getChild(0);
        return c == null ? null : emptyHost(c, depth + 1);
    }

    /** The root of the focused application window, else of the top one; null if none. */
    AccessibilityNodeInfo appWindowRoot() {
        List<AccessibilityWindowInfo> windows = ui.getWindows();
        AccessibilityNodeInfo top = null;
        for (AccessibilityWindowInfo w : windows) {
            if (w.getType() != AccessibilityWindowInfo.TYPE_APPLICATION) {
                continue;
            }
            AccessibilityNodeInfo r = w.getRoot();
            if (r == null) {
                continue;
            }
            if (w.isFocused() || w.isActive()) {
                return r;
            }
            if (top == null) {
                top = r; // getWindows() lists windows from the top
            }
        }
        return top;
    }

    String dump() {
        // The client-side node cache can miss window changes (an app force-stopped and started
        // again left the launcher as the "active window"). Start every read from fresh data.
        if (Build.VERSION.SDK_INT >= 34) {
            ui.clearCache();
        }
        AccessibilityNodeInfo root = null;
        // Up to 3 s: while an app starts (splash screen, Flutter engine) there is briefly no
        // active window.
        for (int attempt = 0; attempt < 120 && root == null; attempt++) {
            root = ui.getRootInActiveWindow();
            if (root == null) {
                // After an app is force-stopped and started again, the "active window" can stay
                // unset until the next accessibility event. uiautomator reads the window list
                // instead: take the focused (else the top) application window from it.
                root = appWindowRoot();
            }
            if (root == null) {
                SystemClock.sleep(25);
            }
        }
        if (root == null) {
            throw new IllegalStateException("no active window (is the screen on and unlocked?)");
        }
        root = wakeIfEmpty(root);
        Rect clip = new Rect();
        root.getBoundsInScreen(clip);
        StringBuilder sb = new StringBuilder(64 * 1024);
        sb.append("<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">");
        node(sb, root, 0, 0, clip, new Rect());
        sb.append("</hierarchy>");
        return sb.toString();
    }

    /** Same attributes and rules as uiautomator's dumper: invisible children are skipped. */
    static void node(StringBuilder sb, AccessibilityNodeInfo n, int index, int depth, Rect clip, Rect r) {
        n.getBoundsInScreen(r);
        if (!r.intersect(clip)) {
            r.setEmpty();
        }
        sb.append("<node index=\"").append(index).append('"');
        attr(sb, "text", n.getText());
        attr(sb, "resource-id", n.getViewIdResourceName());
        attr(sb, "class", n.getClassName());
        attr(sb, "package", n.getPackageName());
        attr(sb, "content-desc", n.getContentDescription());
        if (Build.VERSION.SDK_INT >= 26) {
            attr(sb, "hint", n.getHintText());
        }
        flag(sb, "checkable", n.isCheckable());
        flag(sb, "checked", n.isChecked());
        flag(sb, "clickable", n.isClickable());
        flag(sb, "enabled", n.isEnabled());
        flag(sb, "focusable", n.isFocusable());
        flag(sb, "focused", n.isFocused());
        flag(sb, "scrollable", n.isScrollable());
        flag(sb, "long-clickable", n.isLongClickable());
        flag(sb, "password", n.isPassword());
        flag(sb, "selected", n.isSelected());
        sb.append(" bounds=\"[").append(r.left).append(',').append(r.top).append("][")
                .append(r.right).append(',').append(r.bottom).append("]\"");
        int count = depth < MAX_DEPTH ? n.getChildCount() : 0;
        boolean open = false;
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo c = n.getChild(i);
            if (c == null || !c.isVisibleToUser()) {
                continue;
            }
            if (!open) {
                sb.append('>');
                open = true;
            }
            node(sb, c, i, depth + 1, clip, r);
        }
        sb.append(open ? "</node>" : "/>");
    }

    static void flag(StringBuilder sb, String name, boolean v) {
        sb.append(' ').append(name).append("=\"").append(v ? "true" : "false").append('"');
    }

    static void attr(StringBuilder sb, String name, CharSequence v) {
        sb.append(' ').append(name).append("=\"");
        if (v != null) {
            for (int i = 0; i < v.length(); i++) {
                char c = v.charAt(i);
                switch (c) {
                    case '&': sb.append("&amp;"); break;
                    case '<': sb.append("&lt;"); break;
                    case '>': sb.append("&gt;"); break;
                    case '"': sb.append("&quot;"); break;
                    case '\n': sb.append("&#10;"); break;
                    case '\r': sb.append("&#13;"); break;
                    case '\t': sb.append("&#9;"); break;
                    default:
                        // XML 1.0 forbids the other control characters.
                        if (c >= 0x20) {
                            sb.append(c);
                        }
                }
            }
        }
        sb.append('"');
    }

    boolean keyboardShown() {
        if (Build.VERSION.SDK_INT >= 34) {
            ui.clearCache();
        }
        List<AccessibilityWindowInfo> windows = ui.getWindows();
        if (windows == null) {
            return false;
        }
        for (AccessibilityWindowInfo w : windows) {
            if (w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD) {
                return true;
            }
        }
        return false;
    }

    // ------------------------------------------------------------------ input

    void tap(int x, int y) {
        long now = SystemClock.uptimeMillis();
        // Only the last event waits until the app has handled it, so the next screen read does
        // not race the tap. Most of a tap's ~33 ms is the platform waiting for window
        // animations before DOWN and after UP (UiAutomationConnection.injectInputEvent); that
        // wait is kept on purpose: the tap lands on what is really on screen.
        touch(MotionEvent.ACTION_DOWN, x, y, now, now, false);
        touch(MotionEvent.ACTION_UP, x, y, now, now + 40, true);
    }

    void swipe(int x1, int y1, int x2, int y2, long ms) {
        long down = SystemClock.uptimeMillis();
        long dur = Math.max(ms, 40);
        int steps = (int) Math.max(5, Math.min(200, dur / 10));
        touch(MotionEvent.ACTION_DOWN, x1, y1, down, down, false);
        for (int i = 1; i < steps; i++) {
            float f = (float) i / steps;
            long t = down + (long) (dur * f);
            sleepUntil(t);
            touch(MotionEvent.ACTION_MOVE, x1 + (x2 - x1) * f, y1 + (y2 - y1) * f, down, t, false);
        }
        sleepUntil(down + dur);
        touch(MotionEvent.ACTION_UP, x2, y2, down, down + dur, true);
    }

    /** When the live finger went down; 0 while it is up. */
    private long fingerDown;
    private float fingerX;
    private float fingerY;
    /** The size of the last picture: the screen the way it is turned now. */
    private int screenWidth;
    private int screenHeight;

    void finger(String phase, float x, float y) {
        if (screenWidth == 0) {
            frame(1, 1);
        }
        long now = SystemClock.uptimeMillis();
        int action = MotionEvent.ACTION_MOVE;
        if (phase.equals("DOWN")) {
            action = MotionEvent.ACTION_DOWN;
            fingerDown = now;
        } else if (phase.equals("UP")) {
            action = MotionEvent.ACTION_UP;
        }
        if (fingerDown == 0) {
            return;
        }
        long down = fingerDown;
        fingerX = x;
        fingerY = y;
        if (action == MotionEvent.ACTION_UP) {
            fingerDown = 0;
        }
        touch(action, Math.min(x, 0.9999f) * screenWidth, Math.min(y, 0.9999f) * screenHeight, down, now, false);
    }

    static void sleepUntil(long uptime) {
        long d = uptime - SystemClock.uptimeMillis();
        if (d > 0) {
            SystemClock.sleep(d);
        }
    }

    void touch(int action, float x, float y, long downTime, long eventTime, boolean wait) {
        MotionEvent e = MotionEvent.obtain(downTime, eventTime, action, x, y, 0);
        e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        try {
            inject(e, wait);
        } finally {
            e.recycle();
        }
    }

    /**
     * A key press, waited for until the app has handled it but not until the window animation it
     * starts has ended: that took about 0.6 s for each Back. The host reads the screen until it
     * is still, so nothing is done on a moving one. Taps keep the platform's wait: it is short.
     */
    void inject(InputEvent e) {
        if (injectNoAnimationWait != null) {
            try {
                if (!Boolean.TRUE.equals(injectNoAnimationWait.invoke(ui, e, true, false))) {
                    throw new IllegalStateException("the system refused the input event");
                }
                return;
            } catch (InvocationTargetException x) {
                // It ran and failed: the key may have been sent, so do not send it again.
                throw new IllegalStateException(oneLine(x.getCause()));
            } catch (ReflectiveOperationException x) {
                // Nothing was sent by a call that is not allowed: use the public way from now on.
                injectNoAnimationWait = null;
            }
        }
        inject(e, true);
    }

    /** {@code injectInputEvent(event, sync, waitForAnimations)}: hidden, not on every Android. */
    private Method injectNoAnimationWait = findInject();

    private static Method findInject() {
        try {
            return UiAutomation.class.getMethod("injectInputEvent", InputEvent.class, boolean.class, boolean.class);
        } catch (ReflectiveOperationException e) {
            return null;
        }
    }

    void inject(InputEvent e, boolean wait) {
        if (!ui.injectInputEvent(e, wait)) {
            throw new IllegalStateException("the system refused the input event");
        }
    }

    /**
     * Wait until no window slides or fades. Android holds every touch back until then, so a point
     * read from a window on its way is the wrong one by the time the finger comes down.
     */
    void windowsStill() throws ReflectiveOperationException {
        UiAutomation.class.getMethod("syncInputTransactions", boolean.class).invoke(ui, true);
    }

    void key(int code) {
        long now = SystemClock.uptimeMillis();
        inject(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0,
                InputDevice.SOURCE_KEYBOARD));
        inject(new KeyEvent(now, SystemClock.uptimeMillis(), KeyEvent.ACTION_UP, code, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD));
    }

    /**
     * Delete the last {@code count} characters of the focused field: select them and press Delete
     * once (key presses take ~90 ms each in some apps). A field that cannot select gets its text
     * set instead, and one that allows neither gets End and Delete presses.
     *
     * Setting the text is not the first choice: a key sent right after it was lost in about 1 of 5
     * tries when the field had just been tapped (Settings' search, Android 17).
     */
    void erase(int count) {
        if (Build.VERSION.SDK_INT >= 34) {
            ui.clearCache();
        }
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        if (root == null) {
            root = appWindowRoot();
        }
        AccessibilityNodeInfo field = root == null ? null : root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (field != null && field.isEditable()) {
            if (Build.VERSION.SDK_INT >= 26 && field.isShowingHintText()) {
                return; // Empty already.
            }
            String text = typedText(field);
            int length = text.codePointCount(0, text.length());
            int from = count >= length ? 0 : text.offsetByCodePoints(0, length - count);
            if (from < text.length() && deleteFrom(field, from, text.length())) {
                return;
            }
            // A password field shows dots, so only "everything" can be computed from it.
            if (from == 0 || !field.isPassword()) {
                Bundle args = new Bundle();
                args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,
                        text.substring(0, from));
                if (field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) {
                    return;
                }
            }
        }
        key(KeyEvent.KEYCODE_MOVE_END);
        for (int i = 0; i < count; i++) {
            key(KeyEvent.KEYCODE_DEL);
        }
    }

    /** What is in the field, without the hint an empty one shows. */
    static String typedText(AccessibilityNodeInfo field) {
        CharSequence text = field.getText();
        return text == null || (Build.VERSION.SDK_INT >= 26 && field.isShowingHintText()) ? "" : text.toString();
    }

    /**
     * Select from {@code from} to the end and press Delete. False when the field did not select
     * exactly that (nothing was pressed then) or its text is not gone soon after.
     */
    boolean deleteFrom(AccessibilityNodeInfo field, int from, int end) {
        Bundle args = new Bundle();
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, from);
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, end);
        if (!field.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, args)) {
            return false;
        }
        // Some apps tell of the new selection, and of the new text, a frame or two later.
        if (!comesTrue(field, () -> field.getTextSelectionStart() == from && field.getTextSelectionEnd() == end)) {
            return false;
        }
        key(KeyEvent.KEYCODE_DEL);
        // Delete was pressed: the caller must not press it again for part of a password, where it
        // cannot set the rest either.
        return comesTrue(field, () -> typedText(field).length() <= from) || (from > 0 && field.isPassword());
    }

    /** Read the field again until {@code wanted} holds, for at most 300 ms. */
    static boolean comesTrue(AccessibilityNodeInfo field, BooleanSupplier wanted) {
        long until = SystemClock.uptimeMillis() + 300;
        while (true) {
            if (field.refresh() && wanted.getAsBoolean()) {
                return true;
            }
            if (SystemClock.uptimeMillis() >= until) {
                return false;
            }
            SystemClock.sleep(10);
        }
    }

    void type(String text) {
        if (text.isEmpty()) {
            return;
        }
        KeyEvent[] events = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(text.toCharArray());
        if (events != null) {
            for (KeyEvent e : events) {
                // The key of a capital or a sign says itself that Shift is held. Pressing and
                // letting go of Shift around each one only adds two keys for the app to handle:
                // about 20 ms each in a Flutter app.
                if (KeyEvent.isModifierKey(e.getKeyCode())) {
                    continue;
                }
                inject(KeyEvent.changeTimeRepeat(e, SystemClock.uptimeMillis(), 0));
            }
            return;
        }
        // Characters no key produces (other scripts, emoji): set the field's text instead.
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        AccessibilityNodeInfo field = root == null ? null : root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (field == null || !field.isEditable()) {
            throw new IllegalStateException("no text field has focus: tap the field first");
        }
        CharSequence current = field.getText();
        String base = current == null || field.isShowingHintText() ? "" : current.toString();
        Bundle args = new Bundle();
        args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, base + text);
        if (!field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) {
            throw new IllegalStateException("the focused field did not accept the text");
        }
    }
}
