package dev.videors.app;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.app.PendingIntent;
import android.app.PictureInPictureParams;
import android.app.RemoteAction;
import android.content.BroadcastReceiver;
import android.content.ClipboardManager;
import android.content.ContentUris;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.SurfaceTexture;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.media.MediaCodec;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadataRetriever;
import android.media.MediaPlayer;
import android.media.PlaybackParams;
import android.media.ThumbnailUtils;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.InputType;
import android.util.Log;
import android.util.Rational;
import android.util.Size;
import android.view.Display;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Thin Android host for Holo Video (Rust + OpenGL ES 3.0 zero-copy SurfaceTexture + PiP). */
public class MainActivity extends Activity {
    static { System.loadLibrary("video"); }

    private static final int REQ_PERM = 101;
    private static final int REQ_SUB = 102;
    private static final String ACTION_PIP_CTRL = "dev.videors.app.PIP_CTRL";
    private static final String EXTRA_PIP_CODE = "code";

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService bg = Executors.newFixedThreadPool(3);
    private final Object texLock = new Object();
    private HandlerThread frameThread;
    private Handler frameHandler;

    private SurfaceView surfaceView;
    private SurfaceTexture videoSurfaceTex;
    private Surface videoSurface;
    private MediaPlayer player;
    private Av1FallbackPlayer av1Player;
    private AudioManager audioManager;

    private String pendingPlayTarget = null;
    private long pendingResumeMs = 0;
    private String currentTarget = null;
    private long currentResumeMs = 0;
    private boolean av1FallbackAttempted = false;
    private boolean mediaActive = false;
    private boolean mediaPrepared = false;
    private int videoW = 16;
    private int videoH = 9;
    private volatile boolean highRefreshRate = true;
    private volatile boolean autoPipEnabled = true;
    private float targetDisplayHz = 0f;

    private final BroadcastReceiver pipReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            int code = intent.getIntExtra(EXTRA_PIP_CODE, 0);
            nativePipAction(code);
        }
    };

    private final Runnable progressTicker = new Runnable() {
        @Override
        public void run() {
            MediaPlayer mp = player;
            if (mp != null && mediaPrepared) {
                try {
                    boolean playing = mp.isPlaying();
                    if (playing) {
                        int pos = mp.getCurrentPosition();
                        int dur = mp.getDuration();
                        nativePlaybackState(true, false, pos, dur, videoW, videoH);
                        main.postDelayed(this, 1000);
                    }
                } catch (IllegalStateException ignored) {}
            }
        }
    };

    private void scheduleProgressTick() {
        main.removeCallbacks(progressTicker);
        main.postDelayed(progressTicker, 1000);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        audioManager = (AudioManager) getSystemService(AUDIO_SERVICE);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

        float density = getResources().getDisplayMetrics().density;
        nativeInit(this, getFilesDir().getAbsolutePath(), density);

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets i = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                nativeInsets(i.top, i.bottom);
            } else {
                nativeInsets(insets.getStableInsetTop(), insets.getStableInsetBottom());
            }
            return v.onApplyWindowInsets(insets);
        });

        surfaceView = new SurfaceView(this) {
            private boolean pinching = false;
            private boolean suppressSingleUntilDown = false;
            private float pinchStartSpan = 1f;
            private float lastPinchScale = 1f;

            @Override
            public boolean onTouchEvent(MotionEvent ev) {
                int act = ev.getActionMasked();
                int count = ev.getPointerCount();

                if (act == MotionEvent.ACTION_DOWN) {
                    pinching = false;
                    suppressSingleUntilDown = false;
                }

                if (act == MotionEvent.ACTION_POINTER_DOWN && count >= 2) {
                    float dx = ev.getX(1) - ev.getX(0);
                    float dy = ev.getY(1) - ev.getY(0);
                    pinchStartSpan = Math.max(16f, (float) Math.hypot(dx, dy));
                    lastPinchScale = 1f;
                    pinching = true;
                    suppressSingleUntilDown = true;
                    float mx = (ev.getX(0) + ev.getX(1)) * 0.5f;
                    float my = (ev.getY(0) + ev.getY(1)) * 0.5f;
                    nativePinch(0, 1f, mx, my);
                    return true;
                }

                if (pinching) {
                    if (act == MotionEvent.ACTION_MOVE && count >= 2) {
                        float dx = ev.getX(1) - ev.getX(0);
                        float dy = ev.getY(1) - ev.getY(0);
                        float span = Math.max(8f, (float) Math.hypot(dx, dy));
                        lastPinchScale = span / pinchStartSpan;
                        float mx = (ev.getX(0) + ev.getX(1)) * 0.5f;
                        float my = (ev.getY(0) + ev.getY(1)) * 0.5f;
                        nativePinch(1, lastPinchScale, mx, my);
                        return true;
                    }
                    if (act == MotionEvent.ACTION_POINTER_UP && count <= 2
                            || act == MotionEvent.ACTION_UP
                            || act == MotionEvent.ACTION_CANCEL) {
                        pinching = false;
                        nativePinch(2, lastPinchScale, ev.getX(), ev.getY());
                        if (act == MotionEvent.ACTION_UP || act == MotionEvent.ACTION_CANCEL) {
                            suppressSingleUntilDown = false;
                        }
                        return true;
                    }
                    return true;
                }

                if (suppressSingleUntilDown) {
                    if (act == MotionEvent.ACTION_UP || act == MotionEvent.ACTION_CANCEL) {
                        suppressSingleUntilDown = false;
                    }
                    return true;
                }

                int kind = -1;
                if (act == MotionEvent.ACTION_DOWN) kind = 0;
                else if (act == MotionEvent.ACTION_MOVE) kind = 1;
                else if (act == MotionEvent.ACTION_UP) kind = 2;
                else if (act == MotionEvent.ACTION_CANCEL) kind = 3;
                if (kind >= 0) {
                    nativeTouch(kind, ev.getX(), ev.getY());
                    return true;
                }
                return super.onTouchEvent(ev);
            }
        };
        surfaceView.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        surfaceView.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override public void surfaceCreated(SurfaceHolder holder) {
                nativeSurfaceReady(holder.getSurface());
                applyRefreshRate();
            }
            @Override public void surfaceChanged(SurfaceHolder holder, int f, int w, int h) {
                nativeSurfaceReady(holder.getSurface());
                applyRefreshRate();
            }
            @Override public void surfaceDestroyed(SurfaceHolder holder) { nativeSurfaceDestroyed(); }
        });
        root.addView(surfaceView);
        setContentView(root);
        applyRefreshRate();

        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    MainActivity::nativeBack
            );
            registerReceiver(pipReceiver, new IntentFilter(ACTION_PIP_CTRL), Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(pipReceiver, new IntentFilter(ACTION_PIP_CTRL));
        }

        frameThread = new HandlerThread("video-frame");
        frameThread.start();
        frameHandler = new Handler(frameThread.getLooper());
        handleExternalIntent(getIntent());
    }

    @Override
    protected void onResume() {
        super.onResume();
        applyRefreshRate();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handleExternalIntent(intent);
    }

    private void handleExternalIntent(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) return;
        Uri u = intent.getData();
        if (u == null) return;
        String uriStr = u.toString();
        String path = "";
        String title = u.getLastPathSegment() != null ? u.getLastPathSegment() : "Video";
        if ("file".equals(u.getScheme()) && u.getPath() != null) {
            path = u.getPath();
            title = new File(path).getName();
        } else if ("content".equals(u.getScheme())) {
            try (Cursor c = getContentResolver().query(u,
                    new String[] { OpenableColumns.DISPLAY_NAME, MediaStore.MediaColumns.DATA }, null, null, null)) {
                if (c != null && c.moveToFirst()) {
                    String n = c.getString(0);
                    if (n != null && !n.isEmpty()) title = n;
                    if (c.getColumnCount() > 1) {
                        String p = c.getString(1);
                        if (p != null) path = p;
                    }
                }
            } catch (RuntimeException ignored) {}
        }
        nativeOpenIntent(uriStr, path, title);
    }

    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        // Auto-enter Picture-in-Picture when pressing Home while video is playing!
        if (autoPipEnabled && mediaActive && mediaPrepared) {
            if (av1Player != null && av1Player.isPlaying()) {
                onEnterPip();
            } else if (player != null) {
                try {
                    if (player.isPlaying()) {
                        onEnterPip();
                    }
                } catch (IllegalStateException ignored) {}
            }
        }
    }

    @Override
    public void onPictureInPictureModeChanged(boolean isInPictureInPictureMode, Configuration newConfig) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig);
        nativePipChanged(isInPictureInPictureMode);
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (!isInPictureInPictureMode()) {
            if (av1Player != null && av1Player.isPlaying()) {
                av1Player.setPaused(true);
            } else if (player != null && mediaPrepared) {
                try {
                    if (player.isPlaying()) player.pause();
                } catch (IllegalStateException ignored) {}
            }
        }
    }

    @Override
    protected void onDestroy() {
        main.removeCallbacks(progressTicker);
        try { unregisterReceiver(pipReceiver); } catch (RuntimeException ignored) {}
        releasePlayer();
        synchronized (texLock) {
            if (videoSurface != null) { videoSurface.release(); videoSurface = null; }
            if (videoSurfaceTex != null) { videoSurfaceTex.release(); videoSurfaceTex = null; }
        }
        nativeSurfaceDestroyed();
        if (frameThread != null) {
            frameThread.quitSafely();
            frameThread = null;
            frameHandler = null;
        }
        bg.shutdownNow();
        super.onDestroy();
    }

    // --- Called from Rust's GL thread ---

    public void onVideoTextureReady(int oesTexId) {
        synchronized (texLock) {
            if (videoSurface != null) videoSurface.release();
            if (videoSurfaceTex != null) videoSurfaceTex.release();
            videoSurfaceTex = new SurfaceTexture(oesTexId);
            videoSurfaceTex.setOnFrameAvailableListener(st -> nativeVideoFrame(), frameHandler);
            videoSurface = new Surface(videoSurfaceTex);
        }
        main.post(() -> {
            if (pendingPlayTarget != null) {
                String t = pendingPlayTarget;
                long r = pendingResumeMs;
                pendingPlayTarget = null;
                startPlaybackOnMain(t, r);
            } else if (player != null) {
                synchronized (texLock) {
                    if (videoSurface != null) {
                        try { player.setSurface(videoSurface); } catch (RuntimeException ignored) {}
                    }
                }
            }
        });
    }

    /** Called strictly on Rust's GL thread (inside the active EGL context). */
    public boolean updateVideoTexture(float[] outMatrix16) {
        synchronized (texLock) {
            if (videoSurfaceTex == null) return false;
            try {
                videoSurfaceTex.updateTexImage();
                videoSurfaceTex.getTransformMatrix(outMatrix16);
                return true;
            } catch (RuntimeException e) {
                return false;
            }
        }
    }

    public void onPlayMedia(String target, long resumeMs) {
        main.post(() -> startPlaybackOnMain(target, resumeMs));
    }

    private void startPlaybackOnMain(String target, long resumeMs) {
        synchronized (texLock) {
            if (videoSurface == null) {
                pendingPlayTarget = target;
                pendingResumeMs = resumeMs;
                return;
            }
        }
        releasePlayer();
        currentTarget = target;
        currentResumeMs = resumeMs;
        av1FallbackAttempted = false;
        mediaActive = true;
        mediaPrepared = false;
        nativePlaybackState(false, true, resumeMs, 0, videoW, videoH);

        try {
            MediaPlayer mp = new MediaPlayer();
            player = mp;
            mp.setAudioAttributes(new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build());
            synchronized (texLock) {
                mp.setSurface(videoSurface);
            }
            if (target.startsWith("content://") || target.startsWith("file://")) {
                mp.setDataSource(this, Uri.parse(target));
            } else {
                mp.setDataSource(target);
            }
            mp.setOnVideoSizeChangedListener((p, w, h) -> {
                if (w > 0 && h > 0) {
                    videoW = w;
                    videoH = h;
                    if (mediaPrepared) {
                        updatePipParams(p.isPlaying());
                        nativePlaybackState(p.isPlaying(), false, safePos(p), safeDur(p), w, h);
                    } else {
                        nativePlaybackState(false, true, 0, 0, w, h);
                    }
                }
            });
            mp.setOnInfoListener((p, what, extra) -> {
                if (what == MediaPlayer.MEDIA_INFO_BUFFERING_START) {
                    nativePlaybackState(p.isPlaying(), true, safePos(p), safeDur(p), videoW, videoH);
                } else if (what == MediaPlayer.MEDIA_INFO_BUFFERING_END) {
                    nativePlaybackState(p.isPlaying(), false, safePos(p), safeDur(p), videoW, videoH);
                }
                return false;
            });
            mp.setOnPreparedListener(p -> {
                mediaPrepared = true;
                videoW = Math.max(16, p.getVideoWidth());
                videoH = Math.max(9, p.getVideoHeight());
                if (resumeMs > 1000 && p.getDuration() > 0 && resumeMs < p.getDuration() - 3000) {
                    seekCompat(p, resumeMs);
                }
                p.start();
                emitAudioTracks(p);
                updatePipParams(true);
                nativePlaybackState(true, false, safePos(p), safeDur(p), videoW, videoH);
                scheduleProgressTick();
            });
            mp.setOnCompletionListener(p -> {
                updatePipParams(false);
                nativePlaybackState(false, false, safeDur(p), safeDur(p), videoW, videoH);
            });
            mp.setOnErrorListener((p, what, extra) -> {
                mediaPrepared = false;
                if (av1FallbackAttempted || av1Player != null) {
                    return true;
                }
                av1FallbackAttempted = true;
                final String errTarget = currentTarget;
                final long errResume = currentResumeMs;
                if (errTarget != null) {
                    bg.execute(() -> tryAv1FallbackOrError(errTarget, errResume, what, extra));
                } else {
                    nativePlaybackState(false, false, 0, 0, videoW, videoH);
                    nativeToast("Playback error (" + what + "/" + extra + ")");
                }
                return true;
            });
            mp.prepareAsync();
        } catch (Exception e) {
            nativePlaybackState(false, false, 0, 0, videoW, videoH);
            nativeToast("Cannot open: " + e.getMessage());
        }
    }

    private void emitAudioTracks(MediaPlayer p) {
        try {
            MediaPlayer.TrackInfo[] info = p.getTrackInfo();
            int sel = -1;
            try { sel = p.getSelectedTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO); } catch (RuntimeException ignored) {}
            StringBuilder sb = new StringBuilder();
            int n = 1;
            for (int i = 0; i < info.length; i++) {
                if (info[i].getTrackType() == MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO) {
                    String lang = info[i].getLanguage();
                    String lbl = (lang != null && !lang.isEmpty() && !"und".equals(lang))
                            ? ("Audio #" + n + " (" + lang.toUpperCase() + ")")
                            : ("Audio Track #" + n);
                    sb.append(i).append('\t').append(lbl).append('\n');
                    n++;
                }
            }
            nativeSetAudioTracks(sb.toString(), sel);
        } catch (RuntimeException ignored) {}
    }

    private void releasePlayer() {
        main.removeCallbacks(progressTicker);
        mediaActive = false;
        mediaPrepared = false;
        Av1FallbackPlayer av1 = av1Player;
        av1Player = null;
        if (av1 != null) {
            av1.stop();
        }
        MediaPlayer mp = player;
        player = null;
        if (mp != null) {
            try { mp.stop(); } catch (RuntimeException ignored) {}
            try { mp.reset(); } catch (RuntimeException ignored) {}
            try { mp.release(); } catch (RuntimeException ignored) {}
        }
        updatePipParams(false);
    }

    private static int safePos(MediaPlayer p) {
        try { return p.getCurrentPosition(); } catch (RuntimeException e) { return 0; }
    }

    private static int safeDur(MediaPlayer p) {
        try { return Math.max(0, p.getDuration()); } catch (RuntimeException e) { return 0; }
    }

    private static void seekCompat(MediaPlayer p, long ms) {
        try {
            if (Build.VERSION.SDK_INT >= 26) {
                p.seekTo(ms, MediaPlayer.SEEK_CLOSEST);
            } else {
                p.seekTo((int) ms);
            }
        } catch (RuntimeException ignored) {}
    }

    public void onPausePlayer() {
        main.post(() -> {
            main.removeCallbacks(progressTicker);
            if (av1Player != null) {
                av1Player.setPaused(true);
                updatePipParams(false);
            } else if (player != null && mediaPrepared) {
                try { player.pause(); } catch (RuntimeException ignored) {}
                updatePipParams(false);
                nativePlaybackState(false, false, safePos(player), safeDur(player), videoW, videoH);
            }
        });
    }

    public void onResumePlayer() {
        main.post(() -> {
            if (av1Player != null) {
                av1Player.setPaused(false);
                updatePipParams(true);
            } else if (player != null && mediaPrepared) {
                try { player.start(); } catch (RuntimeException ignored) {}
                updatePipParams(true);
                nativePlaybackState(true, false, safePos(player), safeDur(player), videoW, videoH);
                scheduleProgressTick();
            }
        });
    }

    public void onStopPlayer() {
        main.post(this::releasePlayer);
    }

    public void onSeekTo(long ms) {
        main.post(() -> {
            if (av1Player != null) {
                av1Player.seekTo(Math.max(0, ms));
            } else if (player != null && mediaPrepared) {
                seekCompat(player, Math.max(0, ms));
            }
        });
    }

    public void onSetSpeed(float speed) {
        main.post(() -> {
            if (av1Player != null) {
                av1Player.setSpeed(speed);
            } else if (player != null && mediaPrepared) {
                try {
                    PlaybackParams pp = player.getPlaybackParams();
                    pp.setSpeed(speed);
                    player.setPlaybackParams(pp);
                } catch (RuntimeException ignored) {}
            }
        });
    }

    public void onSelectAudioTrack(int trackIndex) {
        main.post(() -> {
            if (player != null && mediaPrepared && trackIndex >= 0) {
                try { player.selectTrack(trackIndex); } catch (RuntimeException ignored) {}
            }
        });
    }

    public void onSetBrightness(float frac) {
        main.post(() -> {
            WindowManager.LayoutParams lp = getWindow().getAttributes();
            lp.screenBrightness = Math.max(0.03f, Math.min(1.0f, frac));
            getWindow().setAttributes(lp);
        });
    }

    public void onSetVolume(float frac) {
        main.post(() -> {
            if (audioManager != null) {
                int max = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
                int target = Math.round(Math.max(0f, Math.min(1f, frac)) * max);
                audioManager.setStreamVolume(AudioManager.STREAM_MUSIC, target, 0);
            }
        });
    }

    public void onToggleRotate() {
        main.post(() -> {
            int cur = getResources().getConfiguration().orientation;
            setRequestedOrientation(cur == Configuration.ORIENTATION_LANDSCAPE
                    ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                    : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
        });
    }

    public void onEnterPip() {
        main.post(() -> {
            if (Build.VERSION.SDK_INT >= 26) {
                try {
                    boolean playing = player != null && mediaPrepared && player.isPlaying();
                    enterPictureInPictureMode(buildPipParams(playing));
                } catch (RuntimeException e) {
                    nativeToast("PiP unavailable: " + e.getMessage());
                }
            }
        });
    }

    private void updatePipParams(boolean playing) {
        if (Build.VERSION.SDK_INT >= 26) {
            try {
                setPictureInPictureParams(buildPipParams(playing));
            } catch (RuntimeException ignored) {}
        }
    }

    private PictureInPictureParams buildPipParams(boolean playing) {
        int rw = Math.max(1, videoW);
        int rh = Math.max(1, videoH);
        // Android requires PiP aspect ratio within [0.418, 2.39]
        float ratio = (float) rw / (float) rh;
        if (ratio < 0.45f) { rw = 45; rh = 100; }
        else if (ratio > 2.35f) { rw = 235; rh = 100; }

        List<RemoteAction> actions = new ArrayList<>();
        actions.add(makePipAction(-1, "Rewind 10s", android.R.drawable.ic_media_rew, 201));
        actions.add(makePipAction(0, playing ? "Pause" : "Play",
                playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play, 202));
        actions.add(makePipAction(1, "Forward 10s", android.R.drawable.ic_media_ff, 203));

        PictureInPictureParams.Builder b = new PictureInPictureParams.Builder()
                .setAspectRatio(new Rational(rw, rh))
                .setActions(actions);
        if (Build.VERSION.SDK_INT >= 31) {
            b.setAutoEnterEnabled(autoPipEnabled && mediaActive && playing);
        }
        return b.build();
    }

    public void onApplySettings(boolean highHz, boolean autoPip) {
        highRefreshRate = highHz;
        autoPipEnabled = autoPip;
        main.post(() -> {
            applyRefreshRate();
            if (mediaActive && mediaPrepared) {
                boolean playing = (av1Player != null && av1Player.isPlaying())
                        || (player != null && safeIsPlaying(player));
                updatePipParams(playing);
            }
        });
    }

    private static boolean safeIsPlaying(MediaPlayer mp) {
        try { return mp.isPlaying(); } catch (RuntimeException e) { return false; }
    }

    @SuppressWarnings("deprecation")
    private void applyRefreshRate() {
        try {
            Display display = Build.VERSION.SDK_INT >= 30
                    ? getDisplay()
                    : getWindowManager().getDefaultDisplay();
            if (display == null) return;
            Display.Mode cur = display.getMode();
            Display.Mode[] modes = display.getSupportedModes();
            if (modes == null || modes.length == 0) return;

            Display.Mode best = cur;
            int cw = cur != null ? cur.getPhysicalWidth() : 0;
            int ch = cur != null ? cur.getPhysicalHeight() : 0;
            if (highRefreshRate) {
                float maxHz = -1f;
                for (Display.Mode m : modes) {
                    if (cw > 0 && (m.getPhysicalWidth() != cw || m.getPhysicalHeight() != ch)) {
                        continue;
                    }
                    if (m.getRefreshRate() > maxHz) {
                        maxHz = m.getRefreshRate();
                        best = m;
                    }
                }
                if (maxHz < 0f) {
                    for (Display.Mode m : modes) {
                        if (m.getRefreshRate() > maxHz) {
                            maxHz = m.getRefreshRate();
                            best = m;
                        }
                    }
                }
            } else {
                float bestDiff = Float.MAX_VALUE;
                for (Display.Mode m : modes) {
                    if (cw > 0 && (m.getPhysicalWidth() != cw || m.getPhysicalHeight() != ch)) {
                        continue;
                    }
                    float diff = Math.abs(m.getRefreshRate() - 60f);
                    if (diff < bestDiff) {
                        bestDiff = diff;
                        best = m;
                    }
                }
            }

            if (best != null) {
                float hz = best.getRefreshRate();
                WindowManager.LayoutParams lp = getWindow().getAttributes();
                if (lp.preferredDisplayModeId != best.getModeId()
                        || Math.abs(lp.preferredRefreshRate - hz) > 0.1f) {
                    lp.preferredDisplayModeId = best.getModeId();
                    lp.preferredRefreshRate = hz;
                    getWindow().setAttributes(lp);
                }
                if (Build.VERSION.SDK_INT >= 30 && surfaceView != null) {
                    Surface s = surfaceView.getHolder().getSurface();
                    if (s != null && s.isValid()) {
                        if (Build.VERSION.SDK_INT >= 31) {
                            s.setFrameRate(hz, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                                    Surface.CHANGE_FRAME_RATE_ALWAYS);
                        } else {
                            s.setFrameRate(hz, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
                        }
                    }
                }
                if (Math.abs(targetDisplayHz - hz) > 0.1f) {
                    targetDisplayHz = hz;
                    Log.i("VideoRs", String.format(
                            "Display refresh rate -> %.1f Hz (modeId=%d, highHz=%b, modes=%d)",
                            hz, best.getModeId(), highRefreshRate, modes.length));
                }
            }
        } catch (RuntimeException ignored) {}
    }

    private RemoteAction makePipAction(int code, String title, int iconRes, int reqCode) {
        Intent i = new Intent(ACTION_PIP_CTRL).setPackage(getPackageName()).putExtra(EXTRA_PIP_CODE, code);
        PendingIntent pi = PendingIntent.getBroadcast(this, reqCode, i,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return new RemoteAction(Icon.createWithResource(this, iconRes), title, title, pi);
    }

    public void finishActivity() {
        main.post(this::finish);
    }

    // --- Local Video Scanner & Thumbnails ---

    private boolean hasVideoPerm() {
        if (Build.VERSION.SDK_INT >= 33) {
            return checkSelfPermission(Manifest.permission.READ_MEDIA_VIDEO) == PackageManager.PERMISSION_GRANTED
                    || Environment.isExternalStorageManager();
        }
        if (Build.VERSION.SDK_INT >= 30) {
            return Environment.isExternalStorageManager()
                    || checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
        }
        return checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
    }

    public void onRequestStoragePermission() {
        main.post(() -> {
            if (Build.VERSION.SDK_INT >= 33) {
                requestPermissions(new String[] { Manifest.permission.READ_MEDIA_VIDEO }, REQ_PERM);
            } else if (Build.VERSION.SDK_INT >= 30) {
                try {
                    startActivity(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                            Uri.parse("package:" + getPackageName())));
                } catch (RuntimeException e) {
                    requestPermissions(new String[] { Manifest.permission.READ_EXTERNAL_STORAGE }, REQ_PERM);
                }
            } else {
                requestPermissions(new String[] { Manifest.permission.READ_EXTERNAL_STORAGE }, REQ_PERM);
            }
        });
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_PERM) {
            onRefreshLocal();
        }
    }

    public void onRefreshLocal() {
        bg.execute(() -> {
            boolean ok = hasVideoPerm();
            if (!ok) {
                nativeSetLocalVideos(false, "");
                return;
            }
            StringBuilder sb = new StringBuilder();
            String[] cols = {
                    MediaStore.Video.Media._ID,
                    MediaStore.Video.Media.DISPLAY_NAME,
                    MediaStore.Video.Media.BUCKET_DISPLAY_NAME,
                    MediaStore.Video.Media.DATA,
                    MediaStore.Video.Media.SIZE,
                    MediaStore.Video.Media.DURATION,
                    MediaStore.Video.Media.WIDTH,
                    MediaStore.Video.Media.HEIGHT
            };
            try (Cursor c = getContentResolver().query(
                    MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
                    cols, null, null,
                    MediaStore.Video.Media.DATE_MODIFIED + " DESC")) {
                if (c != null) {
                    while (c.moveToNext()) {
                        long id = c.getLong(0);
                        String name = safeStr(c.getString(1));
                        String folder = safeStr(c.getString(2));
                        String path = safeStr(c.getString(3));
                        String uri = ContentUris.withAppendedId(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, id).toString();
                        long size = c.getLong(4);
                        long dur = c.getLong(5);
                        int vw = c.getInt(6);
                        int vh = c.getInt(7);
                        sb.append(id).append('\t')
                          .append(name).append('\t')
                          .append(folder.isEmpty() ? "Videos" : folder).append('\t')
                          .append(path).append('\t')
                          .append(uri).append('\t')
                          .append(size).append('\t')
                          .append(dur).append('\t')
                          .append(vw).append('\t')
                          .append(vh).append('\n');
                    }
                }
            } catch (RuntimeException ignored) {}
            nativeSetLocalVideos(true, sb.toString());
        });
    }

    private static String safeStr(String s) {
        return s == null ? "" : s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    public void onRequestThumb(String key, int size) {
        bg.execute(() -> {
            Bitmap src = null;
            try {
                int tw = size * 2;
                int th = Math.round(size * 1.125f);
                if (Build.VERSION.SDK_INT >= 29) {
                    if (key.startsWith("content://")) {
                        src = getContentResolver().loadThumbnail(Uri.parse(key), new Size(tw, th), null);
                    } else {
                        src = ThumbnailUtils.createVideoThumbnail(new File(key), new Size(tw, th), null);
                    }
                } else {
                    MediaMetadataRetriever mmr = new MediaMetadataRetriever();
                    try {
                        mmr.setDataSource(key);
                        src = mmr.getFrameAtTime(1_000_000);
                    } finally {
                        mmr.release();
                    }
                }
            } catch (Exception | OutOfMemoryError ignored) {}
            if (src == null) return;
            Bitmap dst = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
            try {
                // Center-crop source to 16:9 and pack into the square atlas slot;
                // draw_ui renders the slot into a 16:9 card rect, restoring exact aspect ratio.
                Canvas c = new Canvas(dst);
                int sw = src.getWidth(), sh = src.getHeight();
                float targetAr = 16f / 9f;
                float srcAr = sw / Math.max(1f, (float) sh);
                Rect srcRect;
                if (srcAr > targetAr) {
                    int cw = Math.round(sh * targetAr);
                    int cx = (sw - cw) / 2;
                    srcRect = new Rect(cx, 0, cx + cw, sh);
                } else {
                    int ch = Math.round(sw / targetAr);
                    int cy = (sh - ch) / 2;
                    srcRect = new Rect(0, cy, sw, cy + ch);
                }
                Paint p = new Paint(Paint.FILTER_BITMAP_FLAG);
                c.drawBitmap(src, srcRect, new Rect(0, 0, size, size), p);
                ByteBuffer buf = ByteBuffer.allocate(size * size * 4);
                dst.copyPixelsToBuffer(buf);
                nativeThumbLoaded(key, buf.array());
            } finally {
                src.recycle();
                dst.recycle();
            }
        });
    }

    // --- Dialogs: Add SMB Server, Open HLS/URL, Pick External Subtitle ---

    public void onPromptAddSmb() {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            int pad = Math.round(16 * getResources().getDisplayMetrics().density);
            box.setPadding(pad, pad, pad, pad);

            EditText name = makeField("Label (e.g. Home NAS)", "");
            EditText host = makeField("Host / IP (e.g. 192.168.1.10)", "");
            EditText share = makeField("Share name (e.g. Videos)", "");
            EditText user = makeField("Username (blank for guest)", "");
            EditText pass = makeField("Password", "");
            pass.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);

            box.addView(name);
            box.addView(host);
            box.addView(share);
            box.addView(user);
            box.addView(pass);

            new AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                    .setTitle("Add LAN / SMB Server")
                    .setView(box)
                    .setPositiveButton("Save", (d, w) -> {
                        String h = host.getText().toString().trim();
                        if (!h.isEmpty()) {
                            nativeAddSmbServer(
                                    name.getText().toString().trim(),
                                    h, 445,
                                    share.getText().toString().trim(),
                                    user.getText().toString().trim(),
                                    pass.getText().toString()
                            );
                        }
                    })
                    .setNegativeButton("Cancel", null)
                    .show();
        });
    }

    public void onPromptOpenUrl() {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            int pad = Math.round(16 * getResources().getDisplayMetrics().density);
            box.setPadding(pad, pad, pad, pad);

            String clipUrl = "";
            try {
                ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                if (cm != null && cm.hasPrimaryClip() && cm.getPrimaryClip().getItemCount() > 0) {
                    CharSequence cs = cm.getPrimaryClip().getItemAt(0).coerceToText(this);
                    if (cs != null && (cs.toString().startsWith("http://") || cs.toString().startsWith("https://"))) {
                        clipUrl = cs.toString().trim();
                    }
                }
            } catch (RuntimeException ignored) {}

            EditText title = makeField("Title (optional)", "");
            EditText url = makeField("https://.../playlist.m3u8 or video URL", clipUrl);
            url.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
            box.addView(title);
            box.addView(url);

            new AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                    .setTitle("Open HLS / Network Stream")
                    .setView(box)
                    .setPositiveButton("Play", (d, w) -> {
                        String u = url.getText().toString().trim();
                        if (!u.isEmpty()) {
                            nativeOpenUrl(title.getText().toString().trim(), u);
                        }
                    })
                    .setNegativeButton("Cancel", null)
                    .show();
        });
    }

    public void onPickExternalSubtitle() {
        main.post(() -> {
            try {
                Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                i.addCategory(Intent.CATEGORY_OPENABLE);
                i.setType("*/*");
                startActivityForResult(i, REQ_SUB);
            } catch (RuntimeException ignored) {}
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_SUB && resultCode == RESULT_OK && data != null && data.getData() != null) {
            Uri u = data.getData();
            bg.execute(() -> {
                String name = "subtitle.ass";
                try (Cursor c = getContentResolver().query(u, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
                    if (c != null && c.moveToFirst() && c.getString(0) != null) name = c.getString(0);
                } catch (RuntimeException ignored) {}
                try (InputStream in = getContentResolver().openInputStream(u)) {
                    if (in == null) return;
                    ByteArrayOutputStream out = new ByteArrayOutputStream();
                    byte[] buf = new byte[16384];
                    int n;
                    while ((n = in.read(buf)) > 0 && out.size() < 8 * 1024 * 1024) {
                        out.write(buf, 0, n);
                    }
                    nativeExternalSub(name, new String(out.toByteArray(), StandardCharsets.UTF_8));
                } catch (Exception e) {
                    nativeToast("Cannot read subtitle: " + e.getMessage());
                }
            });
        }
    }

    private EditText makeField(String hint, String value) {
        EditText et = new EditText(this);
        et.setHint(hint);
        et.setText(value);
        et.setSingleLine(true);
        return et;
    }

    private void tryAv1FallbackOrError(String target, long resumeMs, int what, int extra) {
        int av1W = 0, av1H = 0;
        long durMs = 0;
        boolean foundAv1 = false;
        MediaExtractor probe = new MediaExtractor();
        try {
            setExtractorSource(probe, target);
            int n = probe.getTrackCount();
            for (int i = 0; i < n; i++) {
                MediaFormat fmt = probe.getTrackFormat(i);
                String mime = fmt.getString(MediaFormat.KEY_MIME);
                if (mime != null && (mime.equalsIgnoreCase("video/av01") || mime.equalsIgnoreCase("video/av1"))) {
                    foundAv1 = true;
                    av1W = fmt.containsKey(MediaFormat.KEY_WIDTH) ? fmt.getInteger(MediaFormat.KEY_WIDTH) : 1920;
                    av1H = fmt.containsKey(MediaFormat.KEY_HEIGHT) ? fmt.getInteger(MediaFormat.KEY_HEIGHT) : 1080;
                    if (fmt.containsKey(MediaFormat.KEY_DURATION)) {
                        durMs = fmt.getLong(MediaFormat.KEY_DURATION) / 1000L;
                    }
                    break;
                }
            }
        } catch (Exception ignored) {
        } finally {
            try { probe.release(); } catch (RuntimeException ignored) {}
        }

        if (!foundAv1) {
            main.post(() -> {
                nativePlaybackState(false, false, 0, 0, videoW, videoH);
                nativeToast("Playback error (" + what + "/" + extra + ")");
            });
            return;
        }

        final int fw = Math.max(16, av1W);
        final int fh = Math.max(9, av1H);
        final long fd = durMs;
        main.post(() -> {
            if (!target.equals(currentTarget) || av1Player != null) return;
            MediaPlayer mp = player;
            player = null;
            if (mp != null) {
                try { mp.release(); } catch (RuntimeException ignored) {}
            }
            videoW = fw;
            videoH = fh;
            mediaActive = true;
            mediaPrepared = true;
            av1Player = new Av1FallbackPlayer(target, fw, fh, fd, resumeMs);
            av1Player.start();
            updatePipParams(true);
            nativeToast("AV1 GPU+rav1d (" + fw + "x" + fh + ")");
        });
    }

    private void setExtractorSource(MediaExtractor ex, String target) throws Exception {
        if (target.startsWith("content://") || target.startsWith("file://")) {
            ex.setDataSource(this, Uri.parse(target), null);
        } else {
            ex.setDataSource(target);
        }
    }

    /**
     * Zero-copy AV1 fallback player: MediaExtractor -> direct ByteBuffer -> Rust rav1d (ARM64 NEON)
     * -> 3-frame bounded FIFO -> OpenGL ES 3.0 GPU YUV8/YUV10->RGB shader + native MediaCodec audio.
     */
    private final class Av1FallbackPlayer {
        private final String target;
        private final int width;
        private final int height;
        private final long durationMs;
        private final long initialResumeMs;

        private volatile boolean stopped = false;
        private volatile boolean paused = false;
        private volatile boolean decodeEof = false;
        private volatile float speed = 1.0f;
        private volatile long pendingSeekUs = -1;
        private volatile long currentPosMs = 0;

        private final Object pauseLock = new Object();
        private Thread decodeThread;
        private Thread presentThread;
        private Thread audioThread;

        Av1FallbackPlayer(String target, int w, int h, long durMs, long resumeMs) {
            this.target = target;
            this.width = w;
            this.height = h;
            this.durationMs = durMs;
            this.initialResumeMs = (resumeMs > 1000 && durMs > 0 && resumeMs < durMs - 3000) ? resumeMs : 0;
        }

        boolean isPlaying() { return !stopped && !paused; }

        void setPaused(boolean p) {
            paused = p;
            synchronized (pauseLock) { pauseLock.notifyAll(); }
            nativePlaybackState(!p, false, currentPosMs, durationMs, width, height);
        }

        void seekTo(long ms) {
            pendingSeekUs = Math.max(0, ms) * 1000L;
            currentPosMs = Math.max(0, ms);
            synchronized (pauseLock) { pauseLock.notifyAll(); }
        }

        void setSpeed(float sp) {
            speed = Math.max(0.25f, Math.min(4.0f, sp));
        }

        void start() {
            if (!nativeAv1Open(width, height)) {
                nativeToast("rav1d AV1 init failed");
                return;
            }
            nativePlaybackState(true, false, initialResumeMs, durationMs, width, height);

            decodeThread = new Thread(this::runVideoDecode, "av1-decode");
            presentThread = new Thread(this::runVideoPresent, "av1-present");
            audioThread = new Thread(this::runAudio, "av1-audio");
            decodeThread.start();
            presentThread.start();
            audioThread.start();
        }

        void stop() {
            stopped = true;
            synchronized (pauseLock) { pauseLock.notifyAll(); }
            try { if (decodeThread != null) decodeThread.join(400); } catch (InterruptedException ignored) {}
            try { if (presentThread != null) presentThread.join(400); } catch (InterruptedException ignored) {}
            try { if (audioThread != null) audioThread.join(400); } catch (InterruptedException ignored) {}
            nativeAv1Close();
        }

        private void runVideoDecode() {
            MediaExtractor ex = new MediaExtractor();
            try {
                setExtractorSource(ex, target);
                int vTrack = -1;
                for (int i = 0; i < ex.getTrackCount(); i++) {
                    String mime = ex.getTrackFormat(i).getString(MediaFormat.KEY_MIME);
                    if (mime != null && (mime.equalsIgnoreCase("video/av01") || mime.equalsIgnoreCase("video/av1"))) {
                        vTrack = i;
                        break;
                    }
                }
                if (vTrack < 0) return;
                ex.selectTrack(vTrack);
                if (initialResumeMs > 0) {
                    ex.seekTo(initialResumeMs * 1000L, MediaExtractor.SEEK_TO_PREVIOUS_SYNC);
                }

                ByteBuffer directBuf = ByteBuffer.allocateDirect(2 * 1024 * 1024);
                while (!stopped) {
                    long seekUs = pendingSeekUs;
                    if (seekUs >= 0) {
                        pendingSeekUs = -1;
                        nativeAv1Flush();
                        ex.seekTo(seekUs, MediaExtractor.SEEK_TO_PREVIOUS_SYNC);
                        decodeEof = false;
                    }
                    if (paused) {
                        synchronized (pauseLock) {
                            try { pauseLock.wait(50); } catch (InterruptedException ignored) {}
                        }
                        continue;
                    }
                    directBuf.clear();
                    int sampleSize;
                    try {
                        sampleSize = ex.readSampleData(directBuf, 0);
                    } catch (IllegalArgumentException tooSmall) {
                        directBuf = ByteBuffer.allocateDirect(directBuf.capacity() * 2);
                        sampleSize = ex.readSampleData(directBuf, 0);
                    }
                    if (sampleSize < 0) {
                        nativeAv1Drain();
                        decodeEof = true;
                        break;
                    }
                    long ptsUs = ex.getSampleTime();
                    nativeAv1Feed(directBuf, sampleSize, ptsUs);
                    ex.advance();
                }
            } catch (Exception e) {
                Log.e("VideoRs", "AV1 decode error", e);
            } finally {
                decodeEof = true;
                try { ex.release(); } catch (RuntimeException ignored) {}
            }
        }

        private void runVideoPresent() {
            boolean anchorSet = false;
            long anchorWallNs = 0;
            long anchorPtsUs = 0;
            float anchorSpeed = speed;
            long lastStateNs = 0;
            long statStartNs = System.nanoTime();
            int statFrames = 0;
            int statLate = 0;
            long statMaxLagMs = 0;

            while (!stopped) {
                if (paused) {
                    anchorSet = false;
                    synchronized (pauseLock) {
                        try { pauseLock.wait(50); } catch (InterruptedException ignored) {}
                    }
                    continue;
                }
                long ptsUs = nativeAv1PeekPts(30);
                if (ptsUs < 0) {
                    if (decodeEof) {
                        nativePlaybackState(false, false, durationMs, durationMs, width, height);
                        break;
                    }
                    continue;
                }
                long nowNs = System.nanoTime();
                if (!anchorSet || Math.abs(speed - anchorSpeed) > 0.01f || Math.abs(ptsUs - anchorPtsUs) > 5_000_000L && statFrames == 0) {
                    anchorSet = true;
                    anchorWallNs = nowNs;
                    anchorPtsUs = ptsUs;
                    anchorSpeed = speed;
                }
                long targetWallNs = anchorWallNs + (long) (((ptsUs - anchorPtsUs) * 1000.0) / anchorSpeed);
                long waitNs = targetWallNs - nowNs;
                if (waitNs > 1_500_000L) {
                    long sleepMs = (waitNs - 500_000L) / 1_000_000L;
                    int sleepNs = (int) ((waitNs - 500_000L) % 1_000_000L);
                    if (sleepMs > 200) {
                        // Re-anchor after a large seek discontinuity
                        anchorWallNs = nowNs;
                        anchorPtsUs = ptsUs;
                    } else {
                        try { Thread.sleep(sleepMs, sleepNs); } catch (InterruptedException ignored) {}
                    }
                } else if (waitNs < -35_000_000L) {
                    long lagMs = -waitNs / 1_000_000L;
                    statLate++;
                    if (lagMs > statMaxLagMs) statMaxLagMs = lagMs;
                    if (lagMs > 400) {
                        // Gently re-anchor if we fell far behind so playback stays smooth
                        anchorWallNs = System.nanoTime();
                        anchorPtsUs = ptsUs;
                    }
                }

                if (nativeAv1Present()) {
                    statFrames++;
                    currentPosMs = Math.max(0, ptsUs / 1000L);
                    long t = System.nanoTime();
                    if (t - lastStateNs >= 1_000_000_000L) {
                        lastStateNs = t;
                        nativePlaybackState(true, false, currentPosMs, durationMs, width, height);
                    }
                    if (t - statStartNs >= 5_000_000_000L) {
                        double secs = (t - statStartNs) / 1e9;
                        Log.i("VideoRs", String.format(
                                "AV1 stats: %.2f fps (frames=%d, late=%d, maxLagMs=%d)",
                                statFrames / secs, statFrames, statLate, statMaxLagMs));
                        statStartNs = t;
                        statFrames = 0;
                        statLate = 0;
                        statMaxLagMs = 0;
                    }
                }
            }
        }

        private void runAudio() {
            MediaExtractor ex = new MediaExtractor();
            MediaCodec codec = null;
            AudioTrack track = null;
            try {
                setExtractorSource(ex, target);
                int aTrack = -1;
                MediaFormat fmt = null;
                for (int i = 0; i < ex.getTrackCount(); i++) {
                    MediaFormat f = ex.getTrackFormat(i);
                    String mime = f.getString(MediaFormat.KEY_MIME);
                    if (mime != null && mime.startsWith("audio/")) {
                        aTrack = i;
                        fmt = f;
                        break;
                    }
                }
                if (aTrack < 0 || fmt == null) return;
                ex.selectTrack(aTrack);
                if (initialResumeMs > 0) {
                    ex.seekTo(initialResumeMs * 1000L, MediaExtractor.SEEK_TO_CLOSEST_SYNC);
                }
                String mime = fmt.getString(MediaFormat.KEY_MIME);
                codec = MediaCodec.createDecoderByType(mime);
                codec.configure(fmt, null, null, 0);
                codec.start();

                int sr = fmt.containsKey(MediaFormat.KEY_SAMPLE_RATE) ? fmt.getInteger(MediaFormat.KEY_SAMPLE_RATE) : 48000;
                int ch = fmt.containsKey(MediaFormat.KEY_CHANNEL_COUNT) ? fmt.getInteger(MediaFormat.KEY_CHANNEL_COUNT) : 2;
                track = makeAudioTrack(sr, ch);
                track.play();

                MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
                boolean inEof = false;
                while (!stopped) {
                    if (paused) {
                        if (track.getPlayState() == AudioTrack.PLAYSTATE_PLAYING) track.pause();
                        synchronized (pauseLock) {
                            try { pauseLock.wait(50); } catch (InterruptedException ignored) {}
                        }
                        continue;
                    }
                    if (track.getPlayState() != AudioTrack.PLAYSTATE_PLAYING) track.play();
                    if (!inEof) {
                        int inIdx = codec.dequeueInputBuffer(5000);
                        if (inIdx >= 0) {
                            ByteBuffer inBuf = codec.getInputBuffer(inIdx);
                            int sz = ex.readSampleData(inBuf, 0);
                            if (sz < 0) {
                                codec.queueInputBuffer(inIdx, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                                inEof = true;
                            } else {
                                codec.queueInputBuffer(inIdx, 0, sz, ex.getSampleTime(), 0);
                                ex.advance();
                            }
                        }
                    }
                    int outIdx = codec.dequeueOutputBuffer(info, 5000);
                    if (outIdx >= 0) {
                        ByteBuffer outBuf = codec.getOutputBuffer(outIdx);
                        if (outBuf != null && info.size > 0) {
                            outBuf.position(info.offset);
                            outBuf.limit(info.offset + info.size);
                            track.write(outBuf, info.size, AudioTrack.WRITE_BLOCKING);
                        }
                        codec.releaseOutputBuffer(outIdx, false);
                        if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) break;
                    } else if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        MediaFormat of = codec.getOutputFormat();
                        int nsr = of.containsKey(MediaFormat.KEY_SAMPLE_RATE) ? of.getInteger(MediaFormat.KEY_SAMPLE_RATE) : sr;
                        int nch = of.containsKey(MediaFormat.KEY_CHANNEL_COUNT) ? of.getInteger(MediaFormat.KEY_CHANNEL_COUNT) : ch;
                        if (nsr != sr || nch != ch) {
                            sr = nsr;
                            ch = nch;
                            try { track.stop(); track.release(); } catch (RuntimeException ignored) {}
                            track = makeAudioTrack(sr, ch);
                            track.play();
                        }
                    }
                }
            } catch (Exception ignored) {
            } finally {
                if (track != null) {
                    try { track.stop(); track.release(); } catch (RuntimeException ignored) {}
                }
                if (codec != null) {
                    try { codec.stop(); codec.release(); } catch (RuntimeException ignored) {}
                }
                try { ex.release(); } catch (RuntimeException ignored) {}
            }
        }

        private AudioTrack makeAudioTrack(int sr, int ch) {
            int chMask = ch == 1 ? AudioFormat.CHANNEL_OUT_MONO : AudioFormat.CHANNEL_OUT_STEREO;
            int minBuf = AudioTrack.getMinBufferSize(sr, chMask, AudioFormat.ENCODING_PCM_16BIT);
            return new AudioTrack.Builder()
                    .setAudioAttributes(new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                            .build())
                    .setAudioFormat(new AudioFormat.Builder()
                            .setSampleRate(sr)
                            .setChannelMask(chMask)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .build())
                    .setBufferSizeInBytes(Math.max(minBuf * 2, 16384))
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .build();
        }
    }

    // --- Native methods ---
    public static native void nativeInit(MainActivity activity, String dataDir, float density);
    public static native void nativeSurfaceReady(Surface surface);
    public static native void nativeSurfaceDestroyed();
    public static native void nativeInsets(float top, float bottom);
    public static native void nativeTouch(int kind, float x, float y);
    public static native void nativePinch(int phase, float scale, float midX, float midY);
    public static native void nativeBack();
    public static native void nativeVideoFrame();
    public static native void nativePlaybackState(boolean playing, boolean buffering, long posMs, long durMs, int vidW, int vidH);
    public static native void nativeSetAudioTracks(String packed, int selected);
    public static native void nativeSetLocalVideos(boolean hasPerm, String packed);
    public static native void nativeThumbLoaded(String key, byte[] rgba);
    public static native void nativeAddSmbServer(String name, String host, int port, String share, String user, String pass);
    public static native void nativeOpenUrl(String title, String url);
    public static native void nativeOpenIntent(String uri, String path, String title);
    public static native void nativeExternalSub(String name, String text);
    public static native void nativePipChanged(boolean inPip);
    public static native void nativePipAction(int code);
    public static native void nativeToast(String msg);
    public static native boolean nativeAv1Open(int width, int height);
    public static native int nativeAv1Feed(ByteBuffer directBuf, int len, long ptsUs);
    public static native int nativeAv1Drain();
    public static native long nativeAv1PeekPts(int timeoutMs);
    public static native boolean nativeAv1Present();
    public static native void nativeAv1Flush();
    public static native void nativeAv1Close();
}
