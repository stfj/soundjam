package dev.applemusicrust;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.AudioAttributes;
import android.media.AudioDeviceCallback;
import android.media.AudioDeviceInfo;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.os.Process;
import android.util.Log;

import java.io.File;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Foreground media playback service owning the Android MediaSession,
 * notification controls, audio focus, becoming-noisy handling, and wake lock.
 */
public class PlaybackService extends Service {
    private static final String TAG = "AppleMusicRust";
    private static final String CHANNEL = "playback";
    private static final int NOTIFICATION_ID = 1;

    private static final int CMD_PLAY = 1;
    private static final int CMD_PAUSE = 2;
    private static final int CMD_TOGGLE_PLAY = 3;
    private static final int CMD_NEXT = 4;
    private static final int CMD_PREVIOUS = 5;
    private static final int CMD_STOP = 6;

    private static final String ACTION_PREV = "dev.applemusicrust.action.PREV";
    private static final String ACTION_TOGGLE = "dev.applemusicrust.action.TOGGLE";
    private static final String ACTION_NEXT = "dev.applemusicrust.action.NEXT";

    static {
        try {
            System.loadLibrary("apple_music");
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "Failed to load libapple_music.so in PlaybackService", e);
        }
    }

    private static native void nativeAttachService(PlaybackService service);
    private static native void nativeDetachService();
    private static native void nativeMediaCommand(int cmd);
    private static native void nativeSeekTo(long positionMs);
    private static native void nativeSetDuck(boolean ducked);
    private static native void nativeAudioRouteChanged();
    private static native void nativePauseNow();
    private static native void nativeShutdown();

    private MediaSession mediaSession;
    private AudioManager audioManager;
    private AudioFocusRequest focusRequest;
    private PowerManager.WakeLock wakeLock;
    private NotificationManager notificationManager;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService artworkExecutor = Executors.newSingleThreadExecutor();

    private String currentTitle = "Soundjam";
    private String currentArtist = "";
    private String currentAlbum = "";
    private String currentCoverUrl = "";
    private long currentDurationMs = 0;
    private Bitmap currentArtwork = null;
    private boolean currentPlaying = false;
    private boolean hasTrack = false;
    private boolean hasAudioFocus = false;
    private boolean resumeOnFocusGain = false;
    private boolean noisyReceiverRegistered = false;

    private final AudioManager.OnAudioFocusChangeListener focusChangeListener = focusChange -> {
        switch (focusChange) {
            case AudioManager.AUDIOFOCUS_LOSS:
                hasAudioFocus = false;
                resumeOnFocusGain = false;
                nativeSetDuck(false);
                if (currentPlaying) {
                    nativeMediaCommand(CMD_PAUSE);
                }
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT:
                hasAudioFocus = false;
                resumeOnFocusGain = currentPlaying;
                nativeSetDuck(false);
                if (currentPlaying) {
                    nativeMediaCommand(CMD_PAUSE);
                }
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK:
                nativeSetDuck(true);
                break;
            case AudioManager.AUDIOFOCUS_GAIN:
                hasAudioFocus = true;
                nativeSetDuck(false);
                if (resumeOnFocusGain) {
                    resumeOnFocusGain = false;
                    nativeMediaCommand(CMD_PLAY);
                }
                break;
            default:
                break;
        }
    };

    private final BroadcastReceiver noisyReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(intent.getAction())) {
                Log.i(TAG, "ACTION_AUDIO_BECOMING_NOISY: pausing playback");
                resumeOnFocusGain = false;
                // No fade: it would be heard from the loudspeaker.
                nativePauseNow();
                nativeMediaCommand(CMD_PAUSE);
            }
        }
    };

    private final AudioDeviceCallback audioDeviceCallback = new AudioDeviceCallback() {
        @Override
        public void onAudioDevicesAdded(AudioDeviceInfo[] addedDevices) {
            boolean sinkChanged = false;
            for (AudioDeviceInfo dev : addedDevices) {
                if (dev.isSink()) {
                    sinkChanged = true;
                    Log.i(TAG, "Audio sink added: type=" + dev.getType() + " name=" + dev.getProductName());
                }
            }
            if (sinkChanged) {
                try {
                    nativeAudioRouteChanged();
                } catch (UnsatisfiedLinkError ignored) {
                }
            }
        }

        @Override
        public void onAudioDevicesRemoved(AudioDeviceInfo[] removedDevices) {
            boolean sinkChanged = false;
            for (AudioDeviceInfo dev : removedDevices) {
                if (dev.isSink()) {
                    sinkChanged = true;
                    Log.i(TAG, "Audio sink removed: type=" + dev.getType() + " name=" + dev.getProductName());
                }
            }
            if (sinkChanged) {
                try {
                    nativeAudioRouteChanged();
                } catch (UnsatisfiedLinkError ignored) {
                }
            }
        }
    };

    @Override
    public void onCreate() {
        super.onCreate();
        notificationManager = getSystemService(NotificationManager.class);
        if (notificationManager != null && Build.VERSION.SDK_INT >= 26) {
            NotificationChannel channel = new NotificationChannel(
                    CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW);
            channel.setShowBadge(false);
            notificationManager.createNotificationChannel(channel);
        }

        audioManager = getSystemService(AudioManager.class);
        if (audioManager != null) {
            AudioAttributes attrs = new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build();
            if (Build.VERSION.SDK_INT >= 26) {
                focusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                        .setAudioAttributes(attrs)
                        .setAcceptsDelayedFocusGain(true)
                        .setOnAudioFocusChangeListener(focusChangeListener, mainHandler)
                        .build();
            }
            audioManager.registerAudioDeviceCallback(audioDeviceCallback, mainHandler);
        }

        PowerManager pm = getSystemService(PowerManager.class);
        if (pm != null) {
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "AppleMusicRust:Playback");
            wakeLock.setReferenceCounted(false);
        }

        mediaSession = new MediaSession(this, "AppleMusicRust");
        mediaSession.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                requestAudioFocus();
                nativeMediaCommand(CMD_PLAY);
            }

            @Override
            public void onPause() {
                resumeOnFocusGain = false;
                nativeMediaCommand(CMD_PAUSE);
            }

            @Override
            public void onSkipToNext() {
                nativeMediaCommand(CMD_NEXT);
            }

            @Override
            public void onSkipToPrevious() {
                nativeMediaCommand(CMD_PREVIOUS);
            }

            @Override
            public void onStop() {
                resumeOnFocusGain = false;
                abandonAudioFocus();
                nativeMediaCommand(CMD_STOP);
            }

            @Override
            public void onSeekTo(long pos) {
                nativeSeekTo(pos);
            }
        });
        mediaSession.setActive(true);

        IntentFilter noisyFilter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(noisyReceiver, noisyFilter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(noisyReceiver, noisyFilter);
        }
        noisyReceiverRegistered = true;

        try {
            nativeAttachService(this);
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "Native library not yet loaded on service create", e);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && intent.getAction() != null) {
            String action = intent.getAction();
            if (ACTION_PREV.equals(action)) {
                nativeMediaCommand(CMD_PREVIOUS);
            } else if (ACTION_TOGGLE.equals(action)) {
                nativeMediaCommand(CMD_TOGGLE_PLAY);
            } else if (ACTION_NEXT.equals(action)) {
                nativeMediaCommand(CMD_NEXT);
            }
        }

        Notification notification = buildNotification();
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
        return START_NOT_STICKY;
    }

    /** Called from Rust JNI when track metadata changes. */
    public void updateMetadata(String title, String artist, String album, String coverUrl, long durationMs) {
        mainHandler.post(() -> {
            hasTrack = true;
            currentTitle = (title != null && !title.isEmpty()) ? title : "Soundjam";
            currentArtist = artist != null ? artist : "";
            currentAlbum = album != null ? album : "";
            currentDurationMs = Math.max(0L, durationMs);
            String nextCover = coverUrl != null ? coverUrl : "";
            if (!nextCover.equals(currentCoverUrl)) {
                currentCoverUrl = nextCover;
                currentArtwork = null;
                if (!nextCover.isEmpty()) {
                    loadArtworkAsync(nextCover);
                }
            }
            pushMetadataToSession();
            updateNotification();
        });
    }

    /** Called from Rust JNI when playback state or timeline changes. */
    public void updatePlaybackState(boolean playing, long positionMs, long durationMs, float speed) {
        mainHandler.post(() -> {
            boolean playingChanged = (currentPlaying != playing);
            currentPlaying = playing;
            if (durationMs > 0) {
                currentDurationMs = durationMs;
            }
            if (playingChanged) {
                if (playing) {
                    requestAudioFocus();
                    acquireWakeLock();
                } else {
                    releaseWakeLock();
                }
            }

            long actions = PlaybackState.ACTION_PLAY
                    | PlaybackState.ACTION_PAUSE
                    | PlaybackState.ACTION_PLAY_PAUSE
                    | PlaybackState.ACTION_SKIP_TO_NEXT
                    | PlaybackState.ACTION_SKIP_TO_PREVIOUS
                    | PlaybackState.ACTION_SEEK_TO
                    | PlaybackState.ACTION_STOP;
            int state = playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED;
            float effectiveSpeed = playing ? (speed > 0f ? speed : 1.0f) : 0.0f;
            PlaybackState playbackState = new PlaybackState.Builder()
                    .setActions(actions)
                    .setState(state, Math.max(0L, positionMs), effectiveSpeed)
                    .build();
            if (mediaSession != null) {
                mediaSession.setPlaybackState(playbackState);
                mediaSession.setActive(true);
            }
            if (playingChanged) {
                updateNotification();
            }
        });
    }

    /** Called from Rust JNI when no track is active. */
    public void clearSession() {
        mainHandler.post(() -> {
            hasTrack = false;
            currentPlaying = false;
            currentTitle = "Soundjam";
            currentArtist = "";
            currentAlbum = "";
            currentCoverUrl = "";
            currentArtwork = null;
            currentDurationMs = 0;
            releaseWakeLock();
            abandonAudioFocus();
            if (mediaSession != null) {
                mediaSession.setPlaybackState(new PlaybackState.Builder()
                        .setState(PlaybackState.STATE_NONE, 0, 0f)
                        .build());
                mediaSession.setActive(false);
            }
            updateNotification();
        });
    }

    private void pushMetadataToSession() {
        if (mediaSession == null) {
            return;
        }
        MediaMetadata.Builder builder = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, currentTitle)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, currentArtist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, currentAlbum)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, currentDurationMs);
        if (currentArtwork != null) {
            builder.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, currentArtwork);
        }
        mediaSession.setMetadata(builder.build());
    }

    private void loadArtworkAsync(String coverUrl) {
        artworkExecutor.execute(() -> {
            Bitmap bmp = null;
            try {
                if (coverUrl.startsWith("file:")) {
                    String path = coverUrl.substring(5);
                    if (new File(path).isFile()) {
                        bmp = BitmapFactory.decodeFile(path);
                    }
                } else if (coverUrl.startsWith("http://") || coverUrl.startsWith("https://")) {
                    HttpURLConnection conn = (HttpURLConnection) new URL(coverUrl).openConnection();
                    conn.setConnectTimeout(5000);
                    conn.setReadTimeout(5000);
                    try (InputStream in = conn.getInputStream()) {
                        bmp = BitmapFactory.decodeStream(in);
                    } finally {
                        conn.disconnect();
                    }
                }
            } catch (Exception e) {
                Log.d(TAG, "Failed to load notification artwork", e);
            }
            if (bmp != null) {
                final Bitmap loaded = bmp;
                mainHandler.post(() -> {
                    if (coverUrl.equals(currentCoverUrl)) {
                        currentArtwork = loaded;
                        pushMetadataToSession();
                        updateNotification();
                    }
                });
            }
        });
    }

    private Notification buildNotification() {
        Intent open = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent contentIntent = PendingIntent.getActivity(
                this, 0, open, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        Notification.Builder builder = Build.VERSION.SDK_INT >= 26
                ? new Notification.Builder(this, CHANNEL)
                : new Notification.Builder(this);

        builder.setSmallIcon(android.R.drawable.ic_media_play)
                .setContentTitle(currentTitle)
                .setContentText(currentArtist)
                .setSubText(currentAlbum)
                .setContentIntent(contentIntent)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setOngoing(currentPlaying);

        if (currentArtwork != null) {
            builder.setLargeIcon(currentArtwork);
        }

        if (hasTrack) {
            PendingIntent prevPi = serviceActionIntent(ACTION_PREV, 1);
            PendingIntent togglePi = serviceActionIntent(ACTION_TOGGLE, 2);
            PendingIntent nextPi = serviceActionIntent(ACTION_NEXT, 3);

            int toggleIcon = currentPlaying
                    ? android.R.drawable.ic_media_pause
                    : android.R.drawable.ic_media_play;
            String toggleLabel = currentPlaying ? "Pause" : "Play";

            builder.addAction(new Notification.Action.Builder(
                    android.R.drawable.ic_media_previous, "Previous", prevPi).build());
            builder.addAction(new Notification.Action.Builder(
                    toggleIcon, toggleLabel, togglePi).build());
            builder.addAction(new Notification.Action.Builder(
                    android.R.drawable.ic_media_next, "Next", nextPi).build());
        }

        if (mediaSession != null) {
            Notification.MediaStyle style = new Notification.MediaStyle()
                    .setMediaSession(mediaSession.getSessionToken());
            if (hasTrack) {
                style.setShowActionsInCompactView(0, 1, 2);
            }
            builder.setStyle(style);
        }

        return builder.build();
    }

    private PendingIntent serviceActionIntent(String action, int requestCode) {
        Intent intent = new Intent(this, PlaybackService.class).setAction(action);
        return PendingIntent.getService(
                this, requestCode, intent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private void updateNotification() {
        if (notificationManager != null) {
            notificationManager.notify(NOTIFICATION_ID, buildNotification());
        }
    }

    private void requestAudioFocus() {
        if (audioManager == null || hasAudioFocus) {
            return;
        }
        int result;
        if (Build.VERSION.SDK_INT >= 26 && focusRequest != null) {
            result = audioManager.requestAudioFocus(focusRequest);
        } else {
            result = audioManager.requestAudioFocus(
                    focusChangeListener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN);
        }
        hasAudioFocus = (result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED);
    }

    private void abandonAudioFocus() {
        if (audioManager == null || !hasAudioFocus) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 26 && focusRequest != null) {
            audioManager.abandonAudioFocusRequest(focusRequest);
        } else {
            audioManager.abandonAudioFocus(focusChangeListener);
        }
        hasAudioFocus = false;
    }

    private void acquireWakeLock() {
        if (wakeLock != null && !wakeLock.isHeld()) {
            wakeLock.acquire(10 * 60 * 60 * 1000L);
        }
    }

    private void releaseWakeLock() {
        if (wakeLock != null && wakeLock.isHeld()) {
            wakeLock.release();
        }
    }

    /** Swiped away from the recent apps: shut down the engine and service. */
    @Override
    public void onTaskRemoved(Intent rootIntent) {
        try {
            nativeShutdown();
        } catch (UnsatisfiedLinkError e) {
            Log.d(TAG, "Native library not loaded on task removal", e);
        }
        stopSelf();
        // Android may keep the process, and with it an engine that is shut
        // down: the app opened again has to start from a new one.
        Process.killProcess(Process.myPid());
    }

    @Override
    public void onDestroy() {
        try {
            nativeDetachService();
        } catch (UnsatisfiedLinkError ignored) {
        }
        if (noisyReceiverRegistered) {
            unregisterReceiver(noisyReceiver);
            noisyReceiverRegistered = false;
        }
        if (audioManager != null) {
            audioManager.unregisterAudioDeviceCallback(audioDeviceCallback);
        }
        abandonAudioFocus();
        releaseWakeLock();
        if (mediaSession != null) {
            mediaSession.setActive(false);
            mediaSession.release();
            mediaSession = null;
        }
        artworkExecutor.shutdownNow();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
