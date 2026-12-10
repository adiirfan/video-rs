//! Android JNI entry point & dedicated OpenGL ES 3.0 render thread for `video-rs` (Holo Video).
//! Zero-copy hardware video (`SurfaceTexture` -> `GL_TEXTURE_EXTERNAL_OES`) composited with
//! pure-Rust anime ASS typesetting (`draw_ass.rs`) and single-draw-call Dark Holo UI (`draw_ui.rs`).
#![cfg(target_os = "android")]

use holo_av1 as av1_dec;
use holo_media::ass_render as draw_ass;
mod draw_ui;
mod vault_bridge;

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use jni::objects::{Global, JByteArray, JByteBuffer, JClass, JFloatArray, JObject, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong, jobject};
use jni::{EnvUnowned, JavaVM, jni_sig, jni_str};
use video_core::ass::SubtitleDoc;
use video_core::hls::{self, HlsVariant};
use video_core::mkv::{self, MkvMetadata};
use video_core::model::{LocalStore, PlaylistEntry, SmbServer, SmoothMode, UpscalerMode, VideoItem};
use video_core::smb;
use video_core::ui::{AppCmd, AppState, AudioTrackEntry, BrowserTab, Screen, SubTrackEntry};
use video_draw::batch::Batch;
use video_platform::anime4k::{Anime4k, Source};
use video_platform::gl_surface::GlSurface;
use video_platform::render::{Renderer, RendererConfig};
use video_platform::smooth::Smooth;
use video_platform::spatial::{Spatial, SpatialKind};
use video_platform::video_pass::VideoPass;
use ndk_sys::ANativeWindow;

use crate::av1_dec::{Av1Decoder, Av1Frame};
use crate::draw_ass::AssCompositor;
use crate::draw_ui::{THUMB_PX, compute_video_rect, draw_ui};
use crate::vault_bridge::{VAULT_THUMB_PREFIX, VaultEvent, VaultReq};

enum Msg {
    Init {
        data_dir: PathBuf,
        density: f32,
        activity: Global<JObject<'static>>,
    },
    SurfaceReady(usize),
    SurfaceDestroyed,
    Insets {
        top: f32,
        bottom: f32,
    },
    Touch {
        kind: i32,
        x: f32,
        y: f32,
    },
    Pinch {
        phase: i32,
        scale: f32,
        mid_x: f32,
        mid_y: f32,
    },
    Back,
    VideoFrameReady,
    Av1Mode(bool),
    Av1FrameReady,
    PlaybackState {
        playing: bool,
        buffering: bool,
        pos_ms: i64,
        dur_ms: i64,
        vid_w: u32,
        vid_h: u32,
    },
    PlaybackCompleted,
    UpdateStatus {
        subtitle: String,
        badge: String,
        toast: String,
    },
    PlaylistCreate(String),
    PlaylistAdd {
        pl_id: String,
        new_name: String,
        entry: PlaylistEntry,
    },
    QueuePlayNext(PlaylistEntry),
    AudioTracks(Vec<AudioTrackEntry>, i32),
    LocalVideos {
        has_perm: bool,
        items: Vec<VideoItem>,
    },
    ThumbLoaded {
        key: String,
        rgba: Vec<u8>,
    },
    SmbListed {
        path: String,
        result: Result<Vec<VideoItem>, String>,
    },
    MkvProbed {
        playing_key: String,
        meta: MkvMetadata,
        sidecar: Option<(String, String)>,
        smb_server: Option<SmbServer>,
        file_path: String,
    },
    SubLoaded {
        playing_key: String,
        doc: SubtitleDoc,
        label: String,
    },
    HlsResolved {
        playing_key: String,
        play_url: String,
        resume_ms: i64,
        is_live: bool,
        is_fmp4: bool,
        duration_ms: i64,
        variants: Vec<HlsVariant>,
    },
    ExternalSubLoaded {
        name: String,
        text: String,
    },
    AddSmbServer(SmbServer),
    OpenNetworkUrl {
        title: String,
        url: String,
    },
    OpenExternalIntent {
        uri: String,
        path: String,
        title: String,
    },
    PipChanged(bool),
    PipAction(i32), // 0=toggle, -1=-10s, 1=+10s
    Toast(String),
    AppResume,
    AppBackground,
    VaultBioResult { kind: i32, key: Option<[u8; 32]>, msg: String },
    VaultSubmit { kind: i32, a: String, b: String },
    VaultAction { kind: i32, a: String, b: String },
    VaultEvt(VaultEvent),
}

struct Engine {
    queue: Arc<(Mutex<VecDeque<Msg>>, Condvar)>,
}

struct Av1Bridge {
    dec: Mutex<Option<Av1Decoder>>,
    /// Tight bounded decoded-frame FIFO (max 3 frames -> low RAM, zero drop decode-ahead).
    fifo: (Mutex<VecDeque<Av1Frame>>, Condvar),
    /// Single-slot mailbox handed to the GL render thread on presentation tick.
    pending_gl: Mutex<Option<Av1Frame>>,
    abort: std::sync::atomic::AtomicBool,
    hybrid_gpu: std::sync::atomic::AtomicBool,
    uhd_threads: std::sync::atomic::AtomicI32,
    uhd_delay: std::sync::atomic::AtomicI32,
}

static AV1: OnceLock<Av1Bridge> = OnceLock::new();

fn av1_bridge() -> &'static Av1Bridge {
    AV1.get_or_init(|| Av1Bridge {
        dec: Mutex::new(None),
        fifo: (Mutex::new(VecDeque::with_capacity(4)), Condvar::new()),
        pending_gl: Mutex::new(None),
        abort: std::sync::atomic::AtomicBool::new(false),
        hybrid_gpu: std::sync::atomic::AtomicBool::new(true),
        uhd_threads: std::sync::atomic::AtomicI32::new(7),
        uhd_delay: std::sync::atomic::AtomicI32::new(4),
    })
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn send(msg: Msg) {
    if let Some(eng) = ENGINE.get() {
        let (lock, cv) = &*eng.queue;
        lock.lock().unwrap().push_back(msg);
        cv.notify_one();
    }
}

fn ensure_engine(vm: JavaVM) {
    ENGINE.get_or_init(|| {
        let logger = android_logger::AndroidLogger::new(
            android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("videors"),
        );
        if log::set_logger(Box::leak(Box::new(logger))).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
        let queue = Arc::new((Mutex::new(VecDeque::<Msg>::new()), Condvar::new()));
        let q = queue.clone();
        let vm_bg = vm.clone();
        thread::Builder::new()
            .name("video-gl".into())
            .spawn(move || gl_thread(vm_bg, q))
            .expect("video-gl thread");
        Engine { queue }
    });
}

fn gl_thread(vm: JavaVM, queue: Arc<(Mutex<VecDeque<Msg>>, Condvar)>) {
    let mut data_dir = PathBuf::from("/data/local/tmp");
    let mut density = 3.0f32;
    let mut top_ins = 0.0f32;
    let mut bot_ins = 0.0f32;
    let mut activity: Option<Global<JObject<'static>>> = None;
    let vault_activity: Arc<Mutex<Option<Global<JObject<'static>>>>> = Arc::new(Mutex::new(None));
    let vault_tx = vault_bridge::spawn_vault_worker(vm.clone(), vault_activity.clone(), |ev| {
        send(Msg::VaultEvt(ev));
    });
    let mut pending_vault_import: Option<(String, String)> = None;
    let mut vault_thumb_keys: HashSet<String> = HashSet::new();
    let mut active_vault_play_handle: Option<i64> = None;

    let mut window: *mut ANativeWindow = std::ptr::null_mut();
    let mut gfx: Option<GlSurface> = None;
    let mut renderer: Option<Renderer> = None;
    let mut video_pass: Option<VideoPass> = None;
    let mut anime4k: Option<Anime4k> = None;
    let mut spatial: Option<Spatial> = None;
    let mut smooth: Option<Smooth> = None;
    let mut upscaler_failed = false;
    let mut smooth_failed = false;
    let mut smooth_moving = false;
    let start_time = Instant::now();
    let mut ass_comp = AssCompositor::new();
    let mut batch = Batch::new();

    let mut state = AppState::new(LocalStore::default());
    let mut st_matrix = [
        1.0f32, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let mut video_frame_pending = false;
    let mut video_tex_bound = false;
    let mut av1_mode = false;
    let mut av1_frame_pending = false;
    let mut screen = (1080u32, 2400u32);
    let mut dirty = false;

    let mut active_mkv_meta: Option<(MkvMetadata, Option<SmbServer>, String)> = None;
    let mut thumb_inflight: HashSet<String> = HashSet::new();
    let mut last_pos_save = Instant::now();
    let mut last_pos_anchor = Instant::now();
    let mut st_jarray: Option<Global<JFloatArray<'static>>> = None;

    loop {
        let (sw_pre, sh_pre) = (screen.0 as f32, screen.1 as f32);
        let fling_active = state.needs_scroll_frame(sw_pre, sh_pre, density, top_ins, bot_ins);
        let msgs: Vec<Msg> = {
            let (lock, cv) = &*queue;
            let mut q = lock.lock().unwrap();
            if q.is_empty() && !dirty && !video_frame_pending && !av1_frame_pending && !fling_active && !smooth_moving {
                // Strictly frame-driven when playing with OSD hidden: wake on SurfaceTexture
                // onFrameAvailable (1:1 with decoded frames) instead of spinning at 30 Hz.
                let wait_ms = if state.osd_visible
                    || state.toast.is_some()
                    || state.gesture_hud.is_some()
                    || state.speed_boosted
                {
                    200
                } else {
                    1000
                };
                q = cv.wait_timeout(q, Duration::from_millis(wait_ms)).unwrap().0;
            }
            q.drain(..).collect()
        };

        let now = Instant::now();
        let mut cmds: Vec<AppCmd> = Vec::new();

        for msg in msgs {
            match msg {
                Msg::Init { data_dir: dir, density: d, activity: act } => {
                    data_dir = dir;
                    density = d.max(0.75);
                    let act_clone = vm.attach_current_thread(|env| env.new_global_ref(&act)).ok();
                    *vault_activity.lock().unwrap() = act_clone;
                    activity = Some(act);
                    video_tex_bound = false;
                    state.vault_has_all_files = call_java_bool(&vm, activity.as_ref(), "hasAllFilesAccess");
                    state.vault_exists = vault_bridge::vault_exists();
                    let store = std::fs::read_to_string(data_dir.join("store.txt"))
                        .map(|t| LocalStore::from_text(&t))
                        .unwrap_or_else(|_| LocalStore::from_text(""));
                    state.store = store;
                    cmds.push(AppCmd::SyncSettings);
                    cmds.push(AppCmd::RefreshLocal);
                    dirty = true;
                }
                Msg::SurfaceReady(ptr) => {
                    let new_win = ptr as *mut ANativeWindow;
                    if !window.is_null() && window != new_win {
                        unsafe { ndk_sys::ANativeWindow_release(window) };
                    }
                    window = new_win;
                    if !window.is_null() {
                        let first_gl = gfx.is_none();
                        let res = match gfx.as_mut() {
                            Some(g) => unsafe { g.resume(window) },
                            None => unsafe { GlSurface::new(window) }.map(|g| gfx = Some(g)),
                        };
                        if let Err(e) = res {
                            log::error!("Video GL init failed: {e}");
                        } else if first_gl && let Some(g) = gfx.as_ref() {
                            let vp = VideoPass::new(g.gl());
                            let tex_id = vp.oes_texture_id();
                            video_pass = Some(vp);
                            notify_java_oes_ready(&vm, activity.as_ref(), tex_id as i32);
                            video_tex_bound = true;
                        } else if !video_tex_bound && let Some(vp) = video_pass.as_ref() {
                            notify_java_oes_ready(&vm, activity.as_ref(), vp.oes_texture_id() as i32);
                            video_tex_bound = true;
                        }
                        dirty = true;
                    }
                }
                Msg::SurfaceDestroyed => {
                    if let Some(g) = gfx.as_mut() {
                        g.suspend();
                    }
                    if !window.is_null() {
                        unsafe { ndk_sys::ANativeWindow_release(window) };
                        window = std::ptr::null_mut();
                    }
                }
                Msg::Insets { top, bottom } => {
                    top_ins = top;
                    bot_ins = bottom;
                    dirty = true;
                }
                Msg::Touch { kind, x, y } => {
                    let (sw, sh) = (screen.0 as f32, screen.1 as f32);
                    match kind {
                        0 => cmds.extend(state.touch_down(x, y, sw, sh, density, top_ins, bot_ins, now)),
                        1 => cmds.extend(state.touch_move(x, y, sw, sh, density, top_ins, bot_ins, now)),
                        2 => cmds.extend(state.touch_up(x, y, sw, sh, density, top_ins, bot_ins, now)),
                        3 => cmds.extend(state.touch_cancel()),
                        _ => {}
                    }
                    dirty = true;
                }
                Msg::Pinch { phase, scale, mid_x, mid_y } => {
                    let (sw, sh) = (screen.0 as f32, screen.1 as f32);
                    cmds.extend(state.pinch_event(phase, scale, mid_x, mid_y, sw, sh, density, top_ins, bot_ins, now));
                    dirty = true;
                }
                Msg::Back => {
                    let (handled, back_cmds) = state.handle_back(now);
                    cmds.extend(back_cmds);
                    if !handled {
                        call_java_void(&vm, activity.as_ref(), "finishActivity");
                    }
                    dirty = true;
                }
                Msg::VideoFrameReady => {
                    video_frame_pending = true;
                    dirty = true;
                }
                Msg::Av1Mode(on) => {
                    av1_mode = on;
                    if !on {
                        av1_frame_pending = false;
                        if let Some(vp) = video_pass.as_mut() {
                            vp.clear_yuv();
                        }
                    }
                    dirty = true;
                }
                Msg::Av1FrameReady => {
                    av1_frame_pending = true;
                    dirty = true;
                }
                Msg::PlaybackState { playing, buffering, pos_ms, dur_ms, vid_w, vid_h } => {
                    let prev_playing = state.is_playing;
                    let prev_buf = state.is_buffering;
                    let prev_wh = (state.video_w, state.video_h);
                    state.is_playing = playing;
                    state.is_buffering = buffering;
                    if pos_ms >= 0 {
                        state.position_ms = pos_ms;
                        last_pos_anchor = now;
                    }
                    if dur_ms > 0 {
                        state.duration_ms = dur_ms;
                    }
                    if vid_w > 0 && vid_h > 0 {
                        state.video_w = vid_w;
                        state.video_h = vid_h;
                    }
                    if playing && !state.playing_is_vault && state.store.settings.resume_enabled && now >= last_pos_save + Duration::from_secs(5) {
                        last_pos_save = now;
                        state.store.save_position(&state.playing_key, state.position_ms, state.duration_ms);
                        let _ = std::fs::write(data_dir.join("store.txt"), state.store.to_text());
                    }
                    if playing {
                        state.playback_completed = false;
                    }
                    if state.osd_visible
                        || prev_playing != playing
                        || prev_buf != buffering
                        || prev_wh != (state.video_w, state.video_h)
                    {
                        dirty = true;
                    }
                }
                Msg::PlaybackCompleted => {
                    cmds.extend(state.on_playback_completed(now));
                    dirty = true;
                }
                Msg::UpdateStatus { subtitle, badge, toast } => {
                    state.update_status = subtitle;
                    state.update_badge = badge;
                    if !toast.is_empty() {
                        state.set_toast(toast, now);
                    }
                    dirty = true;
                }
                Msg::PlaylistCreate(name) => {
                    let clean = name.trim();
                    if !clean.is_empty() {
                        state.store.create_playlist(clean);
                        state.set_toast(format!("Created playlist \"{clean}\""), now);
                        cmds.push(AppCmd::PersistStore);
                        dirty = true;
                    }
                }
                Msg::PlaylistAdd { pl_id, new_name, entry } => {
                    let target_id = if !new_name.trim().is_empty() {
                        state.store.create_playlist(&new_name)
                    } else {
                        pl_id
                    };
                    let title = entry.title.clone();
                    let pl_name = state
                        .store
                        .playlists
                        .iter()
                        .find(|p| p.id == target_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "Playlist".into());
                    if state.store.add_to_playlist(&target_id, entry) {
                        state.set_toast(format!("Added \"{title}\" to {pl_name}"), now);
                        cmds.push(AppCmd::PersistStore);
                    } else {
                        state.set_toast(format!("Already in {pl_name}"), now);
                    }
                    dirty = true;
                }
                Msg::QueuePlayNext(entry) => {
                    state.queue_play_next_entry(entry, now);
                    dirty = true;
                }
                Msg::AudioTracks(tracks, sel) => {
                    state.audio_tracks = tracks;
                    state.selected_audio = sel;
                    dirty = true;
                }
                Msg::LocalVideos { has_perm, items } => {
                    state.has_permission = has_perm;
                    state.local_videos = items;
                    dirty = true;
                }
                Msg::ThumbLoaded { key, rgba } => {
                    thumb_inflight.remove(&key);
                    if let (Some(g), Some(r)) = (gfx.as_ref(), renderer.as_mut())
                        && rgba.len() == (THUMB_PX * THUMB_PX * 4) as usize
                    {
                        r.icon(g.gl(), &key, &rgba, THUMB_PX, THUMB_PX);
                        dirty = true;
                    }
                }
                Msg::SmbListed { path, result } => {
                    state.smb_loading = false;
                    match result {
                        Ok(items) => {
                            state.smb_path = path;
                            state.smb_entries = items;
                        }
                        Err(e) => {
                            state.set_toast(format!("SMB: {e}"), now);
                        }
                    }
                    dirty = true;
                }
                Msg::MkvProbed { playing_key, meta, sidecar, smb_server, file_path } => {
                    if playing_key != state.playing_key {
                        continue;
                    }
                    ass_comp.clear_embedded_fonts();
                    let font_count = meta.fonts.len();
                    for f in &meta.fonts {
                        ass_comp.add_embedded_font(&f.name, f.data.clone());
                    }
                    state.chapters = meta.chapters.clone();
                    state.sub_tracks.clear();

                    if let Some((sc_name, sc_text)) = sidecar {
                        let doc = SubtitleDoc::parse_auto(&sc_text);
                        state.sub_tracks.push(SubTrackEntry {
                            id: "sidecar".into(),
                            label: format!("External · {sc_name}"),
                            mkv_track_num: None,
                            external_path: Some(sc_name),
                            smb_path: None,
                        });
                        state.selected_sub = Some(0);
                        state.sub_doc = Some(doc);
                    }

                    let first_mkv_idx = state.sub_tracks.len();
                    for t in &meta.tracks {
                        if t.is_text_subtitle() {
                            state.sub_tracks.push(SubTrackEntry {
                                id: format!("mkv:{}", t.number),
                                label: t.display_label(),
                                mkv_track_num: Some(t.number),
                                external_path: None,
                                smb_path: None,
                            });
                        }
                    }
                    active_mkv_meta = Some((meta, smb_server, file_path));

                    // Auto-extract first embedded MKV subtitle track if no sidecar was loaded
                    if state.sub_doc.is_none() && first_mkv_idx < state.sub_tracks.len() {
                        state.selected_sub = Some(first_mkv_idx);
                        cmds.push(AppCmd::SelectSubTrack(Some(first_mkv_idx)));
                    }
                    if font_count > 0 {
                        state.set_toast(format!("Loaded {font_count} embedded fansub font(s)"), now);
                    }
                    dirty = true;
                }
                Msg::SubLoaded { playing_key, doc, label } => {
                    if playing_key == state.playing_key {
                        let n = doc.cues.len();
                        state.sub_doc = Some(doc);
                        state.set_toast(format!("Subtitles: {label} ({n} lines)"), now);
                        dirty = true;
                    }
                }
                Msg::HlsResolved { playing_key, play_url, resume_ms, is_live, is_fmp4, duration_ms, variants } => {
                    if playing_key == state.playing_key {
                        state.is_live = is_live;
                        if !variants.is_empty() {
                            state.hls_variants = variants;
                        }
                        if duration_ms > 0 && state.duration_ms == 0 {
                            state.duration_ms = duration_ms;
                        }
                        call_java_play(&vm, activity.as_ref(), &play_url, &state.playing_title, if is_fmp4 { 0 } else { resume_ms });
                        dirty = true;
                    }
                }
                Msg::ExternalSubLoaded { name, text } => {
                    let doc = SubtitleDoc::parse_auto(&text);
                    let n = doc.cues.len();
                    let idx = state.sub_tracks.len();
                    state.sub_tracks.push(SubTrackEntry {
                        id: format!("ext:{idx}"),
                        label: format!("File · {name}"),
                        mkv_track_num: None,
                        external_path: Some(name.clone()),
                        smb_path: None,
                    });
                    state.selected_sub = Some(idx);
                    state.sub_doc = Some(doc);
                    state.set_toast(format!("Loaded {name} ({n} lines)"), now);
                    dirty = true;
                }
                Msg::AddSmbServer(srv) => {
                    state.store.smb_servers.push(srv);
                    cmds.push(AppCmd::PersistStore);
                    state.set_toast("Saved SMB server", now);
                    dirty = true;
                }
                Msg::OpenNetworkUrl { title, url } => {
                    state.store.add_stream(title.clone(), url.clone());
                    cmds.push(AppCmd::PersistStore);
                    let is_hls = url.to_ascii_lowercase().contains(".m3u8");
                    let disp = if title.is_empty() {
                        url.rsplit('/').next().unwrap_or("Stream").to_string()
                    } else {
                        title
                    };
                    let resume_ms = if state.store.settings.resume_enabled {
                        state.store.resume.get(&url).map_or(0, |&(p, _)| p)
                    } else {
                        0
                    };
                    state.open_player_reset(url.clone(), disp.clone(), now);
                    cmds.push(AppCmd::PlayUrl { url, title: disp, resume_ms, is_hls });
                    dirty = true;
                }
                Msg::OpenExternalIntent { uri, path, title } => {
                    let key = if !path.is_empty() { path.clone() } else { uri.clone() };
                    let resume_ms = if state.store.settings.resume_enabled {
                        state.store.resume.get(&key).map_or(0, |&(p, _)| p)
                    } else {
                        0
                    };
                    let is_net = uri.starts_with("http://") || uri.starts_with("https://");
                    state.open_player_reset(key, title.clone(), now);
                    if is_net {
                        let is_hls = uri.to_ascii_lowercase().contains(".m3u8");
                        cmds.push(AppCmd::PlayUrl { url: uri, title, resume_ms, is_hls });
                    } else {
                        cmds.push(AppCmd::PlayLocal { path, uri, title, resume_ms });
                    }
                    dirty = true;
                }
                Msg::PipChanged(in_pip) => {
                    state.in_pip = in_pip;
                    if in_pip {
                        state.drawer = None;
                    }
                    dirty = true;
                }
                Msg::PipAction(code) => {
                    if state.screen == Screen::Player {
                        let step_ms = (state.store.settings.seek_step_s as i64) * 1000;
                        match code {
                            0 => {
                                if state.playback_completed {
                                    cmds.extend(state.replay_current(now));
                                } else if state.is_playing {
                                    state.is_playing = false;
                                    cmds.push(AppCmd::Pause);
                                } else {
                                    state.is_playing = true;
                                    cmds.push(AppCmd::Resume);
                                }
                            }
                            -1 => {
                                let t = (state.position_ms - step_ms).max(0);
                                state.position_ms = t;
                                cmds.push(AppCmd::SeekTo(t));
                            }
                            1 => {
                                let t = (state.position_ms + step_ms).min(state.duration_ms.max(0));
                                state.position_ms = t;
                                cmds.push(AppCmd::SeekTo(t));
                            }
                            -2 => {
                                if state.queue.len() > 1 {
                                    cmds.extend(state.play_prev(now));
                                } else {
                                    let t = (state.position_ms - step_ms).max(0);
                                    state.position_ms = t;
                                    cmds.push(AppCmd::SeekTo(t));
                                }
                            }
                            2 => {
                                if state.queue.len() > 1 {
                                    cmds.extend(state.play_next(now, false));
                                } else {
                                    let t = (state.position_ms + step_ms).min(state.duration_ms.max(0));
                                    state.position_ms = t;
                                    cmds.push(AppCmd::SeekTo(t));
                                }
                            }
                            _ => {}
                        }
                        dirty = true;
                    }
                }
                Msg::Toast(m) => {
                    state.set_toast(m, now);
                    dirty = true;
                }
                Msg::AppResume => {
                    let prev_all = state.vault_has_all_files;
                    state.vault_has_all_files = call_java_bool(&vm, activity.as_ref(), "hasAllFilesAccess");
                    state.vault_exists = vault_bridge::vault_exists();
                    if !prev_all && state.vault_has_all_files && state.tab == BrowserTab::Vault && !state.vault_unlocked {
                        cmds.push(AppCmd::OpenVaultTab);
                    }
                    dirty = true;
                }
                Msg::AppBackground => {
                    if state.vault_unlocked || state.playing_is_vault {
                        cmds.push(AppCmd::LockVault);
                    }
                    dirty = true;
                }
                Msg::VaultBioResult { kind, key, msg } => {
                    match kind {
                        1 => {
                            state.set_toast("Fingerprint unlock enabled", now);
                        }
                        2 => {
                            if let Some(k) = key {
                                state.vault_busy = Some("Unlocking Private Vault...".into());
                                let _ = vault_tx.send(VaultReq::UnlockKey { key: k });
                            }
                        }
                        3 => {
                            let has_bio = call_java_bool(&vm, activity.as_ref(), "hasVaultBiometric");
                            call_java_prompt_vault_unlock(&vm, activity.as_ref(), has_bio, &msg);
                        }
                        _ => {
                            if !msg.is_empty() {
                                state.set_toast(msg, now);
                            }
                        }
                    }
                    dirty = true;
                }
                Msg::VaultSubmit { kind, a, b } => {
                    match kind {
                        1 => {
                            state.vault_busy = Some("Creating Private Vault...".into());
                            let _ = vault_tx.send(VaultReq::Create { password: a });
                        }
                        2 => {
                            state.vault_busy = Some("Unlocking Private Vault...".into());
                            let _ = vault_tx.send(VaultReq::UnlockPwd { password: a });
                        }
                        3 => {
                            state.vault_busy = Some("Updating vault password...".into());
                            let _ = vault_tx.send(VaultReq::ChangePwd { old_pwd: a, new_pwd: b });
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                Msg::VaultAction { kind, a, b } => {
                    match kind {
                        1 => {
                            // Move Local video into Private Vault
                            state.vault_has_all_files = call_java_bool(&vm, activity.as_ref(), "hasAllFilesAccess");
                            if !state.vault_has_all_files {
                                state.tab = BrowserTab::Vault;
                                call_java_void(&vm, activity.as_ref(), "onRequestAllFilesAccess");
                            } else if state.vault_unlocked {
                                state.vault_busy = Some("Encrypting video into Private Vault...".into());
                                let _ = vault_tx.send(VaultReq::ImportLocal { path: a, title: b });
                            } else {
                                pending_vault_import = Some((a, b));
                                state.tab = BrowserTab::Vault;
                                cmds.push(AppCmd::OpenVaultTab);
                            }
                        }
                        2 => {
                            // Play from Vault item menu
                            state.open_player_reset(format!("vault:{a}"), b.clone(), now);
                            state.playing_is_vault = true;
                            cmds.push(AppCmd::PlayVault { id: a, title: b });
                        }
                        3 => {
                            // Restore out of Private Vault
                            state.vault_busy = Some("Restoring video to device...".into());
                            let _ = vault_tx.send(VaultReq::Restore { id: a, title: b });
                        }
                        4 => {
                            // Permanent delete from Private Vault
                            state.vault_busy = Some("Deleting...".into());
                            let _ = vault_tx.send(VaultReq::Delete { id: a, title: b });
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                Msg::VaultEvt(ev) => {
                    match ev {
                        VaultEvent::Created(Ok((items, mk))) => {
                            state.vault_busy = None;
                            state.vault_unlocked = true;
                            state.vault_exists = true;
                            state.vault_videos = items;
                            call_java_bool_arg(&vm, activity.as_ref(), "onSetSecureScreen", true);
                            if call_java_bool(&vm, activity.as_ref(), "canUseBiometrics") {
                                call_java_enroll_bio(&vm, activity.as_ref(), &mk);
                            } else {
                                state.set_toast("Private Vault created", now);
                            }
                            if let Some((path, title)) = pending_vault_import.take() {
                                state.vault_busy = Some("Encrypting video into Private Vault...".into());
                                let _ = vault_tx.send(VaultReq::ImportLocal { path, title });
                            }
                        }
                        VaultEvent::Created(Err(e)) => {
                            state.vault_busy = None;
                            call_java_string(&vm, activity.as_ref(), "onPromptVaultSetup", &e);
                        }
                        VaultEvent::Unlocked(Ok((items, mk, via_bio))) => {
                            state.vault_busy = None;
                            state.vault_unlocked = true;
                            state.vault_exists = true;
                            state.vault_videos = items;
                            call_java_bool_arg(&vm, activity.as_ref(), "onSetSecureScreen", true);
                            if !via_bio
                                && call_java_bool(&vm, activity.as_ref(), "canUseBiometrics")
                                && !call_java_bool(&vm, activity.as_ref(), "hasVaultBiometric")
                            {
                                call_java_enroll_bio(&vm, activity.as_ref(), &mk);
                            }
                            if let Some((path, title)) = pending_vault_import.take() {
                                state.vault_busy = Some("Encrypting video into Private Vault...".into());
                                let _ = vault_tx.send(VaultReq::ImportLocal { path, title });
                            }
                        }
                        VaultEvent::Unlocked(Err(e)) => {
                            state.vault_busy = None;
                            let has_bio = call_java_bool(&vm, activity.as_ref(), "hasVaultBiometric");
                            call_java_prompt_vault_unlock(&vm, activity.as_ref(), has_bio, &e);
                        }
                        VaultEvent::ChangedPwd(Ok(())) => {
                            state.vault_busy = None;
                            call_java_void(&vm, activity.as_ref(), "clearVaultBiometric");
                            state.set_toast("Vault password updated", now);
                        }
                        VaultEvent::ChangedPwd(Err(e)) => {
                            state.vault_busy = None;
                            call_java_string(&vm, activity.as_ref(), "onPromptVaultChangePwd", &e);
                        }
                        VaultEvent::Imported { items, title, err } => {
                            state.vault_busy = None;
                            if !items.is_empty() || state.vault_unlocked {
                                state.vault_videos = items;
                            }
                            cmds.push(AppCmd::RefreshLocal);
                            if let Some(e) = err {
                                state.set_toast(e, now);
                            } else {
                                state.set_toast(format!("Locked in Private Vault: {title}"), now);
                            }
                        }
                        VaultEvent::Restored { items, title, err } => {
                            state.vault_busy = None;
                            state.vault_videos = items;
                            cmds.push(AppCmd::RefreshLocal);
                            if let Some(e) = err {
                                state.set_toast(e, now);
                            } else {
                                state.set_toast(format!("Restored: {title}"), now);
                            }
                        }
                        VaultEvent::Deleted { items, title, err } => {
                            state.vault_busy = None;
                            state.vault_videos = items;
                            if let Some(e) = err {
                                state.set_toast(e, now);
                            } else {
                                state.set_toast(format!("Deleted: {title}"), now);
                            }
                        }
                        VaultEvent::ThumbAndInfo { id, rgba, dur_ms, width, height } => {
                            let key = format!("{VAULT_THUMB_PREFIX}{id}");
                            thumb_inflight.remove(&key);
                            if let Some(v) = state.vault_videos.iter_mut().find(|v| v.id == id) {
                                if dur_ms > 0 { v.duration_ms = dur_ms; }
                                if width > 0 { v.width = width; }
                                if height > 0 { v.height = height; }
                            }
                            if let (Some(bytes), Some(g), Some(r)) = (rgba, gfx.as_ref(), renderer.as_mut())
                                && bytes.len() == (THUMB_PX * THUMB_PX * 4) as usize
                            {
                                r.icon(g.gl(), &key, &bytes, THUMB_PX, THUMB_PX);
                                vault_thumb_keys.insert(key);
                            }
                        }
                        VaultEvent::PlayReady { id, title, handle } => {
                            if let Some(old) = active_vault_play_handle.replace(handle) {
                                vault_bridge::close_stream_handle(old);
                            }
                            if state.screen == Screen::Player && state.playing_is_vault && state.playing_key == format!("vault:{id}") {
                                call_java_play(&vm, activity.as_ref(), &format!("vault://{handle}"), "", 0);
                                if title.to_ascii_lowercase().ends_with(".mkv") || title.to_ascii_lowercase().ends_with(".webm") {
                                    let pkey = state.playing_key.clone();
                                    thread::spawn(move || probe_vault_media(pkey, handle));
                                }
                            }
                        }
                    }
                    dirty = true;
                }
            }
        }

        let (sw_t, sh_t) = (screen.0 as f32, screen.1 as f32);
        if state.tick_scroll(now, sw_t, sh_t, density, top_ins, bot_ins) {
            dirty = true;
        }
        let ui_sig_before = (
            state.osd_visible,
            state.toast.is_some(),
            state.gesture_hud.is_some(),
            state.speed_boosted,
        );
        cmds.extend(state.tick(now));
        if (
            state.osd_visible,
            state.toast.is_some(),
            state.gesture_hud.is_some(),
            state.speed_boosted,
        ) != ui_sig_before
        {
            dirty = true;
        }

        // Execute AppCmds
        for cmd in cmds {
            match cmd {
                AppCmd::PlayLocal { path, uri, title, resume_ms } => {
                    ass_comp.clear_embedded_fonts();
                    active_mkv_meta = None;
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    let target = if !uri.is_empty() { uri } else { path.clone() };
                    call_java_play(&vm, activity.as_ref(), &target, &title, resume_ms);
                    // Background MKV + sidecar ASS/SRT probe!
                    if !path.is_empty() {
                        let key = state.playing_key.clone();
                        thread::spawn(move || probe_local_media(key, path));
                    }
                }
                AppCmd::PlayVault { id, title } => {
                    ass_comp.clear_embedded_fonts();
                    active_mkv_meta = None;
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    call_java_bool_arg(&vm, activity.as_ref(), "onSetSecureScreen", true);
                    let _ = vault_tx.send(VaultReq::PreparePlay { id, title });
                }
                AppCmd::PlayUrl { url, title, resume_ms, is_hls } => {
                    ass_comp.clear_embedded_fonts();
                    active_mkv_meta = None;
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    if is_hls {
                        state.is_buffering = true;
                        let key = state.playing_key.clone();
                        let u = url.clone();
                        thread::spawn(move || match hls::resolve_playback(&u) {
                            Ok(res) => send(Msg::HlsResolved {
                                playing_key: key,
                                play_url: res.play_url,
                                resume_ms,
                                is_live: res.is_live,
                                is_fmp4: res.is_fmp4,
                                duration_ms: res.duration_ms,
                                variants: res.variants,
                            }),
                            Err(_) => send(Msg::HlsResolved {
                                playing_key: key,
                                play_url: u,
                                resume_ms,
                                is_live: false,
                                is_fmp4: false,
                                duration_ms: 0,
                                variants: Vec::new(),
                            }),
                        });
                    } else {
                        call_java_play(&vm, activity.as_ref(), &url, &title, resume_ms);
                    }
                }
                AppCmd::PlaySmb { server, path, title, resume_ms } => {
                    ass_comp.clear_embedded_fonts();
                    active_mkv_meta = None;
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    match smb::register_smb_stream_url(server.clone(), path.clone()) {
                        Ok(local_url) => {
                            call_java_play(&vm, activity.as_ref(), &local_url, &title, resume_ms);
                            let key = state.playing_key.clone();
                            thread::spawn(move || probe_smb_media(key, server, path));
                        }
                        Err(e) => state.set_toast(format!("SMB stream error: {e}"), now),
                    }
                }
                AppCmd::Pause => call_java_void(&vm, activity.as_ref(), "onPausePlayer"),
                AppCmd::Resume => call_java_void(&vm, activity.as_ref(), "onResumePlayer"),
                AppCmd::Replay => {
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    call_java_void(&vm, activity.as_ref(), "onReplayPlayer");
                }
                AppCmd::Stop => {
                    ass_comp.clear_embedded_fonts();
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    if let Some(old) = active_vault_play_handle.take() {
                        vault_bridge::close_stream_handle(old);
                    }
                    call_java_void(&vm, activity.as_ref(), "onStopPlayer");
                }
                AppCmd::SeekTo(ms) => {
                    reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                    call_java_long(&vm, activity.as_ref(), "onSeekTo", ms);
                }
                AppCmd::SetSpeed(sp) => call_java_float(&vm, activity.as_ref(), "onSetSpeed", sp),
                AppCmd::SelectAudioTrack(idx) => call_java_int(&vm, activity.as_ref(), "onSelectAudioTrack", idx),
                AppCmd::SelectSubTrack(opt) => {
                    if let Some(vp) = video_pass.as_mut() {
                        vp.clear_subtitle();
                    }
                    if let Some(ti) = opt
                        && let Some(entry) = state.sub_tracks.get(ti).cloned()
                        && let Some(track_num) = entry.mkv_track_num
                        && let Some((meta, smb_srv, fpath)) = active_mkv_meta.clone()
                    {
                        if let Some(tr) = meta.tracks.iter().find(|t| t.number == track_num).cloned() {
                            let key = state.playing_key.clone();
                            let lbl = entry.label.clone();
                            thread::spawn(move || {
                                let doc = if let Some(h_str) = fpath.strip_prefix("vault_handle:") {
                                    h_str
                                        .parse::<i64>()
                                        .ok()
                                        .and_then(vault_bridge::open_cloned_reader)
                                        .map(|mut r| mkv::extract_subtitle_track(&mut r, &meta, &tr))
                                } else if let Some(srv) = smb_srv {
                                    smb::SmbFileReader::open(&srv, &fpath)
                                        .ok()
                                        .map(|mut r| mkv::extract_subtitle_track(&mut r, &meta, &tr))
                                } else {
                                    File::open(&fpath)
                                        .ok()
                                        .map(|mut f| mkv::extract_subtitle_track(&mut f, &meta, &tr))
                                };
                                if let Some(d) = doc {
                                    send(Msg::SubLoaded { playing_key: key, doc: d, label: lbl });
                                }
                            });
                        }
                    }
                }
                AppCmd::PickExternalSubtitle => call_java_void(&vm, activity.as_ref(), "onPickExternalSubtitle"),
                AppCmd::SetBrightness(v) => call_java_float(&vm, activity.as_ref(), "onSetBrightness", v),
                AppCmd::SetVolume(v) => call_java_float(&vm, activity.as_ref(), "onSetVolume", v),
                AppCmd::ToggleRotate => call_java_void(&vm, activity.as_ref(), "onToggleRotate"),
                AppCmd::EnterPip => call_java_void(&vm, activity.as_ref(), "onEnterPip"),
                AppCmd::RefreshLocal => call_java_void(&vm, activity.as_ref(), "onRefreshLocal"),
                AppCmd::BrowseSmb { server, path } => {
                    thread::spawn(move || {
                        let res = smb::list_dir(&server, &path);
                        send(Msg::SmbListed { path, result: res });
                    });
                }
                AppCmd::PromptAddSmb => call_java_void(&vm, activity.as_ref(), "onPromptAddSmb"),
                AppCmd::PromptOpenUrl => call_java_void(&vm, activity.as_ref(), "onPromptOpenUrl"),
                AppCmd::PromptCreatePlaylist => call_java_void(&vm, activity.as_ref(), "onPromptCreatePlaylist"),
                AppCmd::PromptVideoMenu { key, title, path, uri, is_url } => {
                    let mut packed = String::new();
                    for pl in &state.store.playlists {
                        let c = |s: &str| s.replace(['\t', '\n', '\r'], " ");
                        packed.push_str(&format!("{}\t{}\n", c(&pl.id), c(&pl.name)));
                    }
                    call_java_prompt_video_menu(&vm, activity.as_ref(), &packed, &key, &title, &path, &uri, is_url);
                }
                AppCmd::RequestStoragePermission => call_java_void(&vm, activity.as_ref(), "onRequestStoragePermission"),
                AppCmd::RequestAllFilesAccess => call_java_void(&vm, activity.as_ref(), "onRequestAllFilesAccess"),
                AppCmd::OpenVaultTab => {
                    state.vault_has_all_files = call_java_bool(&vm, activity.as_ref(), "hasAllFilesAccess");
                    state.vault_exists = vault_bridge::vault_exists();
                    if !state.vault_has_all_files {
                        // Vault tab shows the crisp Allow All Files Access card
                    } else if !state.vault_unlocked {
                        if !state.vault_exists {
                            call_java_string(&vm, activity.as_ref(), "onPromptVaultSetup", "");
                        } else if call_java_bool(&vm, activity.as_ref(), "hasVaultBiometric") {
                            call_java_void(&vm, activity.as_ref(), "onUnlockVaultBiometric");
                        } else {
                            call_java_prompt_vault_unlock(&vm, activity.as_ref(), false, "");
                        }
                    }
                }
                AppCmd::LockVault => {
                    if state.screen == Screen::Player && state.playing_is_vault {
                        ass_comp.clear_embedded_fonts();
                        if let Some(vp) = video_pass.as_mut() {
                            vp.clear_subtitle();
                        }
                        reset_video_effects(&mut smooth, &mut anime4k, &mut spatial, gfx.as_ref());
                        call_java_void(&vm, activity.as_ref(), "onStopPlayer");
                        state.screen = Screen::Browser;
                        state.is_playing = false;
                        state.playing_is_vault = false;
                    }
                    if let Some(old) = active_vault_play_handle.take() {
                        vault_bridge::close_stream_handle(old);
                    }
                    vault_bridge::revoke_all_streams();
                    let _ = vault_tx.send(VaultReq::Lock);
                    state.vault_unlocked = false;
                    state.vault_busy = None;
                    state.vault_videos.clear();
                    pending_vault_import = None;
                    if let Some(r) = renderer.as_mut() {
                        for k in vault_thumb_keys.drain() {
                            r.forget_icon(&k);
                        }
                    } else {
                        vault_thumb_keys.clear();
                    }
                    thumb_inflight.retain(|k| !k.starts_with(VAULT_THUMB_PREFIX));
                    call_java_bool_arg(&vm, activity.as_ref(), "onSetSecureScreen", false);
                }
                AppCmd::PromptVaultChangePwd => {
                    call_java_string(&vm, activity.as_ref(), "onPromptVaultChangePwd", "");
                }
                AppCmd::PromptLockLocalVideo { path, title } => {
                    call_java_two_strings(&vm, activity.as_ref(), "onPromptLockLocalVideo", &path, &title);
                }
                AppCmd::PromptVaultItemMenu { id, title } => {
                    call_java_two_strings(&vm, activity.as_ref(), "onPromptVaultItemActions", &id, &title);
                }
                AppCmd::PersistStore => {
                    let _ = std::fs::write(data_dir.join("store.txt"), state.store.to_text());
                }
                AppCmd::SyncSettings => {
                    let cfg = &state.store.settings;
                    let (t, d) = cfg.av1_profile.uhd_threads_delay();
                    let b = av1_bridge();
                    b.hybrid_gpu.store(cfg.av1_hybrid_gpu, std::sync::atomic::Ordering::Relaxed);
                    b.uhd_threads.store(t, std::sync::atomic::Ordering::Relaxed);
                    b.uhd_delay.store(d, std::sync::atomic::Ordering::Relaxed);
                    upscaler_failed = false;
                    smooth_failed = false;
                    if cfg.upscaler != UpscalerMode::Anime4k
                        && let Some(g) = gfx.as_ref()
                        && let Some(a) = anime4k.as_mut()
                    {
                        a.clear(g.gl());
                    }
                    let want_spatial = spatial_kind_for(cfg.upscaler);
                    if spatial.as_ref().map(|s| s.kind()) != want_spatial
                        && let Some(g) = gfx.as_ref()
                        && let Some(s) = spatial.take()
                    {
                        s.delete(g.gl());
                    }
                    if cfg.smooth_motion == SmoothMode::Off {
                        if let Some(g) = gfx.as_ref()
                            && let Some(s) = smooth.take()
                        {
                            s.delete(g.gl());
                        }
                        smooth_moving = false;
                    } else if let Some(s) = smooth.as_mut() {
                        s.rate = cfg.smooth_motion.rate();
                        s.reset();
                    }
                    call_java_settings(&vm, activity.as_ref(), cfg.high_refresh_rate, cfg.auto_pip);
                }
                AppCmd::CheckForUpdates => {
                    call_java_void(&vm, activity.as_ref(), "onCheckForUpdates");
                }
            }
        }

        // Render OpenGL ES 3.0/3.1 frame when a new video frame, smooth-motion frame, or UI change arrives!
        if (dirty || video_frame_pending || av1_frame_pending || smooth_moving)
            && !window.is_null()
            && let Some(g) = gfx.as_mut()
        {
            if unsafe { g.outgrown(window) } {
                let _ = unsafe { g.resume(window) };
            }
            if g.has_surface() {
                let sz = g.size();
                screen = (sz.0.max(0) as u32, sz.1.max(0) as u32);
                smooth_moving = false;
                if screen.0 > 0 && screen.1 > 0 {
                    let mut new_oes_frame = false;
                    if video_frame_pending {
                        video_frame_pending = false;
                        if !av1_mode {
                            update_java_video_tex(&vm, activity.as_ref(), &mut st_jarray, &mut st_matrix);
                            new_oes_frame = true;
                        }
                    }
                    if av1_frame_pending {
                        av1_frame_pending = false;
                        if let Some(frame) = av1_bridge().pending_gl.lock().unwrap().take()
                            && let Some(vp) = video_pass.as_mut()
                            && let Some((y, u, v, ys, uvs)) = frame.planes()
                        {
                            vp.upload_yuv_planes(
                                g.gl(),
                                (frame.width(), frame.height()),
                                frame.uv_size(),
                                frame.bpc(),
                                ys,
                                uvs,
                                y,
                                u,
                                v,
                                frame.is_bt2020(),
                                frame.is_full_range(),
                                frame.cdef_meta(),
                                frame.grain(),
                            );
                        }
                    }

                    let need_ui = state.screen != Screen::Player
                        || state.osd_visible
                        || state.drawer.is_some()
                        || state.toast.is_some()
                        || state.gesture_hud.is_some()
                        || state.is_buffering;

                    if state.screen == Screen::Player {
                        unsafe {
                            use glow::HasContext;
                            g.gl().viewport(0, 0, screen.0 as i32, screen.1 as i32);
                            g.gl().clear_color(0.0, 0.0, 0.0, 1.0);
                            g.gl().clear(glow::COLOR_BUFFER_BIT);
                        }
                        let vrect = compute_video_rect(
                            screen.0 as f32,
                            screen.1 as f32,
                            state.video_w,
                            state.video_h,
                            state.aspect,
                        );
                        if let Some(vp) = video_pass.as_mut() {
                            if av1_mode && vp.has_yuv() {
                                vp.draw_yuv(g.gl(), vrect, screen);
                            } else {
                                let now_ms = start_time.elapsed().as_secs_f64() * 1000.0;
                                let upscaler_mode = state.store.settings.upscaler;
                                let smooth_mode = state.store.settings.smooth_motion;
                                let mut drew_video = false;

                                if smooth_mode != SmoothMode::Off
                                    && !smooth_failed
                                    && state.video_w > 0
                                    && state.video_h > 0
                                {
                                    if smooth.is_none() {
                                        match Smooth::new(g.gl()) {
                                            Ok(s) => smooth = Some(s),
                                            Err(e) => {
                                                log::warn!("Smooth motion init failed: {e}");
                                                smooth_failed = true;
                                                state.set_toast(format!("Smooth motion unavailable: {e}"), now);
                                            }
                                        }
                                    }
                                    if let Some(sm) = smooth.as_mut() {
                                        sm.rate = smooth_mode.rate();
                                        if new_oes_frame
                                            && let Err(e) = sm.push(
                                                g.gl(),
                                                Source::Oes(vp.oes_texture(), &st_matrix),
                                                state.video_w,
                                                state.video_h,
                                                now_ms,
                                            )
                                        {
                                            log::warn!("Smooth motion push failed: {e}");
                                        }
                                        sm.advance(g.gl(), now_ms);
                                        if sm.has_output() {
                                            sm.draw(g.gl(), vrect, screen, now_ms);
                                            drew_video = true;
                                        }
                                        smooth_moving = state.is_playing && !state.is_buffering && sm.moving(now_ms);
                                    }
                                }

                                if !drew_video
                                    && upscaler_mode != UpscalerMode::Off
                                    && !upscaler_failed
                                    && state.video_w > 0
                                    && state.video_h > 0
                                {
                                    if upscaler_mode == UpscalerMode::Anime4k {
                                        if anime4k.is_none() {
                                            match Anime4k::new(g.gl()) {
                                                Ok(a) => anime4k = Some(a),
                                                Err(e) => {
                                                    log::warn!("Anime4K init failed: {e}");
                                                    upscaler_failed = true;
                                                    state.set_toast(format!("Anime4K unavailable: {e}"), now);
                                                }
                                            }
                                        }
                                        if let Some(a) = anime4k.as_mut() {
                                            if (new_oes_frame || !a.has_output())
                                                && let Err(e) = a.process_oes(
                                                    g.gl(),
                                                    vp.oes_texture(),
                                                    &st_matrix,
                                                    state.video_w,
                                                    state.video_h,
                                                )
                                            {
                                                log::warn!("Anime4K process failed: {e}");
                                            }
                                            if a.has_output() {
                                                a.draw(g.gl(), vrect, screen);
                                                drew_video = true;
                                            }
                                        }
                                    } else if let Some(kind) = spatial_kind_for(upscaler_mode) {
                                        if spatial.as_ref().map(|s| s.kind()) != Some(kind) {
                                            if let Some(old) = spatial.take() {
                                                old.delete(g.gl());
                                            }
                                            match Spatial::new(g.gl(), kind) {
                                                Ok(s) => spatial = Some(s),
                                                Err(e) => {
                                                    log::warn!("{} init failed: {e}", kind.name());
                                                    upscaler_failed = true;
                                                    state.set_toast(format!("{} unavailable: {e}", kind.name()), now);
                                                }
                                            }
                                        }
                                        if let Some(sp) = spatial.as_mut() {
                                            if (new_oes_frame || !sp.has_output() || !sp.made_for(vrect))
                                                && let Err(e) = sp.process_oes(
                                                    g.gl(),
                                                    vp.oes_texture(),
                                                    &st_matrix,
                                                    state.video_w,
                                                    state.video_h,
                                                    vrect,
                                                )
                                            {
                                                log::warn!("{} process failed: {e}", kind.name());
                                            }
                                            if sp.has_output() {
                                                sp.draw(g.gl(), vrect, screen);
                                                drew_video = true;
                                            }
                                        }
                                    }
                                }

                                if !drew_video {
                                    vp.draw_video(g.gl(), vrect, screen, &st_matrix);
                                }
                            }
                            // Composite Pure-Rust ASS/SRT anime subtitles over the exact video rect!
                            if let Some(doc) = &state.sub_doc {
                                let live_pos_ms = if state.is_playing && !state.is_buffering {
                                    state.position_ms
                                        + (now.saturating_duration_since(last_pos_anchor).as_millis()
                                            as f32
                                            * state.speed) as i64
                                } else {
                                    state.position_ms
                                };
                                if let Some((sw, sh, rgba, changed)) = ass_comp.render(
                                    doc,
                                    live_pos_ms,
                                    state.sub_delay_ms,
                                    vrect.2.max(1.0) as u32,
                                    vrect.3.max(1.0) as u32,
                                    state.store.settings.sub_scale_pct,
                                ) {
                                    if changed {
                                        if sw == 0 {
                                            vp.clear_subtitle();
                                        } else {
                                            vp.upload_subtitle(g.gl(), sw, sh, rgba);
                                        }
                                    }
                                }
                                vp.draw_subtitle(g.gl(), vrect, screen);
                            }
                        }
                    }

                    let mut wants_redraw = false;
                    if need_ui {
                        let r = renderer.get_or_insert_with(|| {
                            let mut r = Renderer::new(g.gl(), RendererConfig::GALLERY);
                            r.set_glyph_budget(Duration::MAX);
                            r
                        });
                        r.reserve_icons(g.gl(), 96, THUMB_PX);
                        r.begin_frame();
                        batch.clear();

                        let fast_fling = state.is_fast_flinging(density);
                        let mut needed_thumbs: Vec<String> = Vec::new();
                        draw_ui(g.gl(), r, &mut batch, &state, screen, density, top_ins, bot_ins, |key| {
                            if !fast_fling && !thumb_inflight.contains(key) && needed_thumbs.len() < 4 {
                                needed_thumbs.push(key.to_string());
                            }
                        });
                        r.draw_layer(
                            g.gl(),
                            &batch,
                            (screen.0 as i32, screen.1 as i32),
                            state.screen != Screen::Player,
                        );

                        for tk in needed_thumbs {
                            thumb_inflight.insert(tk.clone());
                            if let Some(id) = tk.strip_prefix(VAULT_THUMB_PREFIX) {
                                let _ = vault_tx.send(VaultReq::LoadThumbAndInfo { id: id.to_string() });
                            } else {
                                request_java_thumb(&vm, activity.as_ref(), &tk);
                            }
                        }
                        wants_redraw = r.wants_redraw();
                    }

                    if let Err(e) = g.swap() {
                        log::error!("Video GL swap failed: {e}");
                    }
                    let keep_anim = state.needs_scroll_frame(
                        screen.0 as f32,
                        screen.1 as f32,
                        density,
                        top_ins,
                        bot_ins,
                    );
                    dirty = wants_redraw || keep_anim || smooth_moving;
                } else {
                    dirty = false;
                }
            }
        }
    }
}

fn spatial_kind_for(mode: UpscalerMode) -> Option<SpatialKind> {
    match mode {
        UpscalerMode::Gsr => Some(SpatialKind::Gsr),
        UpscalerMode::Fsr => Some(SpatialKind::Fsr),
        UpscalerMode::Nis => Some(SpatialKind::Nis),
        UpscalerMode::Off | UpscalerMode::Anime4k => None,
    }
}

fn reset_video_effects(
    smooth: &mut Option<Smooth>,
    anime4k: &mut Option<Anime4k>,
    spatial: &mut Option<Spatial>,
    gfx: Option<&GlSurface>,
) {
    if let Some(s) = smooth.as_mut() {
        s.reset();
    }
    if let Some(g) = gfx {
        if let Some(a) = anime4k.as_mut() {
            a.clear(g.gl());
        }
        if let Some(sp) = spatial.as_mut() {
            sp.clear(g.gl());
        }
    }
}

fn probe_local_media(playing_key: String, path: String) {
    let sidecar = find_local_sidecar_sub(&path);
    let mut meta = MkvMetadata::default();
    if path.to_ascii_lowercase().ends_with(".mkv") || path.to_ascii_lowercase().ends_with(".webm") {
        if let Ok(mut f) = File::open(&path) {
            if let Some(m) = mkv::probe_mkv(&mut f) {
                meta = m;
            }
        }
    }
    if sidecar.is_some() || !meta.tracks.is_empty() || !meta.chapters.is_empty() || !meta.fonts.is_empty() {
        send(Msg::MkvProbed { playing_key, meta, sidecar, smb_server: None, file_path: path });
    }
}

fn probe_vault_media(playing_key: String, handle: i64) {
    if let Some(mut vr) = vault_bridge::open_cloned_reader(handle)
        && let Some(meta) = mkv::probe_mkv(&mut vr)
        && (!meta.tracks.is_empty() || !meta.chapters.is_empty() || !meta.fonts.is_empty())
    {
        send(Msg::MkvProbed {
            playing_key,
            meta,
            sidecar: None,
            smb_server: None,
            file_path: format!("vault_handle:{handle}"),
        });
    }
}

fn probe_smb_media(playing_key: String, srv: SmbServer, path: String) {
    // Check for sidecar `.ass` / `.srt` in same SMB folder
    let stem = path.rsplit_once('.').map_or(path.as_str(), |(s, _)| s);
    let mut sidecar = None;
    for ext in ["ass", "ssa", "srt", "vtt"] {
        let cand = format!("{stem}.{ext}");
        if let Ok(bytes) = smb::read_small_file(&srv, &cand, 8 * 1024 * 1024) && !bytes.is_empty() {
            let name = cand.rsplit('/').next().unwrap_or(&cand).to_string();
            sidecar = Some((name, String::from_utf8_lossy(&bytes).into_owned()));
            break;
        }
    }
    let mut meta = MkvMetadata::default();
    if path.to_ascii_lowercase().ends_with(".mkv") || path.to_ascii_lowercase().ends_with(".webm") {
        if let Ok(mut reader) = smb::SmbFileReader::open(&srv, &path) {
            if let Some(m) = mkv::probe_mkv(&mut reader) {
                meta = m;
            }
        }
    }
    if sidecar.is_some() || !meta.tracks.is_empty() || !meta.chapters.is_empty() || !meta.fonts.is_empty() {
        send(Msg::MkvProbed { playing_key, meta, sidecar, smb_server: Some(srv), file_path: path });
    }
}

fn find_local_sidecar_sub(video_path: &str) -> Option<(String, String)> {
    let p = Path::new(video_path);
    let stem = p.file_stem()?.to_string_lossy();
    let dir = p.parent()?;
    for ext in ["ass", "ssa", "srt", "vtt"] {
        let cand = dir.join(format!("{stem}.{ext}"));
        if let Ok(bytes) = std::fs::read(&cand) && !bytes.is_empty() {
            return Some((format!("{stem}.{ext}"), String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    None
}

// --- Java callbacks ---

fn notify_java_oes_ready(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, tex_id: i32) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let _ = env.call_method(a, jni_str!("onVideoTextureReady"), jni_sig!("(I)V"), &[JValue::Int(tex_id)]);
        Ok(())
    });
}

fn update_java_video_tex(
    vm: &JavaVM,
    act: Option<&Global<JObject<'static>>>,
    cached_arr: &mut Option<Global<JFloatArray<'static>>>,
    mat: &mut [f32; 16],
) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        if cached_arr.is_none() {
            let arr = env.new_float_array(16)?;
            *cached_arr = Some(env.new_global_ref(arr)?);
        }
        if let Some(arr) = cached_arr.as_ref() {
            let ok = env
                .call_method(
                    a,
                    jni_str!("updateVideoTexture"),
                    jni_sig!("([F)Z"),
                    &[JValue::Object(arr.as_obj())],
                )?
                .z()?;
            if ok {
                arr.get_region(env, 0, mat)?;
            }
        }
        Ok(())
    });
}

fn call_java_void(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let _ = env.call_method(a, &m, jni_sig!("()V"), &[]);
        Ok(())
    });
}

fn call_java_int(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, v: i32) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let _ = env.call_method(a, &m, jni_sig!("(I)V"), &[JValue::Int(v)]);
        Ok(())
    });
}

fn call_java_long(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, v: i64) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let _ = env.call_method(a, &m, jni_sig!("(J)V"), &[JValue::Long(v)]);
        Ok(())
    });
}

fn call_java_float(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, v: f32) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let _ = env.call_method(a, &m, jni_sig!("(F)V"), &[JValue::Float(v)]);
        Ok(())
    });
}

fn call_java_play(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, target: &str, title: &str, resume_ms: i64) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let s = env.new_string(target)?;
        let t = env.new_string(title)?;
        let _ = env.call_method(
            a,
            jni_str!("onPlayMedia"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;J)V"),
            &[JValue::Object(&s), JValue::Object(&t), JValue::Long(resume_ms)],
        );
        Ok(())
    });
}

fn request_java_thumb(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, key: &str) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let s = env.new_string(key)?;
        let _ = env.call_method(
            a,
            jni_str!("onRequestThumb"),
            jni_sig!("(Ljava/lang/String;I)V"),
            &[JValue::Object(&s), JValue::Int(THUMB_PX as i32)],
        );
        Ok(())
    });
}

fn call_java_settings(
    vm: &JavaVM,
    act: Option<&Global<JObject<'static>>>,
    high_refresh_rate: bool,
    auto_pip: bool,
) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let _ = env.call_method(
            a,
            jni_str!("onApplySettings"),
            jni_sig!("(ZZ)V"),
            &[JValue::Bool(high_refresh_rate), JValue::Bool(auto_pip)],
        );
        Ok(())
    });
}

fn call_java_bool(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str) -> bool {
    let Some(a) = act else { return false };
    let mut res = false;
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        res = env.call_method(a, &m, jni_sig!("()Z"), &[])?.z()?;
        Ok(())
    });
    res
}

fn call_java_bool_arg(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, v: bool) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let _ = env.call_method(a, &m, jni_sig!("(Z)V"), &[JValue::Bool(v)]);
        Ok(())
    });
}

fn call_java_string(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, s: &str) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let js = env.new_string(s)?;
        let _ = env.call_method(a, &m, jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&js)]);
        Ok(())
    });
}

fn call_java_two_strings(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, name: &str, a_str: &str, b_str: &str) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let m = jni::strings::JNIString::from(name);
        let ja = env.new_string(a_str)?;
        let jb = env.new_string(b_str)?;
        let _ = env.call_method(a, &m, jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"), &[JValue::Object(&ja), JValue::Object(&jb)]);
        Ok(())
    });
}

fn call_java_prompt_vault_unlock(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, has_bio: bool, err: &str) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let je = env.new_string(err)?;
        let _ = env.call_method(
            a,
            jni_str!("onPromptVaultUnlock"),
            jni_sig!("(ZLjava/lang/String;)V"),
            &[JValue::Bool(has_bio), JValue::Object(&je)],
        );
        Ok(())
    });
}

fn call_java_enroll_bio(vm: &JavaVM, act: Option<&Global<JObject<'static>>>, key: &[u8; 32]) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let jarr = env.byte_array_from_slice(key)?;
        let _ = env.call_method(a, jni_str!("onEnrollVaultBiometric"), jni_sig!("([B)V"), &[JValue::Object(&jarr)]);
        Ok(())
    });
}

#[allow(clippy::too_many_arguments)]
fn call_java_prompt_video_menu(
    vm: &JavaVM,
    act: Option<&Global<JObject<'static>>>,
    packed_playlists: &str,
    key: &str,
    title: &str,
    path: &str,
    uri: &str,
    is_url: bool,
) {
    let Some(a) = act else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let jp = env.new_string(packed_playlists)?;
        let jk = env.new_string(key)?;
        let jt = env.new_string(title)?;
        let jpa = env.new_string(path)?;
        let ju = env.new_string(uri)?;
        let _ = env.call_method(
            a,
            jni_str!("onPromptVideoMenu"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V"),
            &[
                JValue::Object(&jp),
                JValue::Object(&jk),
                JValue::Object(&jt),
                JValue::Object(&jpa),
                JValue::Object(&ju),
                JValue::Bool(is_url),
            ],
        );
        Ok(())
    });
}

// --- JNI Exports ---

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeInit<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    activity: JObject<'l>,
    data_dir: JString<'l>,
    density: jfloat,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let vm = env.get_java_vm()?;
        ensure_engine(vm);
        let dir: String = data_dir.mutf8_chars(env)?.into();
        let global = env.new_global_ref(activity)?;
        send(Msg::Init { data_dir: PathBuf::from(dir), density, activity: global });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeSurfaceReady<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    surface: jobject,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        if !surface.is_null() {
            let win = unsafe { ndk_sys::ANativeWindow_fromSurface(env.get_raw() as *mut _, surface as *mut _) };
            if !win.is_null() {
                send(Msg::SurfaceReady(win as usize));
            }
        }
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeSurfaceDestroyed<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::SurfaceDestroyed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeInsets<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    top: jfloat,
    bottom: jfloat,
) {
    send(Msg::Insets { top, bottom });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeTouch<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    kind: jint,
    x: jfloat,
    y: jfloat,
) {
    send(Msg::Touch { kind, x, y });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativePinch<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    phase: jint,
    scale: jfloat,
    mid_x: jfloat,
    mid_y: jfloat,
) {
    send(Msg::Pinch { phase, scale, mid_x, mid_y });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeBack<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::Back);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAppResume<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::AppResume);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAppBackground<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::AppBackground);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultBioResult<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    kind: jint,
    key_arr: JByteArray<'l>,
    msg: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let text: String = if msg.is_null() {
            String::new()
        } else {
            msg.mutf8_chars(env)?.into()
        };
        let key = if !key_arr.is_null() {
            let bytes = env.convert_byte_array(&key_arr)?;
            if bytes.len() == 32 {
                let mut k = [0u8; 32];
                k.copy_from_slice(&bytes);
                Some(k)
            } else {
                None
            }
        } else {
            None
        };
        send(Msg::VaultBioResult { kind, key, msg: text });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultSubmit<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    kind: jint,
    a: JString<'l>,
    b: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let sa: String = if a.is_null() { String::new() } else { a.mutf8_chars(env)?.into() };
        let sb: String = if b.is_null() { String::new() } else { b.mutf8_chars(env)?.into() };
        send(Msg::VaultSubmit { kind, a: sa, b: sb });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultAction<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    kind: jint,
    a: JString<'l>,
    b: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let sa: String = if a.is_null() { String::new() } else { a.mutf8_chars(env)?.into() };
        let sb: String = if b.is_null() { String::new() } else { b.mutf8_chars(env)?.into() };
        send(Msg::VaultAction { kind, a: sa, b: sb });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVideoFrame<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::VideoFrameReady);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativePlaybackState<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    playing: jboolean,
    buffering: jboolean,
    pos_ms: jlong,
    dur_ms: jlong,
    vid_w: jint,
    vid_h: jint,
) {
    send(Msg::PlaybackState {
        playing,
        buffering,
        pos_ms,
        dur_ms,
        vid_w: vid_w.max(0) as u32,
        vid_h: vid_h.max(0) as u32,
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeSetAudioTracks<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    packed: JString<'l>,
    selected: jint,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let s: String = packed.mutf8_chars(env)?.into();
        let mut tracks = Vec::new();
        for line in s.lines() {
            if let Some((idx_s, lbl)) = line.split_once('\t')
                && let Ok(idx) = idx_s.parse::<i32>()
            {
                tracks.push(AudioTrackEntry { index: idx, label: lbl.to_string() });
            }
        }
        send(Msg::AudioTracks(tracks, selected));
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeSetLocalVideos<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    has_perm: jboolean,
    packed: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let s: String = packed.mutf8_chars(env)?.into();
        let mut items = Vec::new();
        for line in s.lines() {
            let p: Vec<&str> = line.split('\t').collect();
            if p.len() >= 8 {
                items.push(VideoItem {
                    id: p[0].to_string(),
                    title: p[1].to_string(),
                    folder: p[2].to_string(),
                    path: p[3].to_string(),
                    content_uri: p[4].to_string(),
                    size_bytes: p[5].parse().unwrap_or(0),
                    duration_ms: p[6].parse().unwrap_or(0),
                    width: p[7].parse().unwrap_or(0),
                    height: p.get(8).and_then(|v| v.parse().ok()).unwrap_or(0),
                    is_smb: false,
                    is_dir: false,
                    is_subtitle: false,
                    smb_server_id: None,
                });
            }
        }
        send(Msg::LocalVideos { has_perm, items });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeThumbLoaded<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    key: JString<'l>,
    rgba: JByteArray<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let k: String = key.mutf8_chars(env)?.into();
        let bytes = env.convert_byte_array(&rgba)?;
        send(Msg::ThumbLoaded { key: k, rgba: bytes });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAddSmbServer<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    name: JString<'l>,
    host: JString<'l>,
    port: jint,
    share: JString<'l>,
    user: JString<'l>,
    pass: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let name: String = name.mutf8_chars(env)?.into();
        let host: String = host.mutf8_chars(env)?.into();
        let share: String = share.mutf8_chars(env)?.into();
        let username: String = user.mutf8_chars(env)?.into();
        let password: String = pass.mutf8_chars(env)?.into();
        let id = format!("smb_{}", Instant::now().elapsed().as_nanos());
        send(Msg::AddSmbServer(SmbServer {
            id,
            name: if name.trim().is_empty() { host.clone() } else { name },
            host,
            port: if port <= 0 { 445 } else { port as u16 },
            share,
            username,
            password,
        }));
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeOpenUrl<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    title: JString<'l>,
    url: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let t: String = title.mutf8_chars(env)?.into();
        let u: String = url.mutf8_chars(env)?.into();
        send(Msg::OpenNetworkUrl { title: t, url: u });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeOpenIntent<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    uri: JString<'l>,
    path: JString<'l>,
    title: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let u: String = uri.mutf8_chars(env)?.into();
        let p: String = path.mutf8_chars(env)?.into();
        let t: String = title.mutf8_chars(env)?.into();
        send(Msg::OpenExternalIntent { uri: u, path: p, title: t });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeExternalSub<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    name: JString<'l>,
    text: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let n: String = name.mutf8_chars(env)?.into();
        let t: String = text.mutf8_chars(env)?.into();
        send(Msg::ExternalSubLoaded { name: n, text: t });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativePipChanged<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    in_pip: jboolean,
) {
    send(Msg::PipChanged(in_pip));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativePipAction<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    code: jint,
) {
    send(Msg::PipAction(code));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeToast<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    msg: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let m: String = msg.mutf8_chars(env)?.into();
        send(Msg::Toast(m));
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativePlaybackCompleted<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    send(Msg::PlaybackCompleted);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeCreatePlaylist<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    name: JString<'l>,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let n: String = name.mutf8_chars(env)?.into();
        send(Msg::PlaylistCreate(n));
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAddToPlaylist<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    pl_id: JString<'l>,
    new_name: JString<'l>,
    key: JString<'l>,
    title: JString<'l>,
    path: JString<'l>,
    uri: JString<'l>,
    is_url: jboolean,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let pid: String = pl_id.mutf8_chars(env)?.into();
        let nn: String = new_name.mutf8_chars(env)?.into();
        let k: String = key.mutf8_chars(env)?.into();
        let t: String = title.mutf8_chars(env)?.into();
        let p: String = path.mutf8_chars(env)?.into();
        let u: String = uri.mutf8_chars(env)?.into();
        send(Msg::PlaylistAdd {
            pl_id: pid,
            new_name: nn,
            entry: PlaylistEntry { key: k, title: t, path: p, uri: u, is_url, is_vault: false },
        });
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeQueuePlayNext<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    key: JString<'l>,
    title: JString<'l>,
    path: JString<'l>,
    uri: JString<'l>,
    is_url: jboolean,
) {
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let k: String = key.mutf8_chars(env)?.into();
        let t: String = title.mutf8_chars(env)?.into();
        let p: String = path.mutf8_chars(env)?.into();
        let u: String = uri.mutf8_chars(env)?.into();
        send(Msg::QueuePlayNext(PlaylistEntry { key: k, title: t, path: p, uri: u, is_url, is_vault: false }));
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Open<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    width: jint,
    height: jint,
) -> jboolean {
    let b = av1_bridge();
    b.abort.store(false, std::sync::atomic::Ordering::SeqCst);
    {
        let (lock, cv) = &b.fifo;
        lock.lock().unwrap().clear();
        cv.notify_all();
    }
    *b.pending_gl.lock().unwrap() = None;
    let hybrid = b.hybrid_gpu.load(std::sync::atomic::Ordering::Relaxed);
    let threads = b.uhd_threads.load(std::sync::atomic::Ordering::Relaxed);
    let delay = b.uhd_delay.load(std::sync::atomic::Ordering::Relaxed);
    match Av1Decoder::open(width.max(0) as u32, height.max(0) as u32, hybrid, threads, delay) {
        Ok(dec) => {
            *b.dec.lock().unwrap() = Some(dec);
            send(Msg::Av1Mode(true));
            true
        }
        Err(e) => {
            log::error!("AV1 fallback open failed: {e}");
            false
        }
    }
}

/// Feed one compressed AV1 packet directly from Java's direct `ByteBuffer` (zero copy) into `rav1d`.
/// Applies lossless backpressure when 3 decoded frames are queued so RAM stays tight AND zero packets drop.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Feed<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    buf: JByteBuffer<'l>,
    len: jint,
    pts_us: jlong,
) -> jint {
    let b = av1_bridge();
    {
        let (lock, cv) = &b.fifo;
        let mut q = lock.lock().unwrap();
        while q.len() >= 3 && !b.abort.load(std::sync::atomic::Ordering::SeqCst) {
            let (q2, _) = cv.wait_timeout(q, Duration::from_millis(50)).unwrap();
            q = q2;
        }
        if b.abort.load(std::sync::atomic::Ordering::SeqCst) {
            return 0;
        }
    }
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<jint> {
        let sz = len.max(0) as usize;
        if sz == 0 {
            return Ok(0);
        }
        let ptr = env.get_direct_buffer_address(&buf)?;
        let cap = env.get_direct_buffer_capacity(&buf)?;
        if ptr.is_null() || sz > cap {
            return Ok(0);
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, sz) };
        let mut frames = Vec::with_capacity(2);
        if let Some(dec) = b.dec.lock().unwrap().as_mut() {
            dec.decode_packet(slice, pts_us, &mut frames);
        }
        let n = frames.len() as jint;
        if !frames.is_empty() {
            let (lock, cv) = &b.fifo;
            let mut q = lock.lock().unwrap();
            for f in frames {
                q.push_back(f);
            }
            cv.notify_all();
        }
        Ok(n)
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Drain<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) -> jint {
    let b = av1_bridge();
    let mut frames = Vec::new();
    if let Some(dec) = b.dec.lock().unwrap().as_mut() {
        dec.drain_eof(&mut frames);
    }
    let n = frames.len() as jint;
    if !frames.is_empty() {
        let (lock, cv) = &b.fifo;
        let mut q = lock.lock().unwrap();
        for f in frames {
            q.push_back(f);
        }
        cv.notify_all();
    }
    n
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1PeekPts<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    timeout_ms: jint,
) -> jlong {
    let b = av1_bridge();
    let (lock, cv) = &b.fifo;
    let mut q = lock.lock().unwrap();
    if q.is_empty() && timeout_ms > 0 {
        let (q2, _) = cv.wait_timeout(q, Duration::from_millis(timeout_ms as u64)).unwrap();
        q = q2;
    }
    q.front().map_or(-1, |f| f.pts_us())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Present<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) -> jboolean {
    let b = av1_bridge();
    let frame = {
        let (lock, cv) = &b.fifo;
        let mut q = lock.lock().unwrap();
        let f = q.pop_front();
        cv.notify_all();
        f
    };
    if let Some(f) = frame {
        *b.pending_gl.lock().unwrap() = Some(f);
        send(Msg::Av1FrameReady);
        true
    } else {
        false
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Flush<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    let b = av1_bridge();
    if let Some(dec) = b.dec.lock().unwrap().as_mut() {
        dec.flush();
    }
    {
        let (lock, cv) = &b.fifo;
        lock.lock().unwrap().clear();
        cv.notify_all();
    }
    *b.pending_gl.lock().unwrap() = None;
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeAv1Close<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
) {
    let b = av1_bridge();
    b.abort.store(true, std::sync::atomic::Ordering::SeqCst);
    {
        let (lock, cv) = &b.fifo;
        lock.lock().unwrap().clear();
        cv.notify_all();
    }
    *b.pending_gl.lock().unwrap() = None;
    *b.dec.lock().unwrap() = None;
    send(Msg::Av1Mode(false));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeUpdateStatus<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    subtitle: JString<'l>,
    badge: JString<'l>,
    toast: JString<'l>,
) {
    let _ = unowned_env.with_env(|env| -> jni::errors::Result<()> {
        let sub: String = if subtitle.is_null() { String::new() } else { subtitle.mutf8_chars(env)?.into() };
        let bdg: String = if badge.is_null() { String::new() } else { badge.mutf8_chars(env)?.into() };
        let tst: String = if toast.is_null() { String::new() } else { toast.mutf8_chars(env)?.into() };
        send(Msg::UpdateStatus { subtitle: sub, badge: bdg, toast: tst });
        Ok(())
    });
}
