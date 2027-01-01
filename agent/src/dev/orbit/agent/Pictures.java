/*
 * Orbit on-device agent. MIT License, see the repository's LICENSE.
 *
 * Live pictures of the screen, in a process of their own so that they never wait for a step
 * (and no step waits for them). Started and ended like {@link Agent}, with the same framing:
 *
 *   FRAME <maxWidth> <quality>  -> base64 JPEG of the screen as it is now
 *
 * The screen is mirrored to a virtual display, as scrcpy does it: the phone hands over each new
 * picture by itself and nothing is done while the screen stands still. After every answer the next
 * pictures are prepared, two at a time: a phone that scrolls needs about 40 ms to compress one.
 */
package dev.orbit.agent;

import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.view.Display;
import android.view.Surface;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.Base64;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public final class Pictures {
    /**
     * A mirror mostly gives its first picture within a few frames. Some phones give none while the
     * screen stands still: then the mirror stays open, and the host takes its pictures another way
     * until something moves.
     */
    static final long FIRST_MS = 500;
    /** Compressing one takes far less. */
    static final long PICTURE_MS = 2000;
    /** A picture prepared longer ago than this is replaced when the screen changed since. */
    static final long FRESH_MS = 60;

    /** Pictures compressed at the same time. */
    static final int AT_ONCE = 2;

    private final Handler handler;

    // All below: only with this object's lock.
    private int width;
    private int quality = 70;
    private int screenWidth;
    private int screenHeight;
    private ImageReader reader;
    private VirtualDisplay mirror;
    /** The newest picture of the screen, not compressed yet. */
    private Image newest;
    private long openedAt;
    /** Counts the mirrors: what an earlier one still compresses is not shown. */
    private int opened;
    /** Numbers of the last picture given to a compressor, compressed and answered. */
    private long taken;
    private long done;
    private long sent;
    private int compressing;
    /** So many more pictures may be compressed before the next request. */
    private int ahead;
    /** Picture number {@link #done}. */
    private byte[] ready;
    private long readyAt;
    private final ArrayDeque<Bitmap> spare = new ArrayDeque<>();
    private final ExecutorService compressors = Executors.newFixedThreadPool(AT_ONCE);

    private static final class NoPictureYet extends Exception {
        NoPictureYet() {
            super("the mirrored screen gave no picture yet");
        }
    }

    private Pictures(Handler handler) {
        this.handler = handler;
    }

    public static void main(String[] args) {
        OutputStream out = new FileOutputStream(FileDescriptor.out);
        try {
            Looper.prepareMainLooper();
            HandlerThread thread = new HandlerThread("orbit-pictures");
            thread.start();
            Pictures pictures = new Pictures(new Handler(thread.getLooper()));
            if (screen()[2] != Display.STATE_OFF) {
                // Says now whether this phone allows it, not at every picture.
                try {
                    pictures.frame(args.length > 0 ? Integer.parseInt(args[0]) : 720, 70);
                } catch (NoPictureYet e) {
                    // Allowed, and the next change of the screen brings one.
                }
            }
            send(out, "READY " + Agent.VERSION + "\n", null);
            BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
            String line;
            while ((line = in.readLine()) != null) {
                String[] p = line.trim().split(" ");
                if (p[0].equals("QUIT")) {
                    send(out, "OK 0\n", null);
                    break;
                }
                byte[] body;
                try {
                    if (!p[0].equals("FRAME")) {
                        throw new IllegalArgumentException("unknown request " + p[0]);
                    }
                    body = pictures.frame(Integer.parseInt(p[1]), Integer.parseInt(p[2]));
                } catch (Throwable t) {
                    send(out, "ERR " + reason(t) + "\n", null);
                    continue;
                }
                send(out, "OK " + body.length + "\n", body);
                pictures.prepare();
            }
            System.exit(0);
        } catch (Throwable t) {
            try {
                send(out, "FAILED " + reason(t) + "\n", null);
            } catch (Throwable ignored) {
                // The host is gone.
            }
            System.exit(1);
        }
    }

    static void send(OutputStream out, String head, byte[] body) throws Exception {
        out.write(head.getBytes(StandardCharsets.UTF_8));
        if (body != null) {
            out.write(body);
        }
        out.flush();
    }

    static String reason(Throwable t) {
        return Agent.oneLine(t instanceof InvocationTargetException && t.getCause() != null ? t.getCause() : t);
    }

    /** Width, height and state of the phone's screen as it is turned now. */
    static int[] screen() throws Exception {
        Class<?> global = Class.forName("android.hardware.display.DisplayManagerGlobal");
        Object manager = global.getMethod("getInstance").invoke(null);
        Object info = global.getMethod("getDisplayInfo", int.class).invoke(manager, Display.DEFAULT_DISPLAY);
        Class<?> c = info.getClass();
        return new int[] {
            c.getField("logicalWidth").getInt(info), c.getField("logicalHeight").getInt(info), c.getField("state").getInt(info),
        };
    }

    synchronized byte[] frame(int maxWidth, int quality) throws Exception {
        int[] screen = screen();
        if (screen[2] == Display.STATE_OFF) {
            throw new IllegalStateException("the screen is off");
        }
        if (mirror == null || screen[0] != screenWidth || screen[1] != screenHeight || maxWidth != width
                || quality != this.quality) {
            this.quality = quality;
            open(screen[0], screen[1], maxWidth);
        }
        long after = sent;
        if (done > sent && newest != null && SystemClock.uptimeMillis() - readyAt > FRESH_MS) {
            // Prepared a while ago, and the screen changed since.
            after = taken;
        }
        long end = SystemClock.uptimeMillis() + PICTURE_MS;
        while (done <= after) {
            if (taken <= after) {
                compressNewest();
            }
            if (ready != null && compressing == 0 && newest == null) {
                // Nothing changed: the last picture is still the screen.
                break;
            }
            boolean none = ready == null && compressing == 0 && newest == null;
            long rest = (none ? openedAt + FIRST_MS : end) - SystemClock.uptimeMillis();
            if (rest <= 0) {
                throw new NoPictureYet();
            }
            wait(rest);
        }
        sent = done;
        return ready;
    }

    /** Get the next pictures ready while the last one travels. */
    synchronized void prepare() {
        ahead = AT_ONCE;
        if (compressNewest()) {
            ahead--;
        }
    }

    private void open(int w, int h, int maxWidth) throws Exception {
        close();
        screenWidth = w;
        screenHeight = h;
        width = maxWidth;
        int toWidth = maxWidth > 0 && w > maxWidth ? maxWidth : w;
        int toHeight = Math.max(1, Math.round(h * (toWidth / (float) w)));
        reader = ImageReader.newInstance(toWidth, toHeight, PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(this::arrived, handler);
        // Hidden: the variant that mirrors a display. The shell user may do that.
        Method create = DisplayManager.class.getMethod("createVirtualDisplay", String.class, int.class, int.class,
                int.class, Surface.class);
        mirror = (VirtualDisplay) create.invoke(null, "orbit", toWidth, toHeight, Display.DEFAULT_DISPLAY,
                reader.getSurface());
        openedAt = SystemClock.uptimeMillis();
    }

    private void close() {
        if (mirror != null) {
            mirror.release();
            mirror = null;
        }
        if (newest != null) {
            newest.close();
            newest = null;
        }
        if (reader != null) {
            reader.close();
            reader = null;
        }
        spare.clear();
        ready = null;
        opened++;
        done = taken;
        sent = taken;
    }

    private synchronized void arrived(ImageReader from) {
        if (from != reader) {
            return;
        }
        // Always taken, also when nobody asks: a full queue would keep old pictures, not new ones.
        Image image = from.acquireLatestImage();
        if (image == null) {
            return;
        }
        if (newest != null) {
            newest.close();
        }
        newest = image;
        if (ahead > 0 && compressNewest()) {
            ahead--;
        }
        notifyAll();
    }

    /** Give the newest picture to a compressor; false when there is none, or all are busy. */
    private boolean compressNewest() {
        if (newest == null || compressing >= AT_ONCE) {
            return false;
        }
        int w = newest.getWidth();
        int h = newest.getHeight();
        Image.Plane plane = newest.getPlanes()[0];
        // Rows can be padded at their end.
        int rowPixels = plane.getRowStride() / plane.getPixelStride();
        Bitmap free = spare.poll();
        Bitmap pixels = free != null ? free : Bitmap.createBitmap(rowPixels, h, Bitmap.Config.ARGB_8888);
        pixels.copyPixelsFromBuffer(plane.getBuffer());
        newest.close();
        newest = null;
        long number = ++taken;
        int from = opened;
        long at = SystemClock.uptimeMillis();
        int quality = this.quality;
        compressing++;
        compressors.execute(() -> {
            byte[] jpeg = null;
            try {
                jpeg = jpeg(pixels, w, h, quality);
            } finally {
                finished(from, number, at, jpeg, pixels);
            }
        });
        return true;
    }

    private static byte[] jpeg(Bitmap pixels, int w, int h, int quality) {
        Bitmap shown = pixels.getWidth() == w ? pixels : Bitmap.createBitmap(pixels, 0, 0, w, h);
        ByteArrayOutputStream jpeg = new ByteArrayOutputStream(256 * 1024);
        shown.compress(Bitmap.CompressFormat.JPEG, Math.max(1, Math.min(100, quality)), jpeg);
        if (shown != pixels) {
            shown.recycle();
        }
        return Base64.getEncoder().encode(jpeg.toByteArray());
    }

    private synchronized void finished(int from, long number, long at, byte[] jpeg, Bitmap pixels) {
        compressing--;
        if (from == opened) {
            spare.add(pixels);
            // The two can end in the other order: never go back to an older picture.
            if (jpeg != null && number > done) {
                done = number;
                ready = jpeg;
                readyAt = at;
            }
        }
        notifyAll();
    }
}
