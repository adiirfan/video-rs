-keep class dev.videors.app.MainActivity {
    public void onVideoTextureReady(int);
    public boolean updateVideoTexture(float[]);
    public void onPlayMedia(java.lang.String, long);
    public void onPausePlayer();
    public void onResumePlayer();
    public void onStopPlayer();
    public void onSeekTo(long);
    public void onSetSpeed(float);
    public void onSelectAudioTrack(int);
    public void onSetBrightness(float);
    public void onSetVolume(float);
    public void onToggleRotate();
    public void onEnterPip();
    public void onRefreshLocal();
    public void onRequestThumb(java.lang.String, int);
    public void onPromptAddSmb();
    public void onPromptOpenUrl();
    public void onPickExternalSubtitle();
    public void onRequestStoragePermission();
    public void finishActivity();
    public static native *;
}
