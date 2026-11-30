package com.syameimarukoa.xreal_recorder;

import android.media.MediaFormat;

import java.io.ByteArrayOutputStream;
import java.io.File;

/** Writes video/audio straight into the final MP4 fd via the JNI muxer. */
final class StreamingMuxSink implements RecordingMuxer {
    private final int fd;
    private final boolean direct;
    private final long frameDurUs;
    private long handle;
    private boolean failed;
    private boolean closed;
    private boolean videoLogged;
    private int pendingWidth;
    private int pendingHeight;
    private byte[] pendingCsd;
    private byte[] pendingAudioCsd;
    private boolean audioLogged;
    private byte[] gyrfHeader;
    private boolean gyrfHeaderWritten;
    private byte[] pendingFrame;
    private long pendingFramePts;
    private boolean pendingFrameKey;
    private String error = "";

    StreamingMuxSink(int fd, boolean direct, long frameDurUs) {
        this.fd = fd;
        this.direct = direct;
        this.frameDurUs = frameDurUs;
        android.util.Log.i("XrealRec", "mux fd=" + fd + " direct=" + direct
                + " frameDurUs=" + frameDurUs);
    }

    void setGyrfHeader(byte[] header) {
        this.gyrfHeader = header;
        android.util.Log.i("XrealRec", "gyrf header set len=" + header.length);
    }

    @Override
    synchronized public void addVideoTrack(MediaFormat format) {
        byte[] csd = new byte[0];
        java.nio.ByteBuffer buf = format.getByteBuffer("csd-0");
        if (buf != null) {
            csd = new byte[buf.remaining()];
            buf.duplicate().get(csd);
        }
        pendingWidth = format.getInteger(MediaFormat.KEY_WIDTH);
        pendingHeight = format.getInteger(MediaFormat.KEY_HEIGHT);
        pendingCsd = csd;
        if (handle != 0 && csd.length > 0) {
            GyroflowInjector.setCsd(handle, csd);
        }
    }

    @Override
    synchronized public void addAudioTrack(MediaFormat format) {
        java.nio.ByteBuffer buf = format.getByteBuffer("csd-0");
        if (buf != null) {
            byte[] csd = new byte[buf.remaining()];
            buf.duplicate().get(csd);
            pendingAudioCsd = csd;
            if (handle != 0 && csd.length > 0) {
                GyroflowInjector.setAudioCsd(handle, csd);
            }
            android.util.Log.i("XrealRec", "audio csd len=" + csd.length);
        }
    }

    @Override
    synchronized public void writeVideo(byte[] data, long ptsUs, boolean keyFrame) {
        if (!videoLogged) {
            android.util.Log.i("XrealRec", "writeVideo called handle=" + handle);
            videoLogged = true;
        }
        if (failed) {
            return;
        }
        if (handle == 0) {
            byte[] csd = pendingCsd;
            byte[] extracted = UvcSource.extractCsd(data);
            if (extracted != null) {
                csd = extracted;
            }
            if (csd == null) {
                csd = new byte[0];
            }
            // UVC may not carry VPS/SPS/PPS in the first AU. Open with whatever
            // we have; a later addVideoTrack() calls setCsd() before the trailer.
            // The old hold-and-return path is kept for reference below.
            if (false && csd.length == 0) {
                pendingFrame = data;
                pendingFramePts = ptsUs;
                pendingFrameKey = keyFrame;
                return;
            }
            android.util.Log.i("XrealRec", "deferred open csd=" + csd.length);
            android.util.Log.i("XrealRec", "open mux fd=" + fd + " direct=" + direct);
            byte[] audioCsd = pendingAudioCsd != null ? pendingAudioCsd : new byte[0];
            String err = GyroflowInjector.openStreamMuxFdError(fd,
                    pendingWidth, pendingHeight, csd, audioCsd, !direct, frameDurUs);
            if (err != null) {
                fail("openMux fd failed: " + err);
                return;
            }
            handle = GyroflowInjector.lastHandle();
            if (handle == 0) {
                fail("openMux returned no handle");
                return;
            }
            if (pendingFrame != null) {
                byte[] held = pendingFrame;
                long heldPts = pendingFramePts;
                boolean heldKey = pendingFrameKey;
                pendingFrame = null;
                writeVideo(held, heldPts, heldKey);
            }
        }
        byte[] payload = UvcSource.stripParameterSets(data);
        String err = GyroflowInjector.writeVideo(handle, payload, ptsUs, keyFrame);
        if (err != null) {
            StringBuilder head = new StringBuilder();
            for (int i = 0; i < Math.min(32, data.length); i++) {
                head.append(String.format("%02x", data[i] & 0xff));
            }
            android.util.Log.e("XrealRec", "writeVideo reject len=" + data.length
                    + " key=" + keyFrame + " pts=" + ptsUs + " head=" + head);
            fail(err);
        }
    }

    @Override
    synchronized public void writeAudio(byte[] data, long ptsUs) {
        if (failed || handle == 0) {
            return;
        }
        if (!GyroflowInjector.writeAudio(handle, data, ptsUs)) {
            fail("writeAudio failed");
        } else if (!audioLogged) {
            StringBuilder h = new StringBuilder();
            for (int i = 0; i < Math.min(12, data.length); i++) {
                h.append(String.format("%02x", data[i] & 0xff));
            }
            android.util.Log.i("XrealRec", "audio first frame len=" + data.length + " head=" + h);
            audioLogged = true;
        }
    }

    @Override
    synchronized public void writeGyrf(byte[] data, long ptsUs) {
        if (failed || handle == 0 || closed) {
            return;
        }
        if (gyrfHeader != null && !gyrfHeaderWritten) {
            android.util.Log.i("XrealRec", "gyrf header injected");
            int insert = 0;
            if (data.length > 1 && (data[0] & 0xff) == 0x0a) {
                insert = 2 + (data[1] & 0xff);
            }
            if (insert + 1 < data.length && (data[insert] & 0xff) == 0x10) {
                insert += 2;
            }
            ByteArrayOutputStream merged = new ByteArrayOutputStream(
                    data.length + gyrfHeader.length + 8);
            merged.write(data, 0, insert);
            merged.write(0x1a);
            int len = gyrfHeader.length;
            while (len >= 0x80) {
                merged.write((len & 0x7f) | 0x80);
                len >>>= 7;
            }
            merged.write(len);
            merged.write(gyrfHeader, 0, gyrfHeader.length);
            merged.write(data, insert, data.length - insert);
            data = merged.toByteArray();
            gyrfHeaderWritten = true;
        }
        if (!GyroflowInjector.writeGyrf(handle, data, ptsUs)) {
            fail("writeGyrf failed");
        }
    }

    @Override
    public void startVideoOnly() {
    }

    @Override
    synchronized public void finish() {
        close();
    }

    void close() {
        if (handle != 0 && !closed) {
            if (!GyroflowInjector.closeMux(handle)) {
                failed = true;
                error = "closeMux failed";
            }
            closed = true;
            handle = 0;
        } else {
            closed = true;
        }
    }

    @Override
    public void discard() {
        if (handle != 0 && !closed) {
            GyroflowInjector.closeMux(handle);
            closed = true;
            handle = 0;
        }
    }

    private void fail(String message) {
        failed = true;
        error = message;
        android.util.Log.e("XrealRec", "mux fail: " + message);
    }

    @Override
    public boolean isFailed() {
        return failed;
    }

    @Override
    public String getError() {
        return error;
    }
}
