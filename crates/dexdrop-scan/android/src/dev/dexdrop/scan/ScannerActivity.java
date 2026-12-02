package dev.dexdrop.scan;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ImageFormat;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.util.Size;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.TextView;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;

/**
 * The live scanner (docs/SCANNING.md): the back camera full screen, upright,
 * a viewfinder square, a line of help and Cancel. It asks for the camera the
 * first time. Its frames' brightness (the Y plane, packed) goes to the
 * {@link Session}, where {@link ScanBridge#nextFrame} takes the newest;
 * the Rust side reads them and closes it ({@link ScanBridge#close}) once one
 * holds an invitation. Back, Cancel or leaving the app closes it too.
 *
 * <p>Declared by dexdrop-scan's Android library (scan.aar):
 * portrait, not exported.
 */
public final class ScannerActivity extends Activity {
    private static final String TAG = "DexDropScan";
    private static final int ASK = 1;
    /** Frames up to this size: QR modules stay a few pixels wide, decoding stays quick. */
    private static final int MAX_WIDTH = 1280;
    private static final int MAX_HEIGHT = 960;

    /** One scan: its states, its newest frame, whether it closed. */
    static final class Session {
        final BlockingQueue<String> states = new LinkedBlockingQueue<>();
        private byte[] frame;
        private boolean closed;
        volatile ScannerActivity activity;

        synchronized void offer(byte[] newest) {
            frame = newest;
            notifyAll();
        }

        synchronized void close() {
            closed = true;
            states.offer("cancelled");
            notifyAll();
        }

        synchronized boolean closed() {
            return closed;
        }

        /** The newest frame, waiting up to {@code millis}; empty once closed, {@code null} on time out. */
        synchronized byte[] next(long millis) {
            long until = System.currentTimeMillis() + millis;
            while (frame == null && !closed) {
                long left = until - System.currentTimeMillis();
                if (left <= 0) {
                    return null;
                }
                try {
                    wait(left);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return null;
                }
            }
            if (closed) {
                return new byte[0];
            }
            byte[] out = frame;
            frame = null;
            return out;
        }
    }

    private static volatile Session session;

    static Session begin() {
        Session old = session;
        if (old != null) {
            end();
        }
        Session fresh = new Session();
        session = fresh;
        return fresh;
    }

    static Session current() {
        return session;
    }

    /** Closes the scanner showing, if any. */
    static void end() {
        Session s = session;
        if (s == null) {
            return;
        }
        s.close();
        final ScannerActivity activity = s.activity;
        if (activity != null) {
            activity.runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    activity.finish();
                }
            });
        }
    }

    private Session mine;
    private TextureView preview;
    private HandlerThread thread;
    private Handler handler;
    private CameraDevice camera;
    private CameraCaptureSession capture;
    private ImageReader reader;
    private Size size;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        mine = session;
        if (mine == null || mine.closed()) {
            finish();
            return;
        }
        mine.activity = this;
        setContentView(layout());
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            startWhenShown();
        } else {
            requestPermissions(new String[] {Manifest.permission.CAMERA}, ASK);
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        if (code != ASK) {
            return;
        }
        if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) {
            startWhenShown();
        } else {
            mine.states.offer("error\ndenied");
            mine.close();
            finish();
        }
    }

    /** What the scanner shows: the camera, the viewfinder, help and Cancel. */
    private View layout() {
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        preview = new TextureView(this);
        root.addView(preview, new FrameLayout.LayoutParams(-1, -1));
        root.addView(new Finder(this), new FrameLayout.LayoutParams(-1, -1));

        TextView help = new TextView(this);
        help.setText("Point the camera at the QR code on the other device");
        help.setTextColor(Color.WHITE);
        help.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        help.setGravity(Gravity.CENTER);
        int pad = dp(24);
        help.setPadding(pad, dp(72), pad, pad);
        root.addView(help, new FrameLayout.LayoutParams(-1, -2, Gravity.TOP));

        Button cancel = new Button(this);
        cancel.setText("Cancel");
        cancel.setAllCaps(false);
        cancel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        cancel.setContentDescription("Cancel scanning");
        cancel.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                closeByUser();
            }
        });
        FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(-2, dp(48), Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        at.bottomMargin = dp(48);
        root.addView(cancel, at);
        return root;
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    @Override
    public void onBackPressed() {
        closeByUser();
    }

    private void closeByUser() {
        if (mine != null) {
            mine.close();
        }
        finish();
    }

    @Override
    protected void onStop() {
        super.onStop();
        // Leaving the app ends the scan: the camera is the user's again.
        if (mine != null && !isChangingConfigurations()) {
            mine.close();
            finish();
        }
        stopCamera();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        stopCamera();
        if (mine != null && mine.activity == this) {
            mine.activity = null;
        }
    }

    private void startWhenShown() {
        if (preview.isAvailable()) {
            startCamera();
            return;
        }
        preview.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture texture, int w, int h) {
                startCamera();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture texture, int w, int h) {
                fit();
            }

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture texture) {
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture texture) {}
        });
    }

    private void startCamera() {
        CameraManager manager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
        try {
            String id = backCamera(manager);
            if (id == null) {
                fail("error\nno-camera");
                return;
            }
            StreamConfigurationMap map = manager.getCameraCharacteristics(id)
                    .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            size = pick(map.getOutputSizes(ImageFormat.YUV_420_888));
            thread = new HandlerThread(TAG);
            thread.start();
            handler = new Handler(thread.getLooper());
            reader = ImageReader.newInstance(size.getWidth(), size.getHeight(), ImageFormat.YUV_420_888, 2);
            reader.setOnImageAvailableListener(new ImageReader.OnImageAvailableListener() {
                @Override
                public void onImageAvailable(ImageReader r) {
                    deliver(r);
                }
            }, handler);
            fit();
            manager.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice device) {
                    camera = device;
                    preview(device);
                }

                @Override
                public void onDisconnected(CameraDevice device) {
                    device.close();
                    camera = null;
                }

                @Override
                public void onError(CameraDevice device, int error) {
                    device.close();
                    camera = null;
                    fail("error\ncamera " + error);
                }
            }, handler);
        } catch (CameraAccessException | RuntimeException e) {
            Log.w(TAG, "camera", e);
            fail("error\n" + e);
        }
    }

    private static String backCamera(CameraManager manager) throws CameraAccessException {
        String any = null;
        for (String id : manager.getCameraIdList()) {
            Integer facing = manager.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING);
            if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                return id;
            }
            if (any == null) {
                any = id;
            }
        }
        return any;
    }

    /** The largest 4:3 or 16:9 size within the limits, else the smallest. */
    private static Size pick(Size[] sizes) {
        Size best = null;
        Size smallest = null;
        for (Size s : sizes) {
            if (smallest == null || s.getWidth() * s.getHeight() < smallest.getWidth() * smallest.getHeight()) {
                smallest = s;
            }
            if (s.getWidth() > MAX_WIDTH || s.getHeight() > MAX_HEIGHT) {
                continue;
            }
            if (best == null || s.getWidth() * s.getHeight() > best.getWidth() * best.getHeight()) {
                best = s;
            }
        }
        return best != null ? best : smallest;
    }

    private void preview(CameraDevice device) {
        try {
            SurfaceTexture texture = preview.getSurfaceTexture();
            texture.setDefaultBufferSize(size.getWidth(), size.getHeight());
            final Surface shown = new Surface(texture);
            final Surface frames = reader.getSurface();
            final CaptureRequest.Builder request = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            request.addTarget(shown);
            request.addTarget(frames);
            request.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
            device.createCaptureSession(Arrays.asList(shown, frames), new CameraCaptureSession.StateCallback() {
                @Override
                public void onConfigured(CameraCaptureSession s) {
                    capture = s;
                    try {
                        s.setRepeatingRequest(request.build(), null, handler);
                        mine.states.offer("ok");
                    } catch (CameraAccessException | RuntimeException e) {
                        fail("error\n" + e);
                    }
                }

                @Override
                public void onConfigureFailed(CameraCaptureSession s) {
                    fail("error\nThe camera could not start.");
                }
            }, handler);
        } catch (CameraAccessException | RuntimeException e) {
            fail("error\n" + e);
        }
    }

    /** The newest frame's Y plane, packed, with its size first. */
    private void deliver(ImageReader r) {
        Image image = r.acquireLatestImage();
        if (image == null) {
            return;
        }
        try {
            Image.Plane y = image.getPlanes()[0];
            int w = image.getWidth();
            int h = image.getHeight();
            ByteBuffer data = y.getBuffer();
            int row = y.getRowStride();
            int step = y.getPixelStride();
            byte[] out = new byte[8 + w * h];
            ByteBuffer.wrap(out).putInt(w).putInt(h);
            byte[] line = new byte[row];
            for (int j = 0; j < h; j++) {
                data.position(j * row);
                int take = Math.min(row, data.remaining());
                data.get(line, 0, take);
                for (int i = 0; i < w; i++) {
                    out[8 + j * w + i] = line[i * step];
                }
            }
            mine.offer(out);
        } catch (RuntimeException e) {
            Log.w(TAG, "frame", e);
        } finally {
            image.close();
        }
    }

    /** The preview fills the screen upright, cropped rather than stretched. */
    private void fit() {
        if (size == null || preview.getWidth() == 0) {
            return;
        }
        float w = preview.getWidth();
        float h = preview.getHeight();
        // Upright, the camera's landscape frame stands on its side.
        float fw = size.getHeight();
        float fh = size.getWidth();
        float scale = Math.max(w / fw, h / fh);
        Matrix m = new Matrix();
        m.setScale(scale * fw / w, scale * fh / h, w / 2, h / 2);
        preview.setTransform(m);
    }

    private void fail(String why) {
        if (mine != null) {
            mine.states.offer(why);
            mine.close();
        }
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                finish();
            }
        });
    }

    private void stopCamera() {
        if (capture != null) {
            capture.close();
            capture = null;
        }
        if (camera != null) {
            camera.close();
            camera = null;
        }
        if (reader != null) {
            reader.close();
            reader = null;
        }
        if (thread != null) {
            thread.quitSafely();
            thread = null;
        }
    }

    /** The scrim with a clear square in the middle, its corners marked. */
    private static final class Finder extends View {
        private final Paint scrim = new Paint();
        private final Paint corner = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path path = new Path();

        Finder(Context context) {
            super(context);
            scrim.setColor(0x99000000);
            corner.setColor(Color.WHITE);
            corner.setStyle(Paint.Style.STROKE);
            corner.setStrokeCap(Paint.Cap.ROUND);
            corner.setStrokeWidth(4 * context.getResources().getDisplayMetrics().density);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float w = getWidth();
            float h = getHeight();
            float side = Math.min(w, h) * 0.7f;
            float radius = side * 0.08f;
            RectF hole = new RectF((w - side) / 2, (h - side) / 2, (w + side) / 2, (h + side) / 2);
            path.reset();
            path.setFillType(Path.FillType.EVEN_ODD);
            path.addRect(0, 0, w, h, Path.Direction.CW);
            path.addRoundRect(hole, radius, radius, Path.Direction.CW);
            canvas.drawPath(path, scrim);
            float arm = side * 0.14f;
            float l = hole.left, t = hole.top, r = hole.right, b = hole.bottom;
            canvas.drawLine(l, t + arm, l, t + radius, corner);
            canvas.drawLine(l + radius, t, l + arm, t, corner);
            canvas.drawLine(r - arm, t, r - radius, t, corner);
            canvas.drawLine(r, t + radius, r, t + arm, corner);
            canvas.drawLine(l, b - arm, l, b - radius, corner);
            canvas.drawLine(l + radius, b, l + arm, b, corner);
            canvas.drawLine(r - arm, b, r - radius, b, corner);
            canvas.drawLine(r, b - radius, r, b - arm, corner);
        }
    }
}
