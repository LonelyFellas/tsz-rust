package com.tsz.handwriting;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.SystemClock;
import android.util.Log;

import com.google.android.gms.tasks.Tasks;
import com.google.mlkit.common.model.DownloadConditions;
import com.google.mlkit.common.model.RemoteModelManager;
import com.google.mlkit.vision.digitalink.recognition.DigitalInkRecognition;
import com.google.mlkit.vision.digitalink.recognition.DigitalInkRecognitionModel;
import com.google.mlkit.vision.digitalink.recognition.DigitalInkRecognitionModelIdentifier;
import com.google.mlkit.vision.digitalink.recognition.DigitalInkRecognizer;
import com.google.mlkit.vision.digitalink.recognition.DigitalInkRecognizerOptions;
import com.google.mlkit.vision.digitalink.recognition.Ink;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.net.BindException;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.Objects;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

public final class InkService extends Service {
    private static final String TAG = "TszHandwriting";
    private static final String MODEL_LANGUAGE = "en-US";
    private static final int PORT = 8765;
    // The SDK may initialize its model metadata before reporting the cached model state.
    private static final int MODEL_CHECK_TIMEOUT_SECONDS = 240;
    private static final int MAX_REQUEST_BYTES = 384 * 1024;
    private static final int MAX_STROKES = 128;
    private static final int MAX_POINTS = 4096;
    private static final int READ_TIMEOUT_MS = 750;
    private static final int REQUEST_WINDOW_MS = 2750;
    private static final int INFERENCE_TIMEOUT_MS = 2000;

    private final ServerSocket listener = openListener();
    private final ThreadPoolExecutor requests = new ThreadPoolExecutor(
            1, 1, 0, TimeUnit.SECONDS, new ArrayBlockingQueue<>(8));
    private Thread serverThread;

    @Override
    public void onCreate() {
        super.onCreate();
        var channel = new NotificationChannel(TAG, "Handwriting", NotificationManager.IMPORTANCE_LOW);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        startForeground(1, new Notification.Builder(this, TAG)
                .setSmallIcon(android.R.drawable.ic_menu_edit)
                .setContentTitle("Handwriting")
                .build());
        serverThread = new Thread(this::serve, "handwriting-listener");
        serverThread.start();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void serve() {
        try {
            var modelId = Objects.requireNonNull(
                    DigitalInkRecognitionModelIdentifier.fromLanguageTag(MODEL_LANGUAGE));
            var model = DigitalInkRecognitionModel.builder(modelId).build();
            awaitStartup(model);
            try (var recognizer = DigitalInkRecognition.getClient(
                    DigitalInkRecognizerOptions.builder(model).build())) {
                Log.i(TAG, "Ready");
                try {
                    while (!listener.isClosed()) {
                        var request = new Request(listener.accept(), recognizer);
                        try {
                            requests.execute(request);
                        } catch (RejectedExecutionException busy) {
                            request.close();
                        }
                    }
                } finally {
                    stopRequests();
                    // Allow the active request to leave the recognizer before we close it.
                    requests.awaitTermination(3, TimeUnit.SECONDS);
                }
            }
        } catch (Exception error) {
            if (!listener.isClosed()) {
                Log.e(TAG, "Worker stopped", error);
            }
        } finally {
            closeListener();
            stopSelf();
        }
    }

    private void awaitStartup(DigitalInkRecognitionModel model)
            throws IOException, InterruptedException {
        var models = RemoteModelManager.getInstance();
        listener.setReuseAddress(true);
        int retryDelaySeconds = 2;
        while (!listener.isClosed()) {
            try {
                Log.i(TAG, "Checking handwriting model");
                if (!Tasks.await(models.isModelDownloaded(model), MODEL_CHECK_TIMEOUT_SECONDS,
                        TimeUnit.SECONDS)) {
                    Log.i(TAG, "Downloading handwriting model");
                    Tasks.await(models.download(model, new DownloadConditions.Builder().build()),
                            150, TimeUnit.SECONDS);
                }
                listener.bind(new InetSocketAddress(PORT), 16);
                return;
            } catch (ExecutionException | TimeoutException | BindException error) {
                Log.w(TAG, "Handwriting startup failed, retrying in " + retryDelaySeconds + "s", error);
                TimeUnit.SECONDS.sleep(retryDelaySeconds);
                retryDelaySeconds = Math.min(retryDelaySeconds * 2, 30);
            }
        }
        throw new InterruptedException("Handwriting worker stopped");
    }

    private static JSONObject recognize(JSONObject request, DigitalInkRecognizer recognizer,
                                        long deadline) throws Exception {
        if (request.length() != 1) {
            throw new JSONException("Unexpected request field");
        }
        if (Boolean.TRUE.equals(request.opt("ping"))) {
            return new JSONObject().put("ok", true);
        }
        Ink ink = readInk(request.getJSONArray("strokes"));
        checkRequestDeadline(deadline);
        try {
            // Finish waiting for the active SDK task before moving to the next request.
            var result = Tasks.await(recognizer.recognize(ink), INFERENCE_TIMEOUT_MS,
                    TimeUnit.MILLISECONDS);
            checkRequestDeadline(deadline);
            var candidates = result.getCandidates();
            String text = candidates.isEmpty() ? "" : candidates.get(0).getText();
            return new JSONObject().put("ok", true).put("text", text);
        } catch (TimeoutException error) {
            // No more work may enter an SDK call that did not complete.
            Log.e(TAG, "Recognition timed out");
            android.os.Process.killProcess(android.os.Process.myPid());
            throw error;
        }
    }

    private static void checkRequestDeadline(long deadline) throws IOException {
        if (SystemClock.elapsedRealtime() >= deadline) {
            throw new IOException("Request deadline elapsed");
        }
    }

    private static JSONObject readRequest(Socket socket, long deadline) throws IOException, JSONException {
        var input = socket.getInputStream();
        var message = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        while (message.size() < MAX_REQUEST_BYTES) {
            long remaining = deadline - SystemClock.elapsedRealtime();
            if (remaining <= 0) {
                throw new IOException("Read deadline elapsed");
            }
            socket.setSoTimeout((int) remaining);
            int length = input.read(buffer);
            if (length == -1) {
                break;
            }
            int end = 0;
            while (end < length && buffer[end] != '\n') {
                end++;
            }
            if (message.size() + end >= MAX_REQUEST_BYTES) {
                break;
            }
            message.write(buffer, 0, end);
            if (end < length) {
                return new JSONObject(message.toString(StandardCharsets.UTF_8));
            }
        }
        throw new IOException("Invalid request size or framing");
    }

    private static Ink readInk(JSONArray strokes) throws JSONException {
        if (strokes.length() == 0 || strokes.length() > MAX_STROKES) {
            throw new JSONException("Invalid stroke count");
        }
        var ink = Ink.builder();
        int total = 0;
        long last = -1;
        boolean hasLine = false;
        for (int i = 0; i < strokes.length(); i++) {
            var points = strokes.getJSONArray(i);
            total += points.length();
            if (points.length() == 0 || total > MAX_POINTS) {
                throw new JSONException("Invalid point count");
            }
            hasLine |= points.length() > 1;
            var stroke = Ink.Stroke.builder();
            for (int j = 0; j < points.length(); j++) {
                var point = points.getJSONObject(j);
                double x = point.getDouble("x");
                double y = point.getDouble("y");
                long time = point.getLong("t");
                if (point.length() != 3 || !(x >= 0 && x <= 8192 && y >= 0 && y <= 8192)
                        || time < 0 || time < last || time > Integer.MAX_VALUE) {
                    throw new JSONException("Invalid ink point");
                }
                stroke.addPoint(Ink.Point.create((float) x, (float) y, time));
                last = time;
            }
            ink.addStroke(stroke.build());
        }
        if (!hasLine) {
            throw new JSONException("No multi-point stroke");
        }
        return ink.build();
    }

    private record Request(Socket socket, DigitalInkRecognizer recognizer, long deadline)
            implements Runnable {
        Request(Socket socket, DigitalInkRecognizer recognizer) {
            this(socket, recognizer, SystemClock.elapsedRealtime() + REQUEST_WINDOW_MS);
        }

        @Override
        public void run() {
            try (socket) {
                String result;
                try {
                    long readDeadline = Math.min(deadline, SystemClock.elapsedRealtime() + READ_TIMEOUT_MS);
                    result = recognize(readRequest(socket, readDeadline), recognizer, deadline).toString();
                } catch (Exception badRequest) {
                    result = "{\"ok\":false}";
                }
                socket.getOutputStream().write((result + "\n").getBytes(StandardCharsets.UTF_8));
            } catch (IOException disconnected) {
                // The Rust caller may have cancelled or timed out.
            }
        }

        void close() {
            try {
                socket.close();
            } catch (IOException ignored) {
                // The peer already closed.
            }
        }
    }

    @Override
    public void onDestroy() {
        closeListener();
        serverThread.interrupt();
        super.onDestroy();
    }

    private void stopRequests() {
        for (Runnable queued : requests.shutdownNow()) {
            ((Request) queued).close();
        }
    }

    private static ServerSocket openListener() {
        try {
            return new ServerSocket();
        } catch (IOException error) {
            throw new IllegalStateException("Cannot create listener", error);
        }
    }

    private void closeListener() {
        try {
            listener.close();
        } catch (IOException ignored) {
            // The listener already closed.
        }
    }
}
