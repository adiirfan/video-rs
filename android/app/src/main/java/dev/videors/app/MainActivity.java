package dev.videors.app;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.app.Dialog;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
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
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.Icon;
import android.graphics.drawable.LayerDrawable;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricPrompt;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.media.MediaCodec;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadata;
import android.media.MediaMetadataRetriever;
import android.media.MediaPlayer;
import android.media.MediaScannerConnection;
import android.media.PlaybackParams;
import android.media.ThumbnailUtils;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.Environment;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;
import android.text.InputType;
import android.util.Log;
import android.util.Rational;
import android.util.Size;
import android.view.Display;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Thin Android host for Holo Video (Rust + OpenGL ES 3.0 zero-copy SurfaceTexture + PiP). */
public class MainActivity extends Activity {
    static { System.loadLibrary("video"); }

    private static final int REQ_PERM = 101;
    private static final int REQ_SUB = 102;
    private static final int REQ_NOTIF = 103;
    private static final String ACTION_PIP_CTRL = "dev.videors.app.PIP_CTRL";
    private static final String EXTRA_PIP_CODE = "code";
    private static final String MEDIA_CHANNEL_ID = "holo_video_playback";
    private static final int MEDIA_NOTIF_ID = 401;
    private static final String VAULT_BIO_ALIAS = "holo_vault_bio_key_v1";
    private static final String VAULT_BIO_FILE = "vault_bio.bin";
    private volatile boolean biometricPromptActive = false;
    private volatile boolean vaultSecureActive = false;
    private VaultDataSource activeVaultSource = null;
    private MediaSession mediaSession;
    private String pendingPlayTitle = "Holo Video";
    private String currentTitle = "Holo Video";
    private float currentSpeed = 1.0f;
    private boolean notifPermAsked = false;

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
    private int prePlayerOrientation = Configuration.ORIENTATION_UNDEFINED;
    private boolean playerRotated = false;
    private boolean inPlayerSession = false;
    private final Runnable unlockOrientationTask = () -> {
        if (!inPlayerSession) {
            setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
        }
    };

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
        nativeAppResume();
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
        // Never auto-enter PiP for Private Vault videos!
        if (isVaultPlayback()) {
            return;
        }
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
        if (!biometricPromptActive && !isInPictureInPictureMode()) {
            nativeAppBackground();
        }
        if (!isInPictureInPictureMode()) {
            if (av1Player != null && av1Player.isPlaying()) {
                av1Player.setPaused(true);
                updateMediaNotification(false, av1Player.currentPosMs, av1Player.durationMs);
            } else if (player != null && mediaPrepared) {
                try {
                    if (player.isPlaying()) {
                        player.pause();
                        int pos = safePos(player);
                        int dur = safeDur(player);
                        updateMediaNotification(false, pos, dur);
                        nativePlaybackState(false, false, pos, dur, videoW, videoH);
                    }
                } catch (IllegalStateException ignored) {}
            }
        }
    }

    @Override
    protected void onDestroy() {
        main.removeCallbacks(progressTicker);
        try { unregisterReceiver(pipReceiver); } catch (RuntimeException ignored) {}
        releasePlayer();
        cancelMediaNotification();
        if (mediaSession != null) {
            mediaSession.setActive(false);
            mediaSession.release();
            mediaSession = null;
        }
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
                String ttl = pendingPlayTitle;
                long r = pendingResumeMs;
                pendingPlayTarget = null;
                startPlaybackOnMain(t, ttl, r);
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

    public void onPlayMedia(String target, String title, long resumeMs) {
        main.post(() -> startPlaybackOnMain(target, title, resumeMs));
    }

    private void startPlaybackOnMain(String target, String title, long resumeMs) {
        main.removeCallbacks(unlockOrientationTask);
        if (!inPlayerSession) {
            prePlayerOrientation = getResources().getConfiguration().orientation;
            playerRotated = false;
            inPlayerSession = true;
        }
        synchronized (texLock) {
            if (videoSurface == null) {
                pendingPlayTarget = target;
                pendingPlayTitle = (title != null && !title.isEmpty()) ? title : "Holo Video";
                pendingResumeMs = resumeMs;
                return;
            }
        }
        releasePlayer();
        currentTarget = target;
        currentTitle = (title != null && !title.isEmpty()) ? title : "Holo Video";
        currentResumeMs = resumeMs;
        currentSpeed = 1.0f;
        av1FallbackAttempted = false;
        mediaActive = true;
        mediaPrepared = false;
        nativePlaybackState(false, true, resumeMs, 0, videoW, videoH);
        if (!isVaultPlayback() && Build.VERSION.SDK_INT >= 33 && !notifPermAsked
                && checkSelfPermission("android.permission.POST_NOTIFICATIONS") != PackageManager.PERMISSION_GRANTED) {
            notifPermAsked = true;
            requestPermissions(new String[] { "android.permission.POST_NOTIFICATIONS" }, REQ_NOTIF);
        }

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
            if (target.startsWith("vault://")) {
                long h = Long.parseLong(target.substring(8));
                long cloned = nativeVaultStreamClone(h);
                if (cloned <= 0) throw new IllegalStateException("Vault locked");
                VaultDataSource ds = new VaultDataSource(cloned);
                activeVaultSource = ds;
                mp.setDataSource(ds);
            } else if (target.startsWith("content://") || target.startsWith("file://")) {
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
                updateMediaNotification(true, safePos(p), safeDur(p));
                nativePlaybackState(true, false, safePos(p), safeDur(p), videoW, videoH);
                scheduleProgressTick();
            });
            mp.setOnCompletionListener(p -> {
                updatePipParams(false);
                updateMediaNotification(false, safeDur(p), safeDur(p));
                nativePlaybackState(false, false, safeDur(p), safeDur(p), videoW, videoH);
                nativePlaybackCompleted();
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
        VaultDataSource vds = activeVaultSource;
        activeVaultSource = null;
        if (vds != null) {
            vds.close();
        }
        cancelMediaNotification();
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
                updateMediaNotification(false, av1Player.currentPosMs, av1Player.durationMs);
            } else if (player != null && mediaPrepared) {
                try { player.pause(); } catch (RuntimeException ignored) {}
                int pos = safePos(player);
                int dur = safeDur(player);
                updatePipParams(false);
                updateMediaNotification(false, pos, dur);
                nativePlaybackState(false, false, pos, dur, videoW, videoH);
            }
        });
    }

    public void onResumePlayer() {
        main.post(() -> {
            if (av1Player != null) {
                av1Player.setPaused(false);
                updatePipParams(true);
                updateMediaNotification(true, av1Player.currentPosMs, av1Player.durationMs);
            } else if (player != null && mediaPrepared) {
                int dur = safeDur(player);
                int pos = safePos(player);
                if (dur > 0 && pos >= dur - 300) {
                    seekCompat(player, 0);
                    pos = 0;
                }
                try { player.start(); } catch (RuntimeException ignored) {}
                updatePipParams(true);
                updateMediaNotification(true, pos, dur);
                nativePlaybackState(true, false, pos, dur, videoW, videoH);
                scheduleProgressTick();
            }
        });
    }

    public void onReplayPlayer() {
        main.post(() -> {
            if (av1Player != null) {
                if (currentTarget != null) {
                    startPlaybackOnMain(currentTarget, currentTitle, 0);
                }
            } else if (player != null && mediaPrepared) {
                seekCompat(player, 0);
                try { player.start(); } catch (RuntimeException ignored) {}
                int dur = safeDur(player);
                updatePipParams(true);
                updateMediaNotification(true, 0, dur);
                nativePlaybackState(true, false, 0, dur, videoW, videoH);
                scheduleProgressTick();
            } else if (currentTarget != null) {
                startPlaybackOnMain(currentTarget, currentTitle, 0);
            }
        });
    }

    public void onStopPlayer() {
        main.post(() -> {
            releasePlayer();
            // Reset any player brightness override back to system brightness
            WindowManager.LayoutParams lp = getWindow().getAttributes();
            if (lp.screenBrightness >= 0f) {
                lp.screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
                getWindow().setAttributes(lp);
            }
            // Restore original pre-player rotation immediately, then unlock to UNSPECIFIED
            boolean shouldRestore = playerRotated || getRequestedOrientation() != ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
            int orig = prePlayerOrientation;
            inPlayerSession = false;
            playerRotated = false;
            prePlayerOrientation = Configuration.ORIENTATION_UNDEFINED;
            if (shouldRestore) {
                main.removeCallbacks(unlockOrientationTask);
                if (orig == Configuration.ORIENTATION_LANDSCAPE) {
                    setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
                } else if (orig == Configuration.ORIENTATION_PORTRAIT) {
                    setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT);
                } else {
                    setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
                }
                main.postDelayed(unlockOrientationTask, 700);
            }
        });
    }

    public void onSeekTo(long ms) {
        main.post(() -> {
            long targetMs = Math.max(0, ms);
            if (av1Player != null) {
                av1Player.seekTo(targetMs);
                updateMediaNotification(av1Player.isPlaying(), targetMs, av1Player.durationMs);
            } else if (player != null && mediaPrepared) {
                seekCompat(player, targetMs);
                boolean playing = safeIsPlaying(player);
                int dur = safeDur(player);
                updateMediaNotification(playing, targetMs, dur);
                nativePlaybackState(playing, false, targetMs, dur, videoW, videoH);
            }
        });
    }

    public void onSetSpeed(float speed) {
        main.post(() -> {
            currentSpeed = Math.max(0.25f, Math.min(4.0f, speed));
            if (av1Player != null) {
                av1Player.setSpeed(speed);
                updateMediaNotification(av1Player.isPlaying(), av1Player.currentPosMs, av1Player.durationMs);
            } else if (player != null && mediaPrepared) {
                try {
                    PlaybackParams pp = player.getPlaybackParams();
                    pp.setSpeed(speed);
                    player.setPlaybackParams(pp);
                } catch (RuntimeException ignored) {}
                updateMediaNotification(safeIsPlaying(player), safePos(player), safeDur(player));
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
            main.removeCallbacks(unlockOrientationTask);
            playerRotated = true;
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

    // --- MediaSession + Android Media Notification (disabled for Private Vault) ---

    private boolean isVaultPlayback() {
        return currentTarget != null && currentTarget.startsWith("vault://");
    }

    private PendingIntent makeMediaCtrlIntent(int code, int reqCode) {
        Intent i = new Intent(ACTION_PIP_CTRL).setPackage(getPackageName()).putExtra(EXTRA_PIP_CODE, code);
        return PendingIntent.getBroadcast(this, reqCode, i,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private void ensureMediaSession() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null && Build.VERSION.SDK_INT >= 26 && nm.getNotificationChannel(MEDIA_CHANNEL_ID) == null) {
            NotificationChannel ch = new NotificationChannel(
                    MEDIA_CHANNEL_ID, "Video Playback", NotificationManager.IMPORTANCE_LOW);
            ch.setDescription("Playback controls for Holo Video");
            ch.setShowBadge(false);
            ch.setSound(null, null);
            nm.createNotificationChannel(ch);
        }
        if (mediaSession == null) {
            mediaSession = new MediaSession(this, "HoloVideo");
            mediaSession.setCallback(new MediaSession.Callback() {
                @Override public void onPlay() { onResumePlayer(); }
                @Override public void onPause() { onPausePlayer(); }
                @Override public void onSeekTo(long pos) { MainActivity.this.onSeekTo(pos); }
                @Override public void onRewind() { nativePipAction(-1); }
                @Override public void onFastForward() { nativePipAction(1); }
                @Override public void onSkipToPrevious() { nativePipAction(-2); }
                @Override public void onSkipToNext() { nativePipAction(2); }
                @Override public void onCustomAction(String action, Bundle extras) {
                    if ("rew".equals(action)) nativePipAction(-1);
                    else if ("ff".equals(action)) nativePipAction(1);
                }
                @Override public void onStop() {
                    onPausePlayer();
                    cancelMediaNotification();
                }
            }, main);
        }
    }

    private void updateMediaNotification(boolean playing, long posMs, long durMs) {
        if (!mediaActive || isVaultPlayback()) {
            cancelMediaNotification();
            return;
        }
        try {
            ensureMediaSession();
            String title = (currentTitle != null && !currentTitle.isEmpty()) ? currentTitle : "Holo Video";
            long safeDur = Math.max(0L, durMs);
            long safePos = Math.max(0L, posMs);

            MediaMetadata.Builder meta = new MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, "Holo Video");
            if (safeDur > 0) {
                meta.putLong(MediaMetadata.METADATA_KEY_DURATION, safeDur);
            }
            mediaSession.setMetadata(meta.build());

            long actions = PlaybackState.ACTION_PLAY
                    | PlaybackState.ACTION_PAUSE
                    | PlaybackState.ACTION_PLAY_PAUSE
                    | PlaybackState.ACTION_REWIND
                    | PlaybackState.ACTION_FAST_FORWARD
                    | PlaybackState.ACTION_STOP;
            if (safeDur > 0) {
                actions |= PlaybackState.ACTION_SEEK_TO;
            }
            PlaybackState.Builder ps = new PlaybackState.Builder()
                    .setActions(actions)
                    .setState(
                            playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                            safePos,
                            playing ? currentSpeed : 0f
                    )
                    .addCustomAction("rew", "Rewind", android.R.drawable.ic_media_rew)
                    .addCustomAction("ff", "Forward", android.R.drawable.ic_media_ff);
            mediaSession.setPlaybackState(ps.build());
            mediaSession.setActive(true);

            NotificationManager nm = getSystemService(NotificationManager.class);
            if (nm == null) return;
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission("android.permission.POST_NOTIFICATIONS") != PackageManager.PERMISSION_GRANTED) {
                return;
            }

            Intent open = new Intent(this, MainActivity.class)
                    .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            PendingIntent contentPi = PendingIntent.getActivity(this, 210, open,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            mediaSession.setSessionActivity(contentPi);

            Notification.Action rewAct = new Notification.Action.Builder(
                    Icon.createWithResource(this, android.R.drawable.ic_media_rew),
                    "Rewind", makeMediaCtrlIntent(-1, 211)).build();
            Notification.Action ppAct = new Notification.Action.Builder(
                    Icon.createWithResource(this, playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play),
                    playing ? "Pause" : "Play", makeMediaCtrlIntent(0, 212)).build();
            Notification.Action ffAct = new Notification.Action.Builder(
                    Icon.createWithResource(this, android.R.drawable.ic_media_ff),
                    "Forward", makeMediaCtrlIntent(1, 213)).build();

            Notification.Builder nb = (Build.VERSION.SDK_INT >= 26)
                    ? new Notification.Builder(this, MEDIA_CHANNEL_ID)
                    : new Notification.Builder(this);
            nb.setSmallIcon(android.R.drawable.ic_media_play)
              .setContentTitle(title)
              .setContentText("Holo Video")
              .setContentIntent(contentPi)
              .setVisibility(Notification.VISIBILITY_PUBLIC)
              .setOngoing(playing)
              .setOnlyAlertOnce(true)
              .addAction(rewAct)
              .addAction(ppAct)
              .addAction(ffAct)
              .setStyle(new Notification.MediaStyle()
                      .setMediaSession(mediaSession.getSessionToken())
                      .setShowActionsInCompactView(0, 1, 2));

            nm.notify(MEDIA_NOTIF_ID, nb.build());
        } catch (RuntimeException e) {
            Log.w("VideoRs", "Media notification error: " + e.getMessage());
        }
    }

    private void cancelMediaNotification() {
        try {
            NotificationManager nm = getSystemService(NotificationManager.class);
            if (nm != null) nm.cancel(MEDIA_NOTIF_ID);
        } catch (RuntimeException ignored) {}
        if (mediaSession != null) {
            try { mediaSession.setActive(false); } catch (RuntimeException ignored) {}
        }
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
        } else if (requestCode == REQ_NOTIF && mediaActive && mediaPrepared && !isVaultPlayback()) {
            if (av1Player != null) {
                updateMediaNotification(av1Player.isPlaying(), av1Player.currentPosMs, av1Player.durationMs);
            } else if (player != null) {
                updateMediaNotification(safeIsPlaying(player), safePos(player), safeDur(player));
            }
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
            updateMediaNotification(true, av1Player.initialResumeMs, fd);
            nativeToast("AV1 GPU+rav1d (" + fw + "x" + fh + ")");
        });
    }

    private void setExtractorSource(MediaExtractor ex, String target) throws Exception {
        if (target.startsWith("vault://")) {
            long h = Long.parseLong(target.substring(8));
            long cloned = nativeVaultStreamClone(h);
            if (cloned <= 0) throw new IllegalStateException("Vault locked");
            ex.setDataSource(new VaultDataSource(cloned));
        } else if (target.startsWith("content://") || target.startsWith("file://")) {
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
                        main.post(() -> updateMediaNotification(false, durationMs, durationMs));
                        nativePlaybackState(false, false, durationMs, durationMs, width, height);
                        nativePlaybackCompleted();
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

    // --- Shared Private Vault (.HoloVault): Storage, FLAG_SECURE, Hardware TEE Biometrics & Dialogs ---

    public boolean hasAllFilesAccess() {
        if (Build.VERSION.SDK_INT >= 30) {
            return Environment.isExternalStorageManager();
        }
        return checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
    }

    public void onRequestAllFilesAccess() {
        main.post(() -> {
            if (Build.VERSION.SDK_INT >= 30) {
                try {
                    startActivity(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                            Uri.parse("package:" + getPackageName())));
                } catch (RuntimeException e) {
                    try {
                        startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                    } catch (RuntimeException ignored) {}
                }
            } else {
                requestPermissions(new String[] {
                        Manifest.permission.READ_EXTERNAL_STORAGE,
                        Manifest.permission.WRITE_EXTERNAL_STORAGE
                }, REQ_PERM);
            }
        });
    }

    public void onSetSecureScreen(boolean secure) {
        vaultSecureActive = secure;
        main.post(() -> {
            if (secure) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
                if (isVaultPlayback()) {
                    cancelMediaNotification();
                }
            } else {
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
        });
    }

    public boolean canUseBiometrics() {
        if (Build.VERSION.SDK_INT < 28) return false;
        if (Build.VERSION.SDK_INT >= 30) {
            BiometricManager bm = getSystemService(BiometricManager.class);
            return bm != null && bm.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                    == BiometricManager.BIOMETRIC_SUCCESS;
        }
        return getPackageManager().hasSystemFeature(PackageManager.FEATURE_FINGERPRINT);
    }

    public boolean hasVaultBiometric() {
        return canUseBiometrics() && new File(getFilesDir(), VAULT_BIO_FILE).isFile();
    }

    public void clearVaultBiometric() {
        File f = new File(getFilesDir(), VAULT_BIO_FILE);
        if (f.exists()) f.delete();
        try {
            KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
            ks.load(null);
            if (ks.containsAlias(VAULT_BIO_ALIAS)) ks.deleteEntry(VAULT_BIO_ALIAS);
        } catch (Exception ignored) {}
    }

    private SecretKey getOrCreateBioKey(boolean recreate) throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (recreate && ks.containsAlias(VAULT_BIO_ALIAS)) {
            ks.deleteEntry(VAULT_BIO_ALIAS);
        }
        if (ks.containsAlias(VAULT_BIO_ALIAS)) {
            return (SecretKey) ks.getKey(VAULT_BIO_ALIAS, null);
        }
        KeyGenerator kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        KeyGenParameterSpec.Builder spec = new KeyGenParameterSpec.Builder(
                VAULT_BIO_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setUserAuthenticationRequired(true)
                .setInvalidatedByBiometricEnrollment(true);
        if (Build.VERSION.SDK_INT >= 30) {
            spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG);
        }
        kg.init(spec.build());
        return kg.generateKey();
    }

    public void onEnrollVaultBiometric(byte[] masterKey32) {
        if (Build.VERSION.SDK_INT < 28 || masterKey32 == null || masterKey32.length != 32 || !canUseBiometrics()) {
            nativeVaultBioResult(0, null, "");
            return;
        }
        final byte[] keyCopy = Arrays.copyOf(masterKey32, 32);
        main.post(() -> {
            try {
                SecretKey sk = getOrCreateBioKey(true);
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.ENCRYPT_MODE, sk);

                BiometricPrompt prompt = new BiometricPrompt.Builder(this)
                        .setTitle("Enable Fingerprint Unlock")
                        .setSubtitle("Lock your Private Vault key in hardware TEE")
                        .setNegativeButton("Skip", getMainExecutor(), (d, w) -> {
                            Arrays.fill(keyCopy, (byte) 0);
                            biometricPromptActive = false;
                            nativeVaultBioResult(0, null, "");
                        })
                        .build();
                biometricPromptActive = true;
                prompt.authenticate(new BiometricPrompt.CryptoObject(cipher), new CancellationSignal(),
                        getMainExecutor(), new BiometricPrompt.AuthenticationCallback() {
                            @Override
                            public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult res) {
                                biometricPromptActive = false;
                                try {
                                    Cipher c = res.getCryptoObject().getCipher();
                                    byte[] iv = c.getIV();
                                    byte[] ct = c.doFinal(keyCopy);
                                    File tmp = new File(getFilesDir(), VAULT_BIO_FILE + ".tmp");
                                    File dst = new File(getFilesDir(), VAULT_BIO_FILE);
                                    try (FileOutputStream fos = new FileOutputStream(tmp)) {
                                        fos.write(iv.length);
                                        fos.write(iv);
                                        fos.write(ct);
                                    }
                                    tmp.renameTo(dst);
                                    nativeVaultBioResult(1, null, "");
                                } catch (Exception e) {
                                    nativeVaultBioResult(0, null, "Fingerprint setup failed");
                                } finally {
                                    Arrays.fill(keyCopy, (byte) 0);
                                }
                            }
                            @Override
                            public void onAuthenticationError(int code, CharSequence err) {
                                biometricPromptActive = false;
                                Arrays.fill(keyCopy, (byte) 0);
                                nativeVaultBioResult(0, null, err != null ? err.toString() : "");
                            }
                        });
            } catch (Exception e) {
                biometricPromptActive = false;
                Arrays.fill(keyCopy, (byte) 0);
                nativeVaultBioResult(0, null, "");
            }
        });
    }

    public void onUnlockVaultBiometric() {
        if (Build.VERSION.SDK_INT < 28 || !hasVaultBiometric()) {
            nativeVaultBioResult(3, null, "");
            return;
        }
        main.post(() -> {
            try {
                File f = new File(getFilesDir(), VAULT_BIO_FILE);
                byte[] all;
                try (FileInputStream fis = new FileInputStream(f)) {
                    all = fis.readAllBytes();
                }
                if (all.length < 1 + 12 + 32 + 16) {
                    clearVaultBiometric();
                    nativeVaultBioResult(3, null, "");
                    return;
                }
                int ivLen = all[0] & 0xFF;
                byte[] iv = Arrays.copyOfRange(all, 1, 1 + ivLen);
                byte[] ct = Arrays.copyOfRange(all, 1 + ivLen, all.length);

                KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
                ks.load(null);
                SecretKey sk = (SecretKey) ks.getKey(VAULT_BIO_ALIAS, null);
                if (sk == null) {
                    clearVaultBiometric();
                    nativeVaultBioResult(3, null, "");
                    return;
                }
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.DECRYPT_MODE, sk, new GCMParameterSpec(128, iv));

                BiometricPrompt prompt = new BiometricPrompt.Builder(this)
                        .setTitle("Unlock Private Vault")
                        .setSubtitle("Scan your fingerprint to watch private videos")
                        .setNegativeButton("Use Password", getMainExecutor(), (d, w) -> {
                            biometricPromptActive = false;
                            nativeVaultBioResult(3, null, "");
                        })
                        .build();
                biometricPromptActive = true;
                prompt.authenticate(new BiometricPrompt.CryptoObject(cipher), new CancellationSignal(),
                        getMainExecutor(), new BiometricPrompt.AuthenticationCallback() {
                            @Override
                            public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult res) {
                                biometricPromptActive = false;
                                byte[] raw = null;
                                try {
                                    raw = res.getCryptoObject().getCipher().doFinal(ct);
                                    nativeVaultBioResult(2, raw, "");
                                } catch (Exception e) {
                                    nativeVaultBioResult(3, null, "Unlock with vault password");
                                } finally {
                                    if (raw != null) Arrays.fill(raw, (byte) 0);
                                }
                            }
                            @Override
                            public void onAuthenticationError(int code, CharSequence err) {
                                biometricPromptActive = false;
                                if (code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED
                                        || code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED) {
                                    nativeVaultBioResult(0, null, "");
                                } else {
                                    nativeVaultBioResult(3, null, err != null ? err.toString() : "");
                                }
                            }
                        });
            } catch (KeyPermanentlyInvalidatedException e) {
                biometricPromptActive = false;
                clearVaultBiometric();
                nativeVaultBioResult(3, null, "Biometrics changed — enter vault password");
            } catch (Exception e) {
                biometricPromptActive = false;
                nativeVaultBioResult(3, null, "");
            }
        });
    }

    /** Decode a 16:9 center-cropped square RGBA thumbnail directly from VaultDataSource (zero temp files). */
    public byte[] onVaultThumbFromStream(long handle, int size) {
        if (handle <= 0 || size <= 0) return null;
        MediaMetadataRetriever mmr = new MediaMetadataRetriever();
        VaultDataSource ds = new VaultDataSource(handle);
        Bitmap src = null, dst = null;
        try {
            mmr.setDataSource(ds);
            src = mmr.getFrameAtTime(1_000_000);
            if (src == null) src = mmr.getFrameAtTime(-1);
            if (src == null) return null;
            dst = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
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
            c.drawBitmap(src, srcRect, new Rect(0, 0, size, size), new Paint(Paint.FILTER_BITMAP_FLAG));
            ByteBuffer buf = ByteBuffer.allocate(size * size * 4);
            dst.copyPixelsToBuffer(buf);
            return buf.array();
        } catch (Exception | OutOfMemoryError e) {
            return null;
        } finally {
            try { mmr.release(); } catch (Exception ignored) {}
            ds.close();
            if (src != null) src.recycle();
            if (dst != null) dst.recycle();
        }
    }

    /** Probe [durationMs, width, height] from an encrypted Vault video stream. */
    public long[] onVaultVideoInfo(long handle) {
        if (handle <= 0) return new long[] {0, 0, 0};
        MediaMetadataRetriever mmr = new MediaMetadataRetriever();
        VaultDataSource ds = new VaultDataSource(handle);
        try {
            mmr.setDataSource(ds);
            long dur = 0, w = 0, h = 0;
            String s = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
            if (s != null) dur = Long.parseLong(s);
            s = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH);
            if (s != null) w = Long.parseLong(s);
            s = mmr.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT);
            if (s != null) h = Long.parseLong(s);
            return new long[] {dur, w, h};
        } catch (Exception e) {
            return new long[] {0, 0, 0};
        } finally {
            try { mmr.release(); } catch (Exception ignored) {}
            ds.close();
        }
    }

    public boolean onDeleteLocalVideo(String path) {
        if (path == null || path.isEmpty()) return false;
        boolean ok = false;
        File f = new File(path);
        if (f.exists()) ok = f.delete();
        try {
            getContentResolver().delete(MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
                    MediaStore.MediaColumns.DATA + "=?", new String[] { path });
        } catch (RuntimeException ignored) {}
        MediaScannerConnection.scanFile(this, new String[] { path }, null, null);
        return ok;
    }

    public void onScanFile(String path) {
        if (path != null && !path.isEmpty()) {
            MediaScannerConnection.scanFile(this, new String[] { path }, null, null);
        }
    }

    // --- Pure Dark Holo Dialog Builder (sharp 2dp corners, #33B5E5 accent bar, flat Holo buttons) ---

    private int dp(float v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    private android.graphics.drawable.Drawable holoInputBg(boolean focused) {
        GradientDrawable fill = new GradientDrawable();
        fill.setColor(0xFF121212);
        fill.setCornerRadius(dp(2));
        GradientDrawable line = new GradientDrawable();
        line.setColor(focused ? 0xFF33B5E5 : 0xFF4A4A4A);
        LayerDrawable ld = new LayerDrawable(new android.graphics.drawable.Drawable[] { fill, line });
        ld.setLayerInset(1, 0, dp(42), 0, 0);
        return ld;
    }

    private EditText makeHoloPwdField(String hint) {
        EditText et = new EditText(this);
        et.setHint(hint);
        et.setHintTextColor(0xFF8A8A8A);
        et.setTextColor(0xFFFFFFFF);
        et.setTextSize(15f);
        et.setSingleLine(true);
        et.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        et.setTypeface(Typeface.SANS_SERIF);
        et.setBackground(holoInputBg(false));
        et.setPadding(dp(12), dp(10), dp(12), dp(10));
        et.setMinimumHeight(dp(44));
        et.setOnFocusChangeListener((v, hasFocus) -> et.setBackground(holoInputBg(hasFocus)));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(44));
        lp.topMargin = dp(10);
        et.setLayoutParams(lp);
        return et;
    }

    private TextView makeErrorView(String initial) {
        TextView tv = new TextView(this);
        tv.setTextColor(0xFFFF6B6B);
        tv.setTextSize(13f);
        tv.setTypeface(Typeface.SANS_SERIF, Typeface.BOLD);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = dp(8);
        tv.setLayoutParams(lp);
        if (initial != null && !initial.isEmpty()) {
            tv.setText(initial);
            tv.setVisibility(View.VISIBLE);
        } else {
            tv.setVisibility(View.GONE);
        }
        return tv;
    }

    private TextView makeHoloFooterBtn(String label, int color, View.OnClickListener onClick) {
        TextView btn = new TextView(this);
        btn.setText(label);
        btn.setTextColor(color);
        btn.setTextSize(13.5f);
        btn.setLetterSpacing(0.06f);
        btn.setTypeface(Typeface.SANS_SERIF, Typeface.BOLD);
        btn.setGravity(Gravity.CENTER);
        btn.setClickable(true);
        btn.setFocusable(true);
        btn.setOnClickListener(onClick);
        btn.setLayoutParams(new LinearLayout.LayoutParams(0, dp(48), 1f));
        return btn;
    }

    private View makeDivider(int widthPx, int heightPx, int color) {
        View v = new View(this);
        v.setBackgroundColor(color);
        v.setLayoutParams(new LinearLayout.LayoutParams(widthPx, heightPx));
        return v;
    }

    private Dialog showHoloDialog(
            String title,
            int accentColor,
            View headerRight,
            View bodyView,
            String cancelLabel,
            String okLabel,
            Runnable onOk,
            boolean withKeyboard) {
        Dialog dlg = new Dialog(this);
        dlg.requestWindowFeature(Window.FEATURE_NO_TITLE);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(0xFF1E1E1E);
        bg.setCornerRadius(dp(2));
        bg.setStroke(dp(1), 0xFF3A3A3A);
        root.setBackground(bg);

        // Header row: uppercase Holo Blue title + optional SHOW/HIDE toggle
        LinearLayout hdr = new LinearLayout(this);
        hdr.setOrientation(LinearLayout.HORIZONTAL);
        hdr.setGravity(Gravity.CENTER_VERTICAL);
        hdr.setPadding(dp(18), dp(14), dp(14), dp(12));

        TextView titleTv = new TextView(this);
        titleTv.setText(title);
        titleTv.setTextColor(accentColor);
        titleTv.setTextSize(14f);
        titleTv.setLetterSpacing(0.06f);
        titleTv.setTypeface(Typeface.SANS_SERIF, Typeface.BOLD);
        titleTv.setLayoutParams(new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
        hdr.addView(titleTv);
        if (headerRight != null) hdr.addView(headerRight);
        root.addView(hdr);

        // 2dp Holo Blue rule under header
        root.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(2), accentColor));

        // Scrollable body (so landscape + keyboard NEVER clips any field or error)
        ScrollView sv = new ScrollView(this);
        sv.addView(bodyView);
        root.addView(sv, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

        // Flat Holo button bar
        if (cancelLabel != null || okLabel != null) {
            root.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF3A3A3A));
            LinearLayout bar = new LinearLayout(this);
            bar.setOrientation(LinearLayout.HORIZONTAL);
            if (cancelLabel != null) {
                bar.addView(makeHoloFooterBtn(cancelLabel, 0xFFFFFFFF, v -> dlg.dismiss()));
            }
            if (cancelLabel != null && okLabel != null) {
                bar.addView(makeDivider(dp(1), dp(48), 0xFF3A3A3A));
            }
            if (okLabel != null) {
                bar.addView(makeHoloFooterBtn(okLabel, accentColor, v -> {
                    if (onOk != null) onOk.run();
                }));
            }
            root.addView(bar);
        }

        dlg.setContentView(root);
        Window win = dlg.getWindow();
        if (win != null) {
            win.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
            if (vaultSecureActive) {
                win.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
            int screenW = getResources().getDisplayMetrics().widthPixels;
            int targetW = Math.min(screenW - dp(32), dp(380));
            win.setLayout(targetW, ViewGroup.LayoutParams.WRAP_CONTENT);
            win.setDimAmount(0.72f);
            if (withKeyboard) {
                WindowManager.LayoutParams wlp = win.getAttributes();
                wlp.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
                wlp.y = dp(52);
                win.setAttributes(wlp);
                win.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE
                        | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
            }
        }
        dlg.show();
        return dlg;
    }

    private TextView makeShowToggle(EditText... fields) {
        TextView tv = new TextView(this);
        tv.setText("SHOW");
        tv.setTextColor(0xFF9E9E9E);
        tv.setTextSize(11.5f);
        tv.setLetterSpacing(0.06f);
        tv.setTypeface(Typeface.SANS_SERIF, Typeface.BOLD);
        tv.setPadding(dp(10), dp(4), dp(4), dp(4));
        final boolean[] shown = { false };
        tv.setOnClickListener(v -> {
            shown[0] = !shown[0];
            tv.setText(shown[0] ? "HIDE" : "SHOW");
            tv.setTextColor(shown[0] ? 0xFF33B5E5 : 0xFF9E9E9E);
            int t = shown[0]
                    ? (InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD)
                    : (InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
            for (EditText f : fields) {
                f.setInputType(t);
                f.setTypeface(Typeface.SANS_SERIF);
                f.setSelection(f.getText().length());
            }
        });
        return tv;
    }

    public void onPromptVaultSetup(String errorMsg) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setPadding(dp(18), dp(14), dp(18), dp(16));

            TextView sub = new TextView(this);
            sub.setText("Shared encrypted vault across Holo Files, Gallery & Video");
            sub.setTextColor(0xFF9E9E9E);
            sub.setTextSize(12.5f);
            box.addView(sub);

            EditText p1 = makeHoloPwdField("Vault password (min 4 chars)");
            EditText p2 = makeHoloPwdField("Confirm password");
            TextView err = makeErrorView(errorMsg);
            box.addView(p1);
            box.addView(p2);
            box.addView(err);

            final Dialog[] ref = new Dialog[1];
            ref[0] = showHoloDialog(
                    "CREATE PRIVATE VAULT",
                    0xFF33B5E5,
                    makeShowToggle(p1, p2),
                    box,
                    "CANCEL",
                    "CREATE",
                    () -> {
                        String a = p1.getText().toString();
                        String b = p2.getText().toString();
                        if (a.length() < 4) {
                            err.setText("Password must be at least 4 characters");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (!a.equals(b)) {
                            err.setText("Passwords do not match");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (ref[0] != null) ref[0].dismiss();
                        nativeVaultSubmit(1, a, "");
                    },
                    true);
            p1.requestFocus();
        });
    }

    public void onPromptVaultUnlock(boolean hasBio, String errorMsg) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setPadding(dp(18), dp(14), dp(18), dp(16));

            TextView sub = new TextView(this);
            sub.setText("Enter your shared vault password");
            sub.setTextColor(0xFF9E9E9E);
            sub.setTextSize(12.5f);
            box.addView(sub);

            EditText p1 = makeHoloPwdField("Vault password");
            TextView err = makeErrorView(errorMsg);
            box.addView(p1);
            box.addView(err);

            final Dialog[] ref = new Dialog[1];
            if (hasBio) {
                TextView bioBtn = new TextView(this);
                bioBtn.setText("UNLOCK WITH FINGERPRINT");
                bioBtn.setTextColor(0xFF33B5E5);
                bioBtn.setTextSize(12.5f);
                bioBtn.setLetterSpacing(0.06f);
                bioBtn.setTypeface(Typeface.SANS_SERIF, Typeface.BOLD);
                bioBtn.setGravity(Gravity.CENTER);
                GradientDrawable bioBg = new GradientDrawable();
                bioBg.setColor(0x2433B5E5);
                bioBg.setCornerRadius(dp(2));
                bioBg.setStroke(dp(1), 0xFF33B5E5);
                bioBtn.setBackground(bioBg);
                LinearLayout.LayoutParams blp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, dp(40));
                blp.topMargin = dp(14);
                bioBtn.setLayoutParams(blp);
                bioBtn.setOnClickListener(v -> {
                    if (ref[0] != null) ref[0].dismiss();
                    onUnlockVaultBiometric();
                });
                box.addView(bioBtn);
            }

            ref[0] = showHoloDialog(
                    "UNLOCK PRIVATE VAULT",
                    0xFF33B5E5,
                    makeShowToggle(p1),
                    box,
                    "CANCEL",
                    "UNLOCK",
                    () -> {
                        String a = p1.getText().toString();
                        if (a.isEmpty()) {
                            err.setText("Enter your vault password");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (ref[0] != null) ref[0].dismiss();
                        nativeVaultSubmit(2, a, "");
                    },
                    true);
            p1.requestFocus();
        });
    }

    public void onPromptVaultChangePwd(String errorMsg) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setPadding(dp(18), dp(14), dp(18), dp(16));

            EditText oldP = makeHoloPwdField("Current password");
            EditText newP = makeHoloPwdField("New password (min 4 chars)");
            EditText cfmP = makeHoloPwdField("Confirm new password");
            TextView err = makeErrorView(errorMsg);
            box.addView(oldP);
            box.addView(newP);
            box.addView(cfmP);
            box.addView(err);

            final Dialog[] ref = new Dialog[1];
            ref[0] = showHoloDialog(
                    "CHANGE VAULT PASSWORD",
                    0xFF33B5E5,
                    makeShowToggle(oldP, newP, cfmP),
                    box,
                    "CANCEL",
                    "UPDATE",
                    () -> {
                        String o = oldP.getText().toString();
                        String n = newP.getText().toString();
                        String c = cfmP.getText().toString();
                        if (o.isEmpty()) {
                            err.setText("Enter your current password");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (n.length() < 4) {
                            err.setText("New password must be at least 4 characters");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (!n.equals(c)) {
                            err.setText("New passwords do not match");
                            err.setVisibility(View.VISIBLE);
                            return;
                        }
                        if (ref[0] != null) ref[0].dismiss();
                        nativeVaultSubmit(3, o, n);
                    },
                    true);
            oldP.requestFocus();
        });
    }

    public void onPromptCreatePlaylist() {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setPadding(dp(18), dp(14), dp(18), dp(18));

            EditText nameEt = new EditText(this);
            nameEt.setHint("Playlist name (e.g. Favorites, Anime)");
            nameEt.setHintTextColor(0xFF8A8A8A);
            nameEt.setTextColor(0xFFFFFFFF);
            nameEt.setTextSize(15f);
            nameEt.setSingleLine(true);
            nameEt.setBackground(holoInputBg(true));
            nameEt.setPadding(dp(12), dp(10), dp(12), dp(10));
            nameEt.setMinimumHeight(dp(44));
            box.addView(nameEt);

            final Dialog[] ref = new Dialog[1];
            ref[0] = showHoloDialog(
                    "NEW PLAYLIST",
                    0xFF33B5E5,
                    null,
                    box,
                    "CANCEL",
                    "CREATE",
                    () -> {
                        String n = nameEt.getText().toString().trim();
                        if (n.isEmpty()) return;
                        if (ref[0] != null) ref[0].dismiss();
                        nativeCreatePlaylist(n);
                    },
                    true);
            nameEt.requestFocus();
        });
    }

    public void onPromptVideoMenu(String packedPlaylists, String key, String title, String path, String uri, boolean isUrl) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            final Dialog[] ref = new Dialog[1];

            List<String[]> playlists = new ArrayList<>();
            if (packedPlaylists != null && !packedPlaylists.isEmpty()) {
                for (String line : packedPlaylists.split("\n")) {
                    int tab = line.indexOf('\t');
                    if (tab > 0) {
                        playlists.add(new String[] { line.substring(0, tab), line.substring(tab + 1) });
                    }
                }
            }

            // Action 1: Add to Playlist
            TextView addPl = new TextView(this);
            addPl.setText("Add to Playlist...");
            addPl.setTextColor(0xFF33B5E5);
            addPl.setTextSize(15f);
            addPl.setPadding(dp(18), dp(14), dp(18), dp(14));
            addPl.setOnClickListener(v -> {
                if (ref[0] != null) ref[0].dismiss();
                showAddToPlaylistDialog(playlists, key, title, path, uri, isUrl);
            });
            box.addView(addPl);

            // Action 2: Play Next in Queue
            box.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF2E2E2E));
            TextView playNext = new TextView(this);
            playNext.setText("Play Next in Queue");
            playNext.setTextColor(0xFFFFFFFF);
            playNext.setTextSize(15f);
            playNext.setPadding(dp(18), dp(14), dp(18), dp(14));
            playNext.setOnClickListener(v -> {
                if (ref[0] != null) ref[0].dismiss();
                nativeQueuePlayNext(key, title, path, uri, isUrl);
            });
            box.addView(playNext);

            // Action 3: Lock in Private Vault (local files only)
            if (!isUrl && path != null && !path.isEmpty()) {
                box.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF2E2E2E));
                TextView lockRow = new TextView(this);
                lockRow.setText("Move to Private Vault");
                lockRow.setTextColor(0xFFFFBB33);
                lockRow.setTextSize(15f);
                lockRow.setPadding(dp(18), dp(14), dp(18), dp(14));
                lockRow.setOnClickListener(v -> {
                    if (ref[0] != null) ref[0].dismiss();
                    onPromptLockLocalVideo(path, title);
                });
                box.addView(lockRow);
            }

            ref[0] = showHoloDialog(
                    title != null ? title.toUpperCase() : "VIDEO OPTIONS",
                    0xFF33B5E5,
                    null,
                    box,
                    "CANCEL",
                    null,
                    null,
                    false);
        });
    }

    private void showAddToPlaylistDialog(List<String[]> playlists, String key, String title, String path, String uri, boolean isUrl) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        final Dialog[] ref = new Dialog[1];

        for (int i = 0; i < playlists.size(); i++) {
            final String plId = playlists.get(i)[0];
            final String plName = playlists.get(i)[1];
            if (i > 0) box.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF2E2E2E));
            TextView row = new TextView(this);
            row.setText(plName);
            row.setTextColor(0xFFFFFFFF);
            row.setTextSize(15f);
            row.setPadding(dp(18), dp(14), dp(18), dp(14));
            row.setOnClickListener(v -> {
                if (ref[0] != null) ref[0].dismiss();
                nativeAddToPlaylist(plId, "", key, title, path, uri, isUrl);
            });
            box.addView(row);
        }

        if (!playlists.isEmpty()) {
            box.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF2E2E2E));
        }
        LinearLayout newBox = new LinearLayout(this);
        newBox.setOrientation(LinearLayout.VERTICAL);
        newBox.setPadding(dp(18), dp(12), dp(18), dp(14));
        EditText newNameEt = new EditText(this);
        newNameEt.setHint("Or create new playlist...");
        newNameEt.setHintTextColor(0xFF8A8A8A);
        newNameEt.setTextColor(0xFFFFFFFF);
        newNameEt.setTextSize(14.5f);
        newNameEt.setSingleLine(true);
        newNameEt.setBackground(holoInputBg(false));
        newNameEt.setPadding(dp(10), dp(8), dp(10), dp(8));
        newNameEt.setMinimumHeight(dp(42));
        newBox.addView(newNameEt);
        box.addView(newBox);

        ref[0] = showHoloDialog(
                "ADD TO PLAYLIST",
                0xFF33B5E5,
                null,
                box,
                "CANCEL",
                "CREATE & ADD",
                () -> {
                    String nn = newNameEt.getText().toString().trim();
                    if (nn.isEmpty()) return;
                    if (ref[0] != null) ref[0].dismiss();
                    nativeAddToPlaylist("", nn, key, title, path, uri, isUrl);
                },
                playlists.isEmpty());
    }

    public void onPromptLockLocalVideo(String path, String title) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);
            box.setPadding(dp(18), dp(16), dp(18), dp(18));
            TextView msg = new TextView(this);
            msg.setText("Encrypt \"" + title + "\" into Private Vault and remove it from public storage?");
            msg.setTextColor(0xFFE0E0E0);
            msg.setTextSize(14f);
            box.addView(msg);

            final Dialog[] ref = new Dialog[1];
            ref[0] = showHoloDialog(
                    "MOVE TO PRIVATE VAULT",
                    0xFF33B5E5,
                    null,
                    box,
                    "CANCEL",
                    "LOCK IN VAULT",
                    () -> {
                        if (ref[0] != null) ref[0].dismiss();
                        nativeVaultAction(1, path, title);
                    },
                    false);
        });
    }

    public void onPromptVaultItemActions(String id, String title) {
        main.post(() -> {
            LinearLayout box = new LinearLayout(this);
            box.setOrientation(LinearLayout.VERTICAL);

            final Dialog[] ref = new Dialog[1];
            String[] labels = { "Play", "Restore to Device", "Delete Forever" };
            int[] colors = { 0xFFFFFFFF, 0xFF33B5E5, 0xFFFF6B6B };
            for (int i = 0; i < labels.length; i++) {
                final int idx = i;
                if (i > 0) box.addView(makeDivider(ViewGroup.LayoutParams.MATCH_PARENT, dp(1), 0xFF2E2E2E));
                TextView row = new TextView(this);
                row.setText(labels[i]);
                row.setTextColor(colors[i]);
                row.setTextSize(15f);
                row.setPadding(dp(18), dp(14), dp(18), dp(14));
                row.setOnClickListener(v -> {
                    if (ref[0] != null) ref[0].dismiss();
                    if (idx == 0) {
                        nativeVaultAction(2, id, title);
                    } else if (idx == 1) {
                        nativeVaultAction(3, id, title);
                    } else {
                        LinearLayout cbox = new LinearLayout(this);
                        cbox.setOrientation(LinearLayout.VERTICAL);
                        cbox.setPadding(dp(18), dp(16), dp(18), dp(18));
                        TextView cm = new TextView(this);
                        cm.setText("Permanently delete \"" + title + "\" from Private Vault? This cannot be undone.");
                        cm.setTextColor(0xFFE0E0E0);
                        cm.setTextSize(14f);
                        cbox.addView(cm);
                        final Dialog[] cref = new Dialog[1];
                        cref[0] = showHoloDialog(
                                "DELETE FOREVER",
                                0xFFFF6B6B,
                                null,
                                cbox,
                                "CANCEL",
                                "DELETE",
                                () -> {
                                    if (cref[0] != null) cref[0].dismiss();
                                    nativeVaultAction(4, id, title);
                                },
                                false);
                    }
                });
                box.addView(row);
            }

            ref[0] = showHoloDialog(
                    title.toUpperCase(),
                    0xFF33B5E5,
                    null,
                    box,
                    "CANCEL",
                    null,
                    null,
                    false);
        });
    }

    public void onCheckForUpdates() {
        main.post(() -> Updater.onTap(this, (sub, badge, toast) -> nativeUpdateStatus(sub, badge, toast)));
    }

    // --- Native methods ---
    public static native void nativeUpdateStatus(String subtitle, String badge, String toast);
    public static native void nativeInit(MainActivity activity, String dataDir, float density);
    public static native void nativeSurfaceReady(Surface surface);
    public static native void nativeSurfaceDestroyed();
    public static native void nativeInsets(float top, float bottom);
    public static native void nativeTouch(int kind, float x, float y);
    public static native void nativePinch(int phase, float scale, float midX, float midY);
    public static native void nativeBack();
    public static native void nativeAppResume();
    public static native void nativeAppBackground();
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
    public static native void nativePlaybackCompleted();
    public static native void nativeCreatePlaylist(String name);
    public static native void nativeAddToPlaylist(String plId, String newName, String key, String title, String path, String uri, boolean isUrl);
    public static native void nativeQueuePlayNext(String key, String title, String path, String uri, boolean isUrl);
    public static native void nativeVaultBioResult(int kind, byte[] key32, String msg);
    public static native void nativeVaultSubmit(int kind, String a, String b);
    public static native void nativeVaultAction(int kind, String a, String b);
    public static native long nativeVaultStreamSize(long handle);
    public static native int nativeVaultStreamReadAt(long handle, long pos, byte[] buf, int offset, int size);
    public static native long nativeVaultStreamClone(long handle);
    public static native void nativeVaultStreamClose(long handle);
    public static native boolean nativeAv1Open(int width, int height);
    public static native int nativeAv1Feed(ByteBuffer directBuf, int len, long ptsUs);
    public static native int nativeAv1Drain();
    public static native long nativeAv1PeekPts(int timeoutMs);
    public static native boolean nativeAv1Present();
    public static native void nativeAv1Flush();
    public static native void nativeAv1Close();
}
