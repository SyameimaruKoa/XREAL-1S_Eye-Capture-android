package com.syameimarukoa.xreal_recorder;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/** Creates a user-visible MP4 without requiring direct filesystem access. */
final class RecordingOutput {
    private final Context context;
    private final ContentResolver resolver;
    private final Uri uri;
    private final boolean pendingMedia;
    private final String filename;
    private final Uri tree;
    private final File outputFile;
    private RecordingMuxer rawSink;
    private ParcelFileDescriptor rawPfd;
    private boolean completed;

    private RecordingOutput(Context context, ContentResolver resolver, Uri uri,
                            boolean pendingMedia, String filename, Uri tree, File outputFile) {
        this.context = context;
        this.resolver = resolver;
        this.uri = uri;
        this.pendingMedia = pendingMedia;
        this.filename = filename;
        this.tree = tree;
        this.outputFile = outputFile;
    }

    static RecordingOutput create(Context context, Uri tree, long captureTimeMs) throws IOException {
        File dir = context.getExternalFilesDir(Environment.DIRECTORY_MOVIES);
        if (dir == null) {
            dir = new File(context.getFilesDir(), "Movies");
        }
        if (!dir.exists() && !dir.mkdirs()) {
            throw new IOException("Could not create output directory");
        }
        String filename = nextFilename(context.getContentResolver(), tree, "mp4", captureTimeMs);
        ContentResolver resolver = context.getContentResolver();
        Uri uri;
        if (tree != null) {
            Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree,
                    DocumentsContract.getTreeDocumentId(tree));
            uri = DocumentsContract.createDocument(resolver, parent, "video/mp4", filename);
        } else {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.DISPLAY_NAME, filename);
            values.put(MediaStore.MediaColumns.MIME_TYPE, "video/mp4");
            values.put(MediaStore.MediaColumns.RELATIVE_PATH,
                    Environment.DIRECTORY_DCIM + "/100XREAL");
            values.put(MediaStore.MediaColumns.IS_PENDING, 1);
            uri = resolver.insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, values);
        }
        if (uri == null) {
            throw new IOException("Could not create a recording in the selected location");
        }
        return new RecordingOutput(context, resolver, uri, tree == null,
                filename, tree, new File(dir, filename));
    }

    private static String nextFilename(ContentResolver resolver, Uri tree,
                                       String extension, long captureTimeMs) throws IOException {
        String base = "VID_" + new SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)
                .format(new Date(captureTimeMs));
        Uri children;
        String selection = null;
        String[] selectionArgs = null;
        if (tree != null) {
            children = DocumentsContract.buildChildDocumentsUriUsingTree(tree,
                    DocumentsContract.getTreeDocumentId(tree));
        } else {
            children = MediaStore.Video.Media.EXTERNAL_CONTENT_URI;
            selection = MediaStore.Video.Media.RELATIVE_PATH + "=?";
            selectionArgs = new String[]{Environment.DIRECTORY_DCIM + "/100XREAL/"};
        }
        ensureNameAvailable(resolver, children, selection, selectionArgs, base);
        if (tree == null) {
            ensureNameAvailable(resolver, MediaStore.Files.getContentUri("external"),
                    MediaStore.MediaColumns.RELATIVE_PATH + "=?",
                    new String[]{Environment.DIRECTORY_DOCUMENTS + "/XREAL/100XREAL/"},
                    base);
        }
        return base + "." + extension;
    }

    private static void ensureNameAvailable(ContentResolver resolver, Uri children, String selection,
                                            String[] selectionArgs, String base)
            throws IOException {
        try (Cursor cursor = resolver.query(children,
                new String[]{MediaStore.MediaColumns.DISPLAY_NAME}, selection, selectionArgs, null)) {
            if (cursor == null) {
                throw new IOException("Could not list recordings in the selected location");
            }
            while (cursor.moveToNext()) {
                String name = cursor.getString(0);
                if (name != null && (name.equalsIgnoreCase(base + ".mp4")
                        || name.equalsIgnoreCase(base + ".json")
                        || name.equalsIgnoreCase(base + ".gcsv"))) {
                    throw new IOException("Recording name already exists: " + base);
                }
            }
        }
    }

    MuxerSink openMuxer() throws IOException {
        ParcelFileDescriptor fd = resolver.openFileDescriptor(uri, "rw");
        if (fd == null) {
            throw new IOException("Could not open MP4 in the selected location");
        }
        try {
            return new MuxerSink(fd.getFileDescriptor());
        } finally {
            fd.close();
        }
    }

    /** Open a single-write fMP4 sink with an embedded Gyroflow metadata track. */
    StreamingMuxerSink openStreamingMuxer(byte[] csd, int width, int height)
            throws IOException {
        java.io.OutputStream stream = resolver.openOutputStream(uri, "rw");
        if (stream == null) {
            throw new IOException("Could not open fMP4 in the selected location");
        }
        StreamingGyroflowMuxer muxer =
                new StreamingGyroflowMuxer(stream, csd, width, height);
        // start() is deferred until addVideoTrack() supplies the real CSD, so
        // the hvcC in moov is valid.
        return new StreamingMuxerSink(muxer);
    }

    /** One continuous fragmented write to the final user-visible file. */
    RecordingMuxer openFragmentedMuxer(long frameDurUs) throws IOException {
        return openStreamingMux(false, frameDurUs);
    }

    /** One continuous non-fragmented write, no post-processing at stop. */
    RecordingMuxer openDirectMuxer(long frameDurUs) throws IOException {
        return openStreamingMux(true, frameDurUs);
    }

    private RecordingMuxer openStreamingMux(boolean direct, long frameDurUs) throws IOException {
        ParcelFileDescriptor pfd = resolver.openFileDescriptor(uri, "rw");
        if (pfd == null) {
            throw new IOException("Could not open the final MP4 fd");
        }
        // The native muxer takes ownership of the detached fd and closes it when
        // the trailer is written. Java must not close it here.
        int fd = pfd.detachFd();
        rawSink = new StreamingMuxSink(fd, direct, frameDurUs);
        return rawSink;
    }

    /** Path to the final MediaStore fd, for the RAW->MP4 converter. */
    String openRawOutputPath() throws IOException {
        rawPfd = resolver.openFileDescriptor(uri, "rw");
        if (rawPfd == null) {
            throw new IOException("Could not open the final MP4 fd");
        }
        return "/proc/self/fd/" + rawPfd.getFileDescriptor();
    }

    /** Truncated fd of the final file for RAW conversion. */
    int openRawFd() throws IOException {
        rawPfd = resolver.openFileDescriptor(uri, "rwt");
        if (rawPfd == null) {
            throw new IOException("Could not open the final MP4 fd");
        }
        // Native muxRawFd takes ownership of the detached fd.
        return rawPfd.detachFd();
    }

    void closeRawOutput() throws IOException {
        if (rawPfd != null) {
            rawPfd.close();
            rawPfd = null;
        }
    }

    synchronized void complete() throws IOException {
        if (completed) {
            return;
        }
        completed = true;
        if (uri == null) {
            return;
        }
        // The muxer wrote straight into this MediaStore fd. Only the pending
        // flag has to be cleared; there is no staging copy to publish.
        if (pendingMedia) {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.IS_PENDING, 0);
            if (resolver.update(uri, values, null, null) != 1) {
                throw new IOException("Could not publish the recording");
            }
        }
    }

    Uri getUri() {
        return uri;
    }

    String getFilename() {
        return filename;
    }

    void writeMetadata(String json, Uri sidecarTree) throws IOException {
        Uri targetTree = sidecarTree != null ? sidecarTree : tree;
        String name = filename.replaceFirst("(?i)\\.(mp4|mkv)$", "") + ".json";
        Uri metadataUri;
        if (targetTree != null) {
            Uri directory = DocumentsContract.buildDocumentUriUsingTree(targetTree,
                    DocumentsContract.getTreeDocumentId(targetTree));
            metadataUri = DocumentsContract.createDocument(resolver, directory,
                    "application/json", name);
        } else {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
            values.put(MediaStore.MediaColumns.MIME_TYPE, "application/json");
            values.put(MediaStore.MediaColumns.RELATIVE_PATH,
                    Environment.DIRECTORY_DOCUMENTS + "/XREAL/100XREAL");
            values.put(MediaStore.MediaColumns.IS_PENDING, 1);
            metadataUri = resolver.insert(MediaStore.Files.getContentUri("external"), values);
        }
        if (metadataUri == null) {
            throw new IOException("Could not create recording metadata");
        }
        try (OutputStream stream = resolver.openOutputStream(metadataUri, "w")) {
            if (stream == null) {
                throw new IOException("Could not open recording metadata");
            }
            stream.write(json.getBytes(StandardCharsets.UTF_8));
        }
        if (targetTree == null) {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.IS_PENDING, 0);
            if (resolver.update(metadataUri, values, null, null) != 1) {
                throw new IOException("Could not publish recording metadata");
            }
        }
    }

    void writeGyroCsv(String csv, Uri sidecarTree) throws IOException {
        Uri targetTree = sidecarTree != null ? sidecarTree : tree;
        String name = filename.replaceFirst("(?i)\\.(mp4|mkv)$", "") + ".gcsv";
        Uri gyroUri;
        if (targetTree != null) {
            Uri directory = DocumentsContract.buildDocumentUriUsingTree(targetTree,
                    DocumentsContract.getTreeDocumentId(targetTree));
            gyroUri = DocumentsContract.createDocument(resolver, directory,
                    "application/octet-stream", name);
        } else {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
            values.put(MediaStore.MediaColumns.MIME_TYPE, "application/octet-stream");
            // Same folder as the MP4 so Gyroflow's same-basename sidecar lookup
            // finds it. MediaStore.Files only allows Download/Documents here.
            values.put(MediaStore.MediaColumns.RELATIVE_PATH,
                    Environment.DIRECTORY_DOCUMENTS + "/XREAL/100XREAL");
            values.put(MediaStore.MediaColumns.IS_PENDING, 1);
            gyroUri = resolver.insert(MediaStore.Files.getContentUri("external"), values);
        }
        if (gyroUri == null) {
            throw new IOException("Could not create recording gyro CSV");
        }
        try (OutputStream stream = resolver.openOutputStream(gyroUri, "w")) {
            if (stream == null) {
                throw new IOException("Could not open recording gyro CSV");
            }
            stream.write(csv.getBytes(StandardCharsets.UTF_8));
        }
        if (targetTree == null) {
            ContentValues values = new ContentValues();
            values.put(MediaStore.MediaColumns.IS_PENDING, 0);
            if (resolver.update(gyroUri, values, null, null) != 1) {
                throw new IOException("Could not publish recording gyro CSV");
            }
        }
    }

    /** Kept as a no-op: gyrf samples are written into the same fd while recording. */
    boolean injectTelemetry(int width, int height, float fps, long durationUs,
                            int imuRateHz, String orientation,
                            List<GyroflowProto.ImuSample> samples, long firstImuTimeUs)
            throws Exception {
        return false;
    }
}