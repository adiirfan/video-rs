//! Pure-Rust responsive Dark Holo Video UI & player state machine.
//! Supports Local library, LAN/SMB browser, Network HLS streams, VLC touch gestures,
//! ASS/SRT subtitle controls, MKV chapters, HLS quality selector, and Android PiP.

use std::time::{Duration, Instant};

use crate::ass::SubtitleDoc;
use crate::hls::HlsVariant;
use crate::mkv::MkvChapter;
use crate::model::{AspectMode, LocalStore, PlaylistEntry, RepeatMode, SmbServer, UserSettings, VideoItem, format_time};

#[derive(Clone, Debug)]
pub enum SettingRow {
    Header(&'static str),
    Item {
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        value: String,
        active: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct LocalGridMetrics {
    pub cols: usize,
    pub max_cols: usize,
    pub pad: f32,
    pub gap: f32,
    pub card_w: f32,
    pub thumb_h: f32,
    pub meta_h: f32,
    pub card_h: f32,
}

pub type R4 = (f32, f32, f32, f32);

pub fn inside(r: R4, x: f32, y: f32) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Browser,
    Player,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserTab {
    Local,
    Vault,
    Lan,
    Network,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerTab {
    Subtitles,
    Audio,
    Chapters,
    Quality,
    Queue,
}

#[derive(Clone, Debug)]
pub struct AudioTrackEntry {
    pub index: i32,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct SubTrackEntry {
    pub id: String,
    pub label: String,
    pub mkv_track_num: Option<u64>,
    pub external_path: Option<String>,
    pub smb_path: Option<(SmbServer, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GestureHud {
    Brightness(f32),
    Volume(f32),
    Seek { target_ms: i64, delta_ms: i64 },
    SpeedBoost(f32),
}

#[derive(Clone, Debug)]
pub enum AppCmd {
    PlayLocal { path: String, uri: String, title: String, resume_ms: i64 },
    PlayVault { id: String, title: String },
    PlayUrl { url: String, title: String, resume_ms: i64, is_hls: bool },
    PlaySmb { server: SmbServer, path: String, title: String, resume_ms: i64 },
    Pause,
    Resume,
    Replay,
    Stop,
    SeekTo(i64),
    SetSpeed(f32),
    SelectAudioTrack(i32),
    SelectSubTrack(Option<usize>),
    PickExternalSubtitle,
    SetBrightness(f32),
    SetVolume(f32),
    ToggleRotate,
    EnterPip,
    RefreshLocal,
    BrowseSmb { server: SmbServer, path: String },
    PromptAddSmb,
    PromptOpenUrl,
    PromptCreatePlaylist,
    PromptVideoMenu { key: String, title: String, path: String, uri: String, is_url: bool },
    RequestStoragePermission,
    RequestAllFilesAccess,
    OpenVaultTab,
    LockVault,
    PromptVaultChangePwd,
    PromptLockLocalVideo { path: String, title: String },
    PromptVaultItemMenu { id: String, title: String },
    SyncSettings,
    PersistStore,
    CheckForUpdates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    None,
    Scroll,
    SeekBar,
    GestureSeek,
    GestureBrightness,
    GestureVolume,
}

pub struct AppState {
    pub screen: Screen,
    pub tab: BrowserTab,
    pub store: LocalStore,
    pub has_permission: bool,

    // Browser lists
    pub local_videos: Vec<VideoItem>,
    pub local_folder_filter: Option<String>,
    pub show_playlists: bool,
    pub active_playlist_id: Option<String>,
    // Active playback queue & repeat/replay state
    pub queue: Vec<PlaylistEntry>,
    pub queue_index: usize,
    pub queue_title: String,
    pub playback_completed: bool,
    // Shared Private Vault (.HoloVault)
    pub vault_unlocked: bool,
    pub vault_exists: bool,
    pub vault_has_all_files: bool,
    pub vault_busy: Option<String>,
    pub vault_videos: Vec<VideoItem>,
    pub playing_is_vault: bool,
    pub smb_active_server: Option<SmbServer>,
    pub smb_path: String,
    pub smb_entries: Vec<VideoItem>,
    pub smb_loading: bool,
    pub scroll_y: f32,
    pub scroll_vel_y: f32,
    scroll_samples: Vec<(Instant, f32)>,
    last_tick: Instant,
    stopped_fling_on_down: bool,

    // Active playback state
    pub playing_key: String,
    pub playing_title: String,
    pub playing_url: String,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub is_live: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub video_w: u32,
    pub video_h: u32,
    pub aspect: AspectMode,
    pub speed: f32,
    pub brightness: f32,
    pub volume: f32,
    pub locked: bool,
    pub in_pip: bool,

    // Tracks, subtitles, chapters, HLS variants
    pub audio_tracks: Vec<AudioTrackEntry>,
    pub selected_audio: i32,
    pub sub_tracks: Vec<SubTrackEntry>,
    pub selected_sub: Option<usize>,
    pub sub_doc: Option<SubtitleDoc>,
    pub sub_delay_ms: i64,
    pub chapters: Vec<MkvChapter>,
    pub hls_variants: Vec<HlsVariant>,
    pub selected_hls: Option<usize>,

    // OSD / drawer / toast
    pub osd_visible: bool,
    pub osd_until: Instant,
    pub drawer: Option<DrawerTab>,
    pub gesture_hud: Option<(GestureHud, Instant)>,
    pub toast: Option<(String, Instant)>,
    pub speed_boosted: bool,

    // Touch tracking
    down_x: f32,
    down_y: f32,
    last_x: f32,
    last_y: f32,
    down_at: Instant,
    drag: DragKind,
    drag_start_pos_ms: i64,
    drag_start_val: f32,
    last_tap: Option<(Instant, f32, f32)>,
    pointer_down: bool,
    pinch_active: bool,
    pinch_anchor_scale: f32,
    pub pinch_visual_scale: f32,
    pub update_status: String,
    pub update_badge: String,
}

impl AppState {
    pub fn new(store: LocalStore) -> AppState {
        let now = Instant::now();
        AppState {
            screen: Screen::Browser,
            tab: BrowserTab::Local,
            store,
            has_permission: true,
            local_videos: Vec::new(),
            local_folder_filter: None,
            show_playlists: false,
            active_playlist_id: None,
            queue: Vec::new(),
            queue_index: 0,
            queue_title: String::new(),
            playback_completed: false,
            vault_unlocked: false,
            vault_exists: false,
            vault_has_all_files: false,
            vault_busy: None,
            vault_videos: Vec::new(),
            playing_is_vault: false,
            smb_active_server: None,
            smb_path: "/".into(),
            smb_entries: Vec::new(),
            smb_loading: false,
            scroll_y: 0.0,
            scroll_vel_y: 0.0,
            scroll_samples: Vec::with_capacity(8),
            last_tick: now,
            stopped_fling_on_down: false,
            playing_key: String::new(),
            playing_title: String::new(),
            playing_url: String::new(),
            is_playing: false,
            is_buffering: false,
            is_live: false,
            position_ms: 0,
            duration_ms: 0,
            video_w: 16,
            video_h: 9,
            aspect: AspectMode::Fit,
            speed: 1.0,
            brightness: 0.6,
            volume: 0.7,
            locked: false,
            in_pip: false,
            audio_tracks: Vec::new(),
            selected_audio: -1,
            sub_tracks: Vec::new(),
            selected_sub: None,
            sub_doc: None,
            sub_delay_ms: 0,
            chapters: Vec::new(),
            hls_variants: Vec::new(),
            selected_hls: None,
            osd_visible: true,
            osd_until: now + Duration::from_secs(4),
            drawer: None,
            gesture_hud: None,
            toast: None,
            speed_boosted: false,
            down_x: 0.0,
            down_y: 0.0,
            last_x: 0.0,
            last_y: 0.0,
            down_at: now,
            drag: DragKind::None,
            drag_start_pos_ms: 0,
            drag_start_val: 0.0,
            last_tap: None,
            pointer_down: false,
            pinch_active: false,
            pinch_anchor_scale: 1.0,
            pinch_visual_scale: 1.0,
            update_status: String::new(),
            update_badge: String::new(),
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, now: Instant) {
        self.toast = Some((msg.into(), now + Duration::from_millis(2200)));
    }

    pub fn show_osd(&mut self, now: Instant) {
        self.osd_visible = true;
        self.osd_until = now + Duration::from_secs(4);
    }

    pub fn open_player_reset(&mut self, key: String, title: String, now: Instant) {
        self.screen = Screen::Player;
        self.playing_key = key;
        self.playing_title = title;
        self.playing_is_vault = false;
        self.is_playing = false;
        self.is_buffering = true;
        self.playback_completed = false;
        self.is_live = false;
        self.position_ms = 0;
        self.duration_ms = 0;
        self.aspect = self.store.settings.default_aspect;
        self.speed = 1.0;
        self.speed_boosted = false;
        self.locked = false;
        self.drawer = None;
        self.scroll_vel_y = 0.0;
        self.audio_tracks.clear();
        self.selected_audio = -1;
        self.sub_tracks.clear();
        self.selected_sub = None;
        self.sub_doc = None;
        self.sub_delay_ms = 0;
        self.chapters.clear();
        self.hls_variants.clear();
        self.selected_hls = None;
        self.show_osd(now);
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.store.settings.repeat_mode
    }

    pub fn cycle_repeat_mode(&mut self, now: Instant) -> Vec<AppCmd> {
        self.store.settings.repeat_mode = self.store.settings.repeat_mode.next();
        self.set_toast(self.store.settings.repeat_mode.toast_label(), now);
        vec![AppCmd::PersistStore]
    }

    pub fn replay_current(&mut self, now: Instant) -> Vec<AppCmd> {
        self.playback_completed = false;
        self.position_ms = 0;
        self.is_playing = true;
        self.show_osd(now);
        vec![AppCmd::Replay]
    }

    pub fn start_queue(&mut self, items: Vec<PlaylistEntry>, start_idx: usize, title: String, now: Instant) -> Vec<AppCmd> {
        if items.is_empty() {
            return Vec::new();
        }
        self.queue = items;
        self.queue_title = title;
        let idx = start_idx.min(self.queue.len() - 1);
        self.play_queue_index(idx, now)
    }

    pub fn play_queue_index(&mut self, idx: usize, now: Instant) -> Vec<AppCmd> {
        let Some(entry) = self.queue.get(idx).cloned() else {
            return Vec::new();
        };
        self.queue_index = idx;
        if entry.is_vault {
            self.open_player_reset(format!("vault:{}", entry.key), entry.title.clone(), now);
            self.playing_is_vault = true;
            return vec![AppCmd::PlayVault { id: entry.key, title: entry.title }];
        }
        let resume_ms = if self.store.settings.resume_enabled {
            self.store.resume.get(&entry.key).map_or(0, |&(p, _)| p)
        } else {
            0
        };
        self.open_player_reset(entry.key.clone(), entry.title.clone(), now);
        if entry.is_url {
            let is_hls = entry.uri.to_ascii_lowercase().contains(".m3u8");
            vec![AppCmd::PlayUrl { url: entry.uri, title: entry.title, resume_ms, is_hls }]
        } else {
            vec![AppCmd::PlayLocal { path: entry.path, uri: entry.uri, title: entry.title, resume_ms }]
        }
    }

    pub fn play_next(&mut self, now: Instant, from_completion: bool) -> Vec<AppCmd> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        if self.queue_index + 1 < self.queue.len() {
            let next = self.queue_index + 1;
            let mut cmds = self.play_queue_index(next, now);
            if from_completion {
                self.set_toast(format!("Next: {}", self.playing_title), now);
            }
            if !self.playing_is_vault && self.store.settings.resume_enabled {
                cmds.push(AppCmd::PersistStore);
            }
            return cmds;
        }
        if self.store.settings.repeat_mode == RepeatMode::All {
            let mut cmds = self.play_queue_index(0, now);
            self.set_toast(format!("Playlist loop: {}", self.playing_title), now);
            if !self.playing_is_vault && self.store.settings.resume_enabled {
                cmds.push(AppCmd::PersistStore);
            }
            return cmds;
        }
        if !from_completion {
            self.set_toast("End of playlist", now);
        }
        Vec::new()
    }

    pub fn play_prev(&mut self, now: Instant) -> Vec<AppCmd> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        if self.position_ms > 3_500 {
            self.position_ms = 0;
            self.playback_completed = false;
            self.show_osd(now);
            return vec![AppCmd::SeekTo(0)];
        }
        if self.queue_index > 0 {
            let prev = self.queue_index - 1;
            return self.play_queue_index(prev, now);
        }
        if self.store.settings.repeat_mode == RepeatMode::All {
            let last = self.queue.len() - 1;
            return self.play_queue_index(last, now);
        }
        self.replay_current(now)
    }

    pub fn on_playback_completed(&mut self, now: Instant) -> Vec<AppCmd> {
        if self.screen != Screen::Player {
            return Vec::new();
        }
        if !self.playing_is_vault {
            self.store.resume.remove(&self.playing_key);
        }
        match self.store.settings.repeat_mode {
            RepeatMode::One => {
                self.set_toast("Replaying video", now);
                self.replay_current(now)
            }
            RepeatMode::All | RepeatMode::Off => {
                let has_next = self.queue_index + 1 < self.queue.len()
                    || (self.store.settings.repeat_mode == RepeatMode::All && self.queue.len() > 1);
                if has_next {
                    self.play_next(now, true)
                } else if self.store.settings.repeat_mode == RepeatMode::All {
                    self.set_toast("Replaying video", now);
                    self.replay_current(now)
                } else {
                    self.is_playing = false;
                    self.playback_completed = true;
                    if self.duration_ms > 0 {
                        self.position_ms = self.duration_ms;
                    }
                    self.show_osd(now);
                    vec![AppCmd::PersistStore]
                }
            }
        }
    }

    pub fn queue_play_next_entry(&mut self, entry: PlaylistEntry, now: Instant) {
        if self.queue.is_empty() {
            self.queue.push(entry);
            self.queue_index = 0;
        } else {
            let ins = (self.queue_index + 1).min(self.queue.len());
            self.queue.insert(ins, entry);
        }
        self.set_toast("Added to play next in queue", now);
    }

    pub fn settings_rows(&self) -> Vec<SettingRow> {
        let cfg = &self.store.settings;
        let hist_count = self.store.resume.len();
        let hist_label = match hist_count {
            0 => "EMPTY".into(),
            1 => "1 ITEM".into(),
            n => format!("{n} ITEMS"),
        };
        vec![
            SettingRow::Header("DISPLAY & PLAYBACK"),
            SettingRow::Item {
                id: "high_hz",
                title: "Highest Refresh Rate",
                subtitle: "Unlock max display Hz (60/90/120/144 Hz)",
                value: if cfg.high_refresh_rate { "MAX HZ".into() } else { "60 HZ".into() },
                active: cfg.high_refresh_rate,
            },
            SettingRow::Item {
                id: "aspect",
                title: "Default Aspect Ratio",
                subtitle: "Initial video scaling when opening a file",
                value: cfg.default_aspect.label().into(),
                active: true,
            },
            SettingRow::Item {
                id: "resume",
                title: "Resume Playback",
                subtitle: "Continue from your last watched position",
                value: if cfg.resume_enabled { "ON".into() } else { "OFF".into() },
                active: cfg.resume_enabled,
            },
            SettingRow::Item {
                id: "auto_pip",
                title: "Auto Picture-in-Picture",
                subtitle: "Enter floating PiP when pressing Home",
                value: if cfg.auto_pip { "ON".into() } else { "OFF".into() },
                active: cfg.auto_pip,
            },
            SettingRow::Item {
                id: "seek_step",
                title: "Double-Tap Seek Step",
                subtitle: "Jump seconds for double-tap & skip buttons",
                value: format!("{}s", cfg.seek_step_s),
                active: true,
            },
            SettingRow::Item {
                id: "boost",
                title: "Long-Press Speed Boost",
                subtitle: "Playback speed while holding the screen",
                value: format!("{:.1}×", cfg.boost_speed),
                active: true,
            },
            SettingRow::Header("AV1 DECODER & GPU OFFLOAD"),
            SettingRow::Item {
                id: "av1_gpu",
                title: "Hybrid GPU CDEF & Film Grain",
                subtitle: "Offload non-ref CDEF & grain to GLES GPU",
                value: if cfg.av1_hybrid_gpu { "ON".into() } else { "OFF".into() },
                active: cfg.av1_hybrid_gpu,
            },
            SettingRow::Item {
                id: "av1_prof",
                title: "AV1 Thread Profile",
                subtitle: "Balance peak 4K AV1 FPS vs battery draw",
                value: cfg.av1_profile.label().into(),
                active: true,
            },
            SettingRow::Item {
                id: "upscaler",
                title: "GPU Upscaler",
                subtitle: "Enlarge low-res video (Anime4K / GSR / FSR / NIS)",
                value: cfg.upscaler.label().into(),
                active: cfg.upscaler != crate::model::UpscalerMode::Off,
            },
            SettingRow::Item {
                id: "smooth",
                title: "Smooth Motion",
                subtitle: "GPU frame interpolation (needs OpenGL ES 3.1)",
                value: cfg.smooth_motion.label().into(),
                active: cfg.smooth_motion != crate::model::SmoothMode::Off,
            },
            SettingRow::Header("SUBTITLES & LIBRARY"),
            SettingRow::Item {
                id: "grid_cols",
                title: "Videos Per Row",
                subtitle: "Pinch in or out on the video list anytime",
                value: if cfg.grid_columns == 0 {
                    "AUTO".into()
                } else {
                    format!("{} / ROW", cfg.grid_columns)
                },
                active: true,
            },
            SettingRow::Item {
                id: "sub_scale",
                title: "Subtitle Text Scale",
                subtitle: "Multiplier applied to ASS/SSA/SRT font size",
                value: format!("{}%", cfg.sub_scale_pct),
                active: true,
            },
            SettingRow::Item {
                id: "clear_hist",
                title: "Clear Watch History",
                subtitle: "Remove all saved resume positions",
                value: hist_label,
                active: hist_count > 0,
            },
            SettingRow::Header("ABOUT"),
            SettingRow::Item {
                id: "updates",
                title: "Check for updates",
                subtitle: "Holo Video v0.3.3 · adiirfan/video-rs (GitHub Releases)",
                value: if self.update_badge.is_empty() {
                    "CHECK".into()
                } else {
                    self.update_badge.clone()
                },
                active: true,
            },
            SettingRow::Item {
                id: "about",
                title: "Holo Video v0.3.3",
                subtitle: "Pure-Rust OpenGL ES 3.0 · rav1d Hybrid GPU CDEF",
                value: "RUST".into(),
                active: true,
            },
        ]
    }

    pub fn local_grid_metrics(&self, content_w: f32, d: f32) -> LocalGridMetrics {
        let wide_grid = content_w / d.max(0.5) >= 560.0;
        let max_cols = if wide_grid { 5 } else { 4 };
        let default_cols = if wide_grid { 3 } else { 2 };
        let cols = if self.store.settings.grid_columns == 0 {
            default_cols
        } else {
            (self.store.settings.grid_columns as usize).clamp(1, max_cols)
        };
        let (pad, gap, meta_h) = match cols {
            1 => (12.0 * d, 12.0 * d, 56.0 * d),
            2 => (12.0 * d, 10.0 * d, 52.0 * d),
            3 => (10.0 * d, 8.0 * d, 40.0 * d),
            _ => (8.0 * d, 6.0 * d, 26.0 * d),
        };
        let card_w = ((content_w - 2.0 * pad - (cols - 1) as f32 * gap) / cols as f32).max(24.0 * d);
        let thumb_h = card_w * 0.5625;
        let card_h = thumb_h + meta_h;
        LocalGridMetrics { cols, max_cols, pad, gap, card_w, thumb_h, meta_h, card_h }
    }

    pub fn max_scroll_y(&self, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32) -> f32 {
        if self.screen == Screen::Player {
            if let Some(dtab) = self.drawer {
                let count = match dtab {
                    DrawerTab::Subtitles => self.sub_tracks.len() + 3,
                    DrawerTab::Audio => self.audio_tracks.len(),
                    DrawerTab::Chapters => self.chapters.len(),
                    DrawerTab::Quality => self.hls_variants.len() + 1,
                    DrawerTab::Queue => self.queue.len().max(1),
                };
                let total_h = count as f32 * 48.0 * d + 24.0 * d;
                let view_h = (h - top_ins - bot_ins - 96.0 * d).max(1.0);
                return (total_h - view_h).max(0.0);
            }
            return 0.0;
        }
        let wide = w / d.max(0.5) >= 600.0;
        let nav_w = if wide { 190.0 * d } else { 0.0 };
        let header_h = 52.0 * d;
        let bottom_h = if wide { 0.0 } else { 54.0 * d };
        let content_w = w - nav_w;
        let content_top = top_ins + header_h;
        let content_bot = h - bot_ins - bottom_h;
        match self.tab {
            BrowserTab::Local => {
                let list_top = content_top + 46.0 * d;
                let view_h = (content_bot - list_top).max(1.0);
                if self.show_playlists {
                    let count = if let Some(pid) = &self.active_playlist_id {
                        self.store.playlists.iter().find(|p| &p.id == pid).map_or(1, |p| p.items.len() + 1)
                    } else {
                        self.store.playlists.len() + 1
                    };
                    let total_h = count as f32 * 64.0 * d + 16.0 * d;
                    return (total_h - view_h).max(0.0);
                }
                let gm = self.local_grid_metrics(content_w, d);
                let count = self.filtered_local_videos().len();
                let rows = count.div_ceil(gm.cols);
                let total_h = rows as f32 * (gm.card_h + gm.gap) + gm.pad;
                (total_h - view_h).max(0.0)
            }
            BrowserTab::Vault => {
                if !self.vault_unlocked {
                    return 0.0;
                }
                let list_top = content_top + 36.0 * d;
                let gm = self.local_grid_metrics(content_w, d);
                let count = self.vault_videos.len();
                let rows = count.div_ceil(gm.cols);
                let total_h = rows as f32 * (gm.card_h + gm.gap) + gm.pad;
                let view_h = (content_bot - list_top).max(1.0);
                (total_h - view_h).max(0.0)
            }
            BrowserTab::Lan => {
                let list_top = content_top + 8.0 * d;
                let count = if self.smb_active_server.is_none() {
                    self.store.smb_servers.len() + 1
                } else {
                    self.smb_entries.len()
                };
                let total_h = count as f32 * 64.0 * d + 16.0 * d;
                let view_h = (content_bot - list_top).max(1.0);
                (total_h - view_h).max(0.0)
            }
            BrowserTab::Network => {
                let list_top = content_top + 8.0 * d;
                let total_h = (self.store.streams.len() + 1) as f32 * 64.0 * d + 16.0 * d;
                let view_h = (content_bot - list_top).max(1.0);
                (total_h - view_h).max(0.0)
            }
            BrowserTab::Settings => {
                let list_top = content_top + 8.0 * d;
                let mut total_h = 16.0 * d;
                for row in self.settings_rows() {
                    total_h += match row {
                        SettingRow::Header(_) => 34.0 * d,
                        SettingRow::Item { .. } => 60.0 * d,
                    };
                }
                let view_h = (content_bot - list_top).max(1.0);
                (total_h - view_h).max(0.0)
            }
        }
    }

    pub fn is_scroll_animating(&self, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32) -> bool {
        if self.screen != Screen::Browser && self.drawer.is_none() {
            return false;
        }
        if (self.pinch_visual_scale - 1.0).abs() > 0.002 && !self.pinch_active {
            return true;
        }
        if self.pointer_down && self.drag == DragKind::Scroll {
            return true;
        }
        if self.scroll_vel_y.abs() > 12.0 * d {
            return true;
        }
        let max_s = self.max_scroll_y(w, h, d, top_ins, bot_ins);
        self.scroll_y < -0.5 || self.scroll_y > max_s + 0.5
    }

    pub fn needs_scroll_frame(&self, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32) -> bool {
        !self.pointer_down && !self.pinch_active && self.is_scroll_animating(w, h, d, top_ins, bot_ins)
    }

    pub fn is_fast_flinging(&self, d: f32) -> bool {
        self.scroll_vel_y.abs() > 900.0 * d
    }

    /// Handle two-finger pinch gestures on the Local video list (`phase`: 0=begin, 1=update, 2=end).
    /// Pinch out (spread apart, `scale > 1`) -> larger thumbnails / fewer videos per row.
    /// Pinch in (pinch together, `scale < 1`) -> denser grid / more videos per row.
    #[allow(clippy::too_many_arguments)]
    pub fn pinch_event(
        &mut self,
        phase: i32,
        scale: f32,
        _mid_x: f32,
        mid_y: f32,
        w: f32,
        h: f32,
        d: f32,
        top_ins: f32,
        bot_ins: f32,
        now: Instant,
    ) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        if phase == 0 {
            self.pointer_down = false;
            self.drag = DragKind::None;
            self.scroll_samples.clear();
            self.stopped_fling_on_down = false;
        }
        let pinch_allowed = self.screen == Screen::Browser
            && ((self.tab == BrowserTab::Local && self.has_permission)
                || (self.tab == BrowserTab::Vault && self.vault_unlocked));
        if !pinch_allowed {
            if phase == 2 {
                self.pinch_active = false;
            }
            return cmds;
        }
        match phase {
            0 => {
                // Cancel any active fling cleanly when a second finger touches down
                self.scroll_vel_y = 0.0;
                self.pinch_active = true;
                self.pinch_anchor_scale = scale.max(0.05);
                self.pinch_visual_scale = 1.0;
            }
            1 => {
                if !self.pinch_active {
                    self.pinch_active = true;
                    self.pinch_anchor_scale = scale.max(0.05);
                }
                let wide = w / d.max(0.5) >= 600.0;
                let nav_w = if wide { 190.0 * d } else { 0.0 };
                let content_w = w - nav_w;
                let list_top = top_ins + 52.0 * d + 46.0 * d;

                let old_gm = self.local_grid_metrics(content_w, d);
                let rel = (scale / self.pinch_anchor_scale.max(0.05)).clamp(0.3, 3.0);
                let mut new_cols = old_gm.cols;
                if rel >= 1.22 && old_gm.cols > 1 {
                    new_cols = old_gm.cols - 1;
                    self.pinch_anchor_scale *= 1.22;
                } else if rel <= 0.80 && old_gm.cols < old_gm.max_cols {
                    new_cols = old_gm.cols + 1;
                    self.pinch_anchor_scale *= 0.80;
                }

                if new_cols != old_gm.cols {
                    // Preserve the item row sitting under the user's fingers
                    let local_y = (mid_y - list_top).max(0.0);
                    let old_step = (old_gm.card_h + old_gm.gap).max(1.0);
                    let anchor_item = ((self.scroll_y + local_y) / old_step).max(0.0) * old_gm.cols as f32;

                    self.store.settings.grid_columns = new_cols as u32;
                    let new_gm = self.local_grid_metrics(content_w, d);
                    let new_step = (new_gm.card_h + new_gm.gap).max(1.0);
                    let new_max = self.max_scroll_y(w, h, d, top_ins, bot_ins);
                    self.scroll_y = ((anchor_item / new_gm.cols as f32) * new_step - local_y).clamp(0.0, new_max);
                    self.set_toast(format!("Grid: {new_cols} / row"), now);
                    cmds.push(AppCmd::PersistStore);
                }

                let post_rel = (scale / self.pinch_anchor_scale.max(0.05)).clamp(0.7, 1.4);
                self.pinch_visual_scale = (1.0 + (post_rel - 1.0) * 0.28).clamp(0.92, 1.08);
            }
            _ => {
                self.pinch_active = false;
            }
        }
        cmds
    }

    /// Advance frame-rate-independent scroll fling & overscroll spring-back (`60/90/120/144 Hz`).
    /// Returns `true` if `scroll_y` moved and the UI should redraw.
    pub fn tick_scroll(&mut self, now: Instant, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32) -> bool {
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;

        if self.screen != Screen::Browser && self.drawer.is_none() {
            self.scroll_vel_y = 0.0;
            return false;
        }
        let mut moved = false;
        if !self.pinch_active && (self.pinch_visual_scale - 1.0).abs() > 0.002 {
            let diff = self.pinch_visual_scale - 1.0;
            let next = diff * (-18.0 * dt).exp();
            self.pinch_visual_scale = if next.abs() < 0.002 { 1.0 } else { 1.0 + next };
            moved = true;
        }
        if self.pointer_down && self.drag == DragKind::Scroll {
            return moved;
        }

        let max_s = self.max_scroll_y(w, h, d, top_ins, bot_ins);
        let prev = self.scroll_y;

        if self.scroll_vel_y.abs() > 12.0 * d {
            self.scroll_y += self.scroll_vel_y * dt;
            // Smooth Android OverScroller-like exponential friction (frame-rate independent!)
            let damp = (-4.2 * dt).exp();
            self.scroll_vel_y *= damp;
            if self.scroll_y < 0.0 {
                self.scroll_y = 0.0;
                self.scroll_vel_y = 0.0;
            } else if self.scroll_y > max_s {
                self.scroll_y = max_s;
                self.scroll_vel_y = 0.0;
            }
            if self.scroll_vel_y.abs() <= 12.0 * d {
                self.scroll_vel_y = 0.0;
            }
        } else {
            self.scroll_vel_y = 0.0;
        }

        // Soft spring-back if overscrolled past top/bottom edge
        if self.scroll_y < 0.0 {
            self.scroll_y *= (-16.0 * dt).exp();
            if self.scroll_y > -0.5 {
                self.scroll_y = 0.0;
            }
        } else if self.scroll_y > max_s {
            let over = self.scroll_y - max_s;
            let next = over * (-16.0 * dt).exp();
            self.scroll_y = if next < 0.5 { max_s } else { max_s + next };
        }

        moved || (self.scroll_y - prev).abs() > 0.05
    }

    pub fn tick(&mut self, now: Instant) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        if let Some((_, until)) = &self.toast && now >= *until {
            self.toast = None;
        }
        if let Some((_, until)) = &self.gesture_hud && now >= *until && !self.pointer_down {
            self.gesture_hud = None;
        }
        if self.screen == Screen::Player
            && self.osd_visible
            && self.is_playing
            && self.drawer.is_none()
            && !self.pointer_down
            && now >= self.osd_until
        {
            self.osd_visible = false;
        }
        // Long-press on player canvas = live speed boost (configurable in Settings)
        if self.screen == Screen::Player
            && self.pointer_down
            && !self.locked
            && !self.osd_visible
            && self.drawer.is_none()
            && self.drag == DragKind::None
            && !self.speed_boosted
            && self.is_playing
            && now >= self.down_at + Duration::from_millis(380)
        {
            let boost = self.store.settings.boost_speed;
            self.speed_boosted = true;
            self.gesture_hud = Some((GestureHud::SpeedBoost(boost), now + Duration::from_secs(60)));
            cmds.push(AppCmd::SetSpeed(boost));
        }
        cmds
    }

    pub fn handle_back(&mut self, now: Instant) -> (bool, Vec<AppCmd>) {
        let mut cmds = Vec::new();
        if self.screen == Screen::Player {
            if self.drawer.is_some() {
                self.drawer = None;
                self.show_osd(now);
                return (true, cmds);
            }
            if self.locked {
                self.set_toast("Tap lock icon to unlock", now);
                self.show_osd(now);
                return (true, cmds);
            }
            if self.store.settings.resume_enabled && !self.playing_is_vault {
                self.store.save_position(&self.playing_key, self.position_ms, self.duration_ms);
                cmds.push(AppCmd::PersistStore);
            }
            cmds.push(AppCmd::Stop);
            self.screen = Screen::Browser;
            self.is_playing = false;
            self.playing_is_vault = false;
            return (true, cmds);
        }
        if self.tab == BrowserTab::Vault {
            if self.vault_unlocked {
                cmds.push(AppCmd::LockVault);
            }
            self.tab = BrowserTab::Local;
            self.scroll_y = 0.0;
            self.scroll_vel_y = 0.0;
            return (true, cmds);
        }
        if self.tab == BrowserTab::Settings {
            self.tab = BrowserTab::Local;
            self.scroll_y = 0.0;
            self.scroll_vel_y = 0.0;
            return (true, cmds);
        }
        if self.tab == BrowserTab::Lan && self.smb_active_server.is_some() {
            if self.smb_path != "/" && !self.smb_path.is_empty() {
                let parent = self.smb_path.trim_end_matches('/');
                let next = match parent.rfind('/') {
                    Some(0) | None => "/".to_string(),
                    Some(i) => parent[..i].to_string(),
                };
                self.smb_path = next.clone();
                self.scroll_y = 0.0;
                if let Some(srv) = self.smb_active_server.clone() {
                    self.smb_loading = true;
                    cmds.push(AppCmd::BrowseSmb { server: srv, path: next });
                }
            } else {
                self.smb_active_server = None;
                self.smb_entries.clear();
                self.scroll_y = 0.0;
            }
            return (true, cmds);
        }
        if self.tab == BrowserTab::Local && self.active_playlist_id.is_some() {
            self.active_playlist_id = None;
            self.scroll_y = 0.0;
            return (true, cmds);
        }
        if self.tab == BrowserTab::Local && self.show_playlists {
            self.show_playlists = false;
            self.scroll_y = 0.0;
            return (true, cmds);
        }
        if self.tab == BrowserTab::Local && self.local_folder_filter.is_some() {
            self.local_folder_filter = None;
            self.scroll_y = 0.0;
            return (true, cmds);
        }
        (false, cmds)
    }

    pub fn filtered_local_videos(&self) -> Vec<&VideoItem> {
        match &self.local_folder_filter {
            Some(f) => self.local_videos.iter().filter(|v| &v.folder == f).collect(),
            None => self.local_videos.iter().collect(),
        }
    }

    pub fn local_folders(&self) -> Vec<String> {
        let mut folders: Vec<String> = Vec::new();
        for v in &self.local_videos {
            if !v.folder.is_empty() && !folders.contains(&v.folder) {
                folders.push(v.folder.clone());
            }
        }
        folders.sort();
        folders
    }

    pub fn touch_down(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
        self.down_x = x;
        self.down_y = y;
        self.last_x = x;
        self.last_y = y;
        self.down_at = now;
        self.drag = DragKind::None;
        self.pointer_down = true;
        self.stopped_fling_on_down = false;
        self.scroll_samples.clear();
        self.scroll_samples.push((now, y));
        // Touching while list is flinging catches & stops it immediately (without triggering an accidental tap!)
        if (self.screen == Screen::Browser || self.drawer.is_some()) && self.scroll_vel_y.abs() > 120.0 * d {
            self.scroll_vel_y = 0.0;
            self.stopped_fling_on_down = true;
        } else {
            self.scroll_vel_y = 0.0;
        }
        let mut cmds = Vec::new();

        if self.screen == Screen::Player && self.osd_visible && !self.locked && self.drawer.is_none() {
            let seek_y = h - bot_ins - 62.0 * d;
            if y >= seek_y - 20.0 * d && y <= seek_y + 20.0 * d && x >= 16.0 * d && x <= w - 16.0 * d && self.duration_ms > 0 {
                self.drag = DragKind::SeekBar;
                let frac = ((x - 16.0 * d) / (w - 32.0 * d).max(1.0)).clamp(0.0, 1.0);
                let target = (frac as f64 * self.duration_ms as f64).round() as i64;
                self.position_ms = target;
                self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: 0 }, now + Duration::from_secs(2)));
                cmds.push(AppCmd::SeekTo(target));
            }
        }
        let _ = top_ins;
        cmds
    }

    pub fn touch_move(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        if !self.pointer_down {
            return cmds;
        }
        let dx_total = x - self.down_x;
        let dy_total = y - self.down_y;
        let dy_step = y - self.last_y;
        self.last_x = x;
        self.last_y = y;

        if self.screen == Screen::Browser || self.drawer.is_some() {
            // Track recent samples over a 90 ms window for silky, noise-free fling velocity
            self.scroll_samples.push((now, y));
            while self.scroll_samples.len() > 2
                && now.saturating_duration_since(self.scroll_samples[0].0) > Duration::from_millis(90)
            {
                self.scroll_samples.remove(0);
            }
            if self.scroll_samples.len() > 10 {
                self.scroll_samples.remove(0);
            }

            if self.drag == DragKind::None && dy_total.abs() > 5.0 * d {
                self.drag = DragKind::Scroll;
            }
            if self.drag == DragKind::Scroll {
                let max_s = self.max_scroll_y(w, h, d, top_ins, bot_ins);
                let mut delta = -dy_step;
                // Soft rubber-band resistance if pulling past top/bottom bounds
                if (self.scroll_y < 0.0 && delta < 0.0) || (self.scroll_y > max_s && delta > 0.0) {
                    delta *= 0.28;
                }
                let over_limit = 72.0 * d;
                self.scroll_y = (self.scroll_y + delta).clamp(-over_limit, max_s + over_limit);
            }
            return cmds;
        }

        if self.locked || self.in_pip || self.speed_boosted {
            return cmds;
        }

        if self.drag == DragKind::SeekBar && self.duration_ms > 0 {
            let frac = ((x - 16.0 * d) / (w - 32.0 * d).max(1.0)).clamp(0.0, 1.0);
            let target = (frac as f64 * self.duration_ms as f64).round() as i64;
            self.position_ms = target;
            self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: 0 }, now + Duration::from_secs(2)));
            cmds.push(AppCmd::SeekTo(target));
            return cmds;
        }

        // VLC-style gestures on player canvas
        let thresh = 16.0 * d;
        if self.drag == DragKind::None && dx_total.hypot(dy_total) >= thresh {
            if dx_total.abs() > dy_total.abs() * 1.2 && self.duration_ms > 0 {
                self.drag = DragKind::GestureSeek;
                self.drag_start_pos_ms = self.position_ms;
            } else if self.down_x < w * 0.5 {
                self.drag = DragKind::GestureBrightness;
                self.drag_start_val = self.brightness;
            } else {
                self.drag = DragKind::GestureVolume;
                self.drag_start_val = self.volume;
            }
        }

        match self.drag {
            DragKind::GestureSeek => {
                // Full screen width drag = +/- 90 seconds scrub
                let delta_ms = ((dx_total / w.max(1.0)) * 90_000.0).round() as i64;
                let target = (self.drag_start_pos_ms + delta_ms).clamp(0, self.duration_ms);
                self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms }, now + Duration::from_secs(2)));
            }
            DragKind::GestureBrightness => {
                let delta = -(dy_total / (h * 0.55).max(1.0));
                self.brightness = (self.drag_start_val + delta).clamp(0.05, 1.0);
                self.gesture_hud = Some((GestureHud::Brightness(self.brightness), now + Duration::from_millis(900)));
                cmds.push(AppCmd::SetBrightness(self.brightness));
            }
            DragKind::GestureVolume => {
                let delta = -(dy_total / (h * 0.55).max(1.0));
                self.volume = (self.drag_start_val + delta).clamp(0.0, 1.0);
                self.gesture_hud = Some((GestureHud::Volume(self.volume), now + Duration::from_millis(900)));
                cmds.push(AppCmd::SetVolume(self.volume));
            }
            _ => {}
        }
        let _ = bot_ins;
        cmds
    }

    pub fn touch_cancel(&mut self) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        self.pointer_down = false;
        self.drag = DragKind::None;
        self.stopped_fling_on_down = false;
        self.scroll_samples.clear();
        if self.speed_boosted {
            self.speed_boosted = false;
            self.gesture_hud = None;
            cmds.push(AppCmd::SetSpeed(self.speed));
        }
        cmds
    }

    pub fn touch_up(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        self.pointer_down = false;

        if self.speed_boosted {
            self.speed_boosted = false;
            self.gesture_hud = None;
            cmds.push(AppCmd::SetSpeed(self.speed));
            self.drag = DragKind::None;
            return cmds;
        }

        if self.drag == DragKind::GestureSeek {
            if let Some((GestureHud::Seek { target_ms, .. }, _)) = self.gesture_hud {
                self.position_ms = target_ms;
                cmds.push(AppCmd::SeekTo(target_ms));
            }
            self.gesture_hud = Some((
                self.gesture_hud.map(|(g, _)| g).unwrap_or(GestureHud::Seek { target_ms: self.position_ms, delta_ms: 0 }),
                now + Duration::from_millis(700),
            ));
            self.drag = DragKind::None;
            return cmds;
        }
        if self.drag == DragKind::Scroll {
            // Compute fling velocity from the rolling 90 ms touch sample window!
            if self.scroll_samples.len() >= 2 {
                let (t0, y0) = self.scroll_samples[0];
                let (t1, y1) = *self.scroll_samples.last().unwrap();
                let dt = t1.saturating_duration_since(t0).as_secs_f32();
                // Ignore stale release if user paused finger > 110 ms before lifting
                let since_last = now.saturating_duration_since(t1).as_secs_f32();
                if dt >= 0.008 && since_last < 0.11 {
                    let v = (-(y1 - y0) / dt).clamp(-11_000.0 * d, 11_000.0 * d);
                    if v.abs() > 90.0 * d {
                        self.scroll_vel_y = v;
                    }
                }
            }
            self.scroll_samples.clear();
            self.last_tick = now;
            self.drag = DragKind::None;
            return cmds;
        }
        if self.drag != DragKind::None {
            self.drag = DragKind::None;
            return cmds;
        }
        if self.stopped_fling_on_down {
            self.stopped_fling_on_down = false;
            return cmds;
        }
        // Ignore horizontal drags / edge swipes so they never fire an accidental tap
        if (x - self.down_x).hypot(y - self.down_y) > 14.0 * d {
            return cmds;
        }

        // Handle taps!
        if self.screen == Screen::Browser {
            return self.tap_browser(x, y, w, h, d, top_ins, bot_ins, now);
        }
        self.tap_player(x, y, w, h, d, top_ins, bot_ins, now)
    }

    fn tap_browser(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
        let mut cmds = Vec::new();
        let wide = w / d.max(0.5) >= 600.0;
        let nav_w = if wide { 190.0 * d } else { 0.0 };
        let header_h = 52.0 * d;
        let bottom_h = if wide { 0.0 } else { 54.0 * d };

        // Bottom tab bar (portrait) or left sidebar (wide/unfolded) — 5 tabs!
        if wide && x < nav_w {
            let ty = y - (top_ins + header_h + 12.0 * d);
            if ty >= 0.0 {
                let idx = (ty / (48.0 * d)) as usize;
                let new_tab = match idx {
                    0 => Some(BrowserTab::Local),
                    1 => Some(BrowserTab::Vault),
                    2 => Some(BrowserTab::Lan),
                    3 => Some(BrowserTab::Network),
                    4 => Some(BrowserTab::Settings),
                    _ => None,
                };
                if let Some(t) = new_tab {
                    self.tab = t;
                    self.scroll_y = 0.0;
                    self.scroll_vel_y = 0.0;
                    if t == BrowserTab::Local {
                        cmds.push(AppCmd::RefreshLocal);
                    } else if t == BrowserTab::Vault {
                        cmds.push(AppCmd::OpenVaultTab);
                    }
                    return cmds;
                }
            }
            return cmds;
        }
        if !wide && y >= h - bot_ins - bottom_h {
            let slot = ((x / (w / 5.0)) as usize).min(4);
            self.tab = match slot {
                0 => BrowserTab::Local,
                1 => BrowserTab::Vault,
                2 => BrowserTab::Lan,
                3 => BrowserTab::Network,
                _ => BrowserTab::Settings,
            };
            self.scroll_y = 0.0;
            self.scroll_vel_y = 0.0;
            if self.tab == BrowserTab::Local {
                cmds.push(AppCmd::RefreshLocal);
            } else if self.tab == BrowserTab::Vault {
                cmds.push(AppCmd::OpenVaultTab);
            }
            return cmds;
        }

        // Top action button(s) on right side of header
        if y >= top_ins && y < top_ins + header_h {
            if self.tab == BrowserTab::Vault {
                if self.vault_unlocked {
                    if x >= w - 76.0 * d {
                        cmds.push(AppCmd::LockVault);
                        return cmds;
                    }
                    if x >= w - 144.0 * d {
                        cmds.push(AppCmd::PromptVaultChangePwd);
                        return cmds;
                    }
                } else if x >= w - 110.0 * d {
                    cmds.push(AppCmd::OpenVaultTab);
                    return cmds;
                }
                return cmds;
            }
            if x >= w - 120.0 * d {
                match self.tab {
                    BrowserTab::Local => {
                        if self.show_playlists {
                            if let Some(pid) = self.active_playlist_id.clone() {
                                if let Some(pl) = self.store.playlists.iter().find(|p| p.id == pid).cloned() {
                                    if pl.items.is_empty() {
                                        self.set_toast("Playlist is empty — long-press videos in ALL to add", now);
                                    } else {
                                        cmds.extend(self.start_queue(pl.items, 0, pl.name, now));
                                    }
                                }
                            } else {
                                cmds.push(AppCmd::PromptCreatePlaylist);
                            }
                        } else {
                            cmds.push(AppCmd::RefreshLocal);
                        }
                    }
                    BrowserTab::Vault => {}
                    BrowserTab::Lan => cmds.push(AppCmd::PromptAddSmb),
                    BrowserTab::Network => cmds.push(AppCmd::PromptOpenUrl),
                    BrowserTab::Settings => {
                        self.store.settings = UserSettings::default();
                        self.set_toast("Settings reset to defaults", now);
                        cmds.push(AppCmd::SyncSettings);
                        cmds.push(AppCmd::PersistStore);
                    }
                }
                return cmds;
            }
            if self.tab == BrowserTab::Local && self.active_playlist_id.is_some() && x < nav_w + 56.0 * d {
                self.active_playlist_id = None;
                self.scroll_y = 0.0;
                return cmds;
            }
            if self.tab == BrowserTab::Lan && self.smb_active_server.is_some() && x < nav_w + 56.0 * d {
                let (_, back_cmds) = self.handle_back(now);
                return back_cmds;
            }
            return cmds;
        }

        let content_x = nav_w;
        let content_w = w - nav_w;
        let content_top = top_ins + header_h;
        let is_long_press = now.saturating_duration_since(self.down_at) >= Duration::from_millis(420);

        match self.tab {
            BrowserTab::Local => {
                if !self.has_permission {
                    cmds.push(AppCmd::RequestStoragePermission);
                    return cmds;
                }
                // Folder & Playlists chips strip (40dp tall)
                let chip_h = 40.0 * d;
                if y >= content_top && y < content_top + chip_h {
                    let folders = self.local_folders();
                    let mut cx = content_x + 12.0 * d;
                    let all_w = 56.0 * d;
                    if x >= cx && x < cx + all_w {
                        self.show_playlists = false;
                        self.active_playlist_id = None;
                        self.local_folder_filter = None;
                        self.scroll_y = 0.0;
                        return cmds;
                    }
                    cx += all_w + 8.0 * d;
                    let pl_w = 88.0 * d;
                    if x >= cx && x < cx + pl_w {
                        self.show_playlists = true;
                        self.active_playlist_id = None;
                        self.local_folder_filter = None;
                        self.scroll_y = 0.0;
                        return cmds;
                    }
                    cx += pl_w + 8.0 * d;
                    for f in folders {
                        let cw = (f.chars().count().min(14) as f32 * 8.5 + 24.0) * d;
                        if x >= cx && x < cx + cw {
                            self.show_playlists = false;
                            self.active_playlist_id = None;
                            self.local_folder_filter = Some(f);
                            self.scroll_y = 0.0;
                            return cmds;
                        }
                        cx += cw + 8.0 * d;
                    }
                    return cmds;
                }

                // Playlists browser & playlist detail view
                if self.show_playlists {
                    let list_top = content_top + chip_h + 6.0 * d;
                    let row_h = 64.0 * d;
                    let rel_y = y - list_top + self.scroll_y;
                    if rel_y < 0.0 {
                        return cmds;
                    }
                    let row = (rel_y / row_h) as usize;
                    if let Some(pid) = self.active_playlist_id.clone() {
                        if let Some(pl) = self.store.playlists.iter().find(|p| p.id == pid).cloned() {
                            if row == 0 {
                                if pl.items.is_empty() {
                                    self.set_toast("Long-press any video in ALL to add it here", now);
                                } else {
                                    cmds.extend(self.start_queue(pl.items, 0, pl.name, now));
                                }
                            } else if let Some(idx) = row.checked_sub(1) && idx < pl.items.len() {
                                if x >= w - 52.0 * d {
                                    self.store.remove_from_playlist(&pid, idx);
                                    cmds.push(AppCmd::PersistStore);
                                    self.set_toast("Removed from playlist", now);
                                } else {
                                    cmds.extend(self.start_queue(pl.items, idx, pl.name, now));
                                }
                            }
                        }
                    } else if row == 0 {
                        cmds.push(AppCmd::PromptCreatePlaylist);
                    } else if let Some(idx) = row.checked_sub(1) && let Some(pl) = self.store.playlists.get(idx).cloned() {
                        if x >= w - 52.0 * d {
                            self.store.delete_playlist(&pl.id);
                            cmds.push(AppCmd::PersistStore);
                            self.set_toast(format!("Deleted playlist \"{}\"", pl.name), now);
                        } else if x >= w - 122.0 * d {
                            if pl.items.is_empty() {
                                self.set_toast("Playlist is empty", now);
                            } else {
                                cmds.extend(self.start_queue(pl.items, 0, pl.name, now));
                            }
                        } else {
                            self.active_playlist_id = Some(pl.id);
                            self.scroll_y = 0.0;
                        }
                    }
                    return cmds;
                }

                // Video grid (pinch-configurable 1..=4 portrait, 1..=5 landscape)
                let list_top = content_top + chip_h + 6.0 * d;
                let gm = self.local_grid_metrics(content_w, d);
                let cols = gm.cols;
                let pad = gm.pad;
                let gap = gm.gap;
                let card_w = gm.card_w;
                let card_h = gm.card_h;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y >= 0.0 && x >= content_x + pad {
                    let col = ((x - content_x - pad) / (card_w + gap)) as usize;
                    let row = (rel_y / (card_h + gap)) as usize;
                    let idx = row * cols + col.min(cols - 1);
                    let list: Vec<VideoItem> = self.filtered_local_videos().into_iter().cloned().collect();
                    if let Some(v) = list.get(idx) {
                        let key = if !v.path.is_empty() { v.path.clone() } else { v.content_uri.clone() };
                        if is_long_press {
                            cmds.push(AppCmd::PromptVideoMenu {
                                key,
                                title: v.title.clone(),
                                path: v.path.clone(),
                                uri: v.content_uri.clone(),
                                is_url: false,
                            });
                            return cmds;
                        }
                        let q_items: Vec<PlaylistEntry> = list
                            .iter()
                            .map(|it| PlaylistEntry {
                                key: if !it.path.is_empty() { it.path.clone() } else { it.content_uri.clone() },
                                title: it.title.clone(),
                                path: it.path.clone(),
                                uri: it.content_uri.clone(),
                                is_url: false,
                                is_vault: false,
                            })
                            .collect();
                        let q_name = self.local_folder_filter.clone().unwrap_or_else(|| "Local Videos".into());
                        cmds.extend(self.start_queue(q_items, idx, q_name, now));
                    }
                }
            }
            BrowserTab::Vault => {
                if !self.vault_has_all_files {
                    cmds.push(AppCmd::RequestAllFilesAccess);
                    return cmds;
                }
                if !self.vault_unlocked {
                    cmds.push(AppCmd::OpenVaultTab);
                    return cmds;
                }
                let list_top = content_top + 36.0 * d;
                let gm = self.local_grid_metrics(content_w, d);
                let cols = gm.cols;
                let pad = gm.pad;
                let gap = gm.gap;
                let card_w = gm.card_w;
                let card_h = gm.card_h;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y >= 0.0 && x >= content_x + pad {
                    let col = ((x - content_x - pad) / (card_w + gap)) as usize;
                    let row = (rel_y / (card_h + gap)) as usize;
                    let idx = row * cols + col.min(cols - 1);
                    let card_x = content_x + pad + col.min(cols - 1) as f32 * (card_w + gap);
                    let card_local_x = x - card_x;
                    let card_local_y = rel_y - row as f32 * (card_h + gap);
                    let hit_menu = card_local_x >= card_w - 34.0 * d && card_local_y >= gm.thumb_h;
                    if let Some(v) = self.vault_videos.get(idx).cloned() {
                        if is_long_press || hit_menu {
                            cmds.push(AppCmd::PromptVaultItemMenu {
                                id: v.id,
                                title: v.title,
                            });
                        } else {
                            let q_items: Vec<PlaylistEntry> = self
                                .vault_videos
                                .iter()
                                .map(|it| PlaylistEntry {
                                    key: it.id.clone(),
                                    title: it.title.clone(),
                                    path: String::new(),
                                    uri: String::new(),
                                    is_url: false,
                                    is_vault: true,
                                })
                                .collect();
                            cmds.extend(self.start_queue(q_items, idx, "Private Vault".into(), now));
                        }
                    }
                }
            }
            BrowserTab::Lan => {
                let list_top = content_top + 8.0 * d;
                let row_h = 64.0 * d;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y < 0.0 {
                    return cmds;
                }
                let idx = (rel_y / row_h) as usize;
                if self.smb_active_server.is_none() {
                    if let Some(srv) = self.store.smb_servers.get(idx).cloned() {
                        // Delete button on far right?
                        if x >= w - 52.0 * d {
                            self.store.smb_servers.remove(idx);
                            cmds.push(AppCmd::PersistStore);
                            self.set_toast("Removed SMB server", now);
                        } else {
                            self.smb_active_server = Some(srv.clone());
                            self.smb_path = "/".into();
                            self.smb_entries.clear();
                            self.smb_loading = true;
                            self.scroll_y = 0.0;
                            cmds.push(AppCmd::BrowseSmb { server: srv, path: "/".into() });
                        }
                    } else if idx == self.store.smb_servers.len() {
                        cmds.push(AppCmd::PromptAddSmb);
                    }
                } else if let Some(item) = self.smb_entries.get(idx).cloned()
                    && let Some(srv) = self.smb_active_server.clone()
                {
                    if item.is_dir {
                        self.smb_path = item.path.clone();
                        self.smb_loading = true;
                        self.scroll_y = 0.0;
                        cmds.push(AppCmd::BrowseSmb { server: srv, path: item.path });
                    } else if !item.is_subtitle {
                        let key = format!("smb://{}/{}{}", srv.host, srv.share, item.path);
                        let resume_ms = self.store.resume.get(&key).map_or(0, |&(p, _)| p);
                        self.open_player_reset(key, item.title.clone(), now);
                        cmds.push(AppCmd::PlaySmb { server: srv, path: item.path, title: item.title, resume_ms });
                    }
                }
            }
            BrowserTab::Network => {
                let list_top = content_top + 8.0 * d;
                let row_h = 64.0 * d;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y < 0.0 {
                    return cmds;
                }
                let idx = (rel_y / row_h) as usize;
                if idx == 0 {
                    cmds.push(AppCmd::PromptOpenUrl);
                } else if let Some(st) = self.store.streams.get(idx - 1).cloned() {
                    if x >= w - 52.0 * d {
                        self.store.streams.remove(idx - 1);
                        cmds.push(AppCmd::PersistStore);
                    } else if is_long_press {
                        cmds.push(AppCmd::PromptVideoMenu {
                            key: st.url.clone(),
                            title: st.title.clone(),
                            path: String::new(),
                            uri: st.url.clone(),
                            is_url: true,
                        });
                    } else {
                        let q_items: Vec<PlaylistEntry> = self
                            .store
                            .streams
                            .iter()
                            .map(|s| PlaylistEntry {
                                key: s.url.clone(),
                                title: s.title.clone(),
                                path: String::new(),
                                uri: s.url.clone(),
                                is_url: true,
                                is_vault: false,
                            })
                            .collect();
                        cmds.extend(self.start_queue(q_items, idx - 1, "HLS & Streams".into(), now));
                    }
                }
            }
            BrowserTab::Settings => {
                let list_top = content_top + 8.0 * d;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y < 0.0 {
                    return cmds;
                }
                let mut cur_y = 0.0f32;
                let mut hit_id: Option<&'static str> = None;
                for row in self.settings_rows() {
                    let rh = match row {
                        SettingRow::Header(_) => 34.0 * d,
                        SettingRow::Item { .. } => 60.0 * d,
                    };
                    if rel_y >= cur_y && rel_y < cur_y + rh {
                        if let SettingRow::Item { id, .. } = row {
                            hit_id = Some(id);
                        }
                        break;
                    }
                    cur_y += rh;
                }
                if let Some(id) = hit_id {
                    let msg: Option<String> = match id {
                        "high_hz" => {
                            let cfg = &mut self.store.settings;
                            cfg.high_refresh_rate = !cfg.high_refresh_rate;
                            Some(if cfg.high_refresh_rate {
                                "Refresh rate: Highest supported".into()
                            } else {
                                "Refresh rate: 60 Hz".into()
                            })
                        }
                        "aspect" => {
                            let cfg = &mut self.store.settings;
                            cfg.default_aspect = cfg.default_aspect.next();
                            Some(format!("Default aspect: {}", cfg.default_aspect.label()))
                        }
                        "resume" => {
                            let cfg = &mut self.store.settings;
                            cfg.resume_enabled = !cfg.resume_enabled;
                            Some(if cfg.resume_enabled { "Resume playback: ON" } else { "Resume playback: OFF" }.into())
                        }
                        "auto_pip" => {
                            let cfg = &mut self.store.settings;
                            cfg.auto_pip = !cfg.auto_pip;
                            Some(if cfg.auto_pip { "Auto PiP: ON" } else { "Auto PiP: OFF" }.into())
                        }
                        "seek_step" => {
                            let cfg = &mut self.store.settings;
                            cfg.seek_step_s = match cfg.seek_step_s {
                                5 => 10,
                                10 => 15,
                                15 => 30,
                                _ => 5,
                            };
                            Some(format!("Seek step: {}s", cfg.seek_step_s))
                        }
                        "boost" => {
                            let cfg = &mut self.store.settings;
                            cfg.boost_speed = if cfg.boost_speed < 1.75 {
                                2.0
                            } else if cfg.boost_speed < 2.25 {
                                2.5
                            } else if cfg.boost_speed < 2.75 {
                                3.0
                            } else {
                                1.5
                            };
                            Some(format!("Long-press speed: {:.1}×", cfg.boost_speed))
                        }
                        "av1_gpu" => {
                            let cfg = &mut self.store.settings;
                            cfg.av1_hybrid_gpu = !cfg.av1_hybrid_gpu;
                            Some(if cfg.av1_hybrid_gpu {
                                "AV1 Hybrid GPU CDEF: ON".into()
                            } else {
                                "AV1 Hybrid GPU CDEF: OFF (CPU only)".into()
                            })
                        }
                        "av1_prof" => {
                            let cfg = &mut self.store.settings;
                            cfg.av1_profile = cfg.av1_profile.next();
                            Some(format!("AV1 profile: {}", cfg.av1_profile.label()))
                        }
                        "upscaler" => {
                            let cfg = &mut self.store.settings;
                            cfg.upscaler = cfg.upscaler.next();
                            Some(format!("Upscaler: {}", cfg.upscaler.label()))
                        }
                        "smooth" => {
                            let cfg = &mut self.store.settings;
                            cfg.smooth_motion = cfg.smooth_motion.next();
                            Some(format!("Smooth motion: {}", cfg.smooth_motion.label()))
                        }
                        "grid_cols" => {
                            let cfg = &mut self.store.settings;
                            cfg.grid_columns = match cfg.grid_columns {
                                0 => 1,
                                1 => 2,
                                2 => 3,
                                3 => 4,
                                _ => 0,
                            };
                            Some(if cfg.grid_columns == 0 {
                                "Videos per row: AUTO".into()
                            } else {
                                format!("Videos per row: {}", cfg.grid_columns)
                            })
                        }
                        "sub_scale" => {
                            let cfg = &mut self.store.settings;
                            cfg.sub_scale_pct = match cfg.sub_scale_pct {
                                80 => 100,
                                100 => 120,
                                120 => 140,
                                _ => 80,
                            };
                            Some(format!("Subtitle scale: {}%", cfg.sub_scale_pct))
                        }
                        "clear_hist" => {
                            let n = self.store.resume.len();
                            self.store.resume.clear();
                            Some(format!("Cleared {n} saved resume item(s)"))
                        }
                        "updates" => {
                            cmds.push(AppCmd::CheckForUpdates);
                            None
                        }
                        "about" => Some("Holo Video v0.3.3 · Pure-Rust GPU Player".into()),
                        _ => None,
                    };
                    if let Some(m) = msg {
                        self.set_toast(m, now);
                    }
                    cmds.push(AppCmd::SyncSettings);
                    cmds.push(AppCmd::PersistStore);
                }
            }
        }
        cmds
    }

    fn tap_player(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, top_ins: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
        let mut cmds = Vec::new();

        // Drawer open?
        if let Some(dtab) = self.drawer {
            let dw = (300.0 * d).min(w * 0.82);
            let dx = w - dw;
            if x < dx {
                self.drawer = None;
                self.show_osd(now);
                return cmds;
            }
            // Drawer tab strip at top (5 tabs: SUBS | AUDIO | CHAPS | HLS | QUEUE)
            let tab_y = top_ins + 46.0 * d;
            if y >= top_ins && y < tab_y {
                let idx = (((x - dx) / (dw / 5.0)) as usize).min(4);
                self.drawer = Some(match idx {
                    0 => DrawerTab::Subtitles,
                    1 => DrawerTab::Audio,
                    2 => DrawerTab::Chapters,
                    3 => DrawerTab::Quality,
                    _ => DrawerTab::Queue,
                });
                self.scroll_y = 0.0;
                return cmds;
            }
            let row_h = 46.0 * d;
            let rel_y = y - (tab_y + 8.0 * d) + self.scroll_y;
            if rel_y >= 0.0 {
                let row = (rel_y / row_h) as usize;
                match dtab {
                    DrawerTab::Subtitles => {
                        if row == 0 {
                            // Subtitle delay controls: [-100ms] [0ms] [+100ms]
                            let part = ((x - dx) / (dw / 3.0)) as usize;
                            match part {
                                0 => self.sub_delay_ms -= 100,
                                1 => self.sub_delay_ms = 0,
                                _ => self.sub_delay_ms += 100,
                            }
                            self.set_toast(format!("Sub delay: {:+} ms", self.sub_delay_ms), now);
                        } else if row == 1 {
                            cmds.push(AppCmd::PickExternalSubtitle);
                        } else if row == 2 {
                            self.selected_sub = None;
                            self.sub_doc = None;
                            cmds.push(AppCmd::SelectSubTrack(None));
                            self.set_toast("Subtitles OFF", now);
                        } else if let Some(ti) = row.checked_sub(3) && ti < self.sub_tracks.len() {
                            self.selected_sub = Some(ti);
                            cmds.push(AppCmd::SelectSubTrack(Some(ti)));
                            self.set_toast(format!("Sub: {}", self.sub_tracks[ti].label), now);
                        }
                    }
                    DrawerTab::Audio => {
                        if let Some(a) = self.audio_tracks.get(row) {
                            self.selected_audio = a.index;
                            cmds.push(AppCmd::SelectAudioTrack(a.index));
                            self.set_toast(format!("Audio: {}", a.label), now);
                        }
                    }
                    DrawerTab::Chapters => {
                        if let Some(ch) = self.chapters.get(row) {
                            self.position_ms = ch.start_ms;
                            cmds.push(AppCmd::SeekTo(ch.start_ms));
                            self.set_toast(format!("Chapter: {}", ch.title), now);
                            self.drawer = None;
                        }
                    }
                    DrawerTab::Quality => {
                        if let Some(v) = self.hls_variants.get(row).cloned() {
                            self.selected_hls = Some(row);
                            let resume_ms = self.position_ms;
                            cmds.push(AppCmd::PlayUrl {
                                url: v.url,
                                title: self.playing_title.clone(),
                                resume_ms,
                                is_hls: true,
                            });
                            self.set_toast(format!("Quality: {}", v.label), now);
                            self.drawer = None;
                        }
                    }
                    DrawerTab::Queue => {
                        if row < self.queue.len() {
                            cmds.extend(self.play_queue_index(row, now));
                            self.drawer = None;
                        }
                    }
                }
            }
            return cmds;
        }

        // Screen lock mode: only unlock button in top-left works
        if self.locked {
            if self.osd_visible && x < 72.0 * d && y >= top_ins && y < top_ins + 72.0 * d {
                self.locked = false;
                self.set_toast("Controls unlocked", now);
                self.show_osd(now);
            } else {
                self.osd_visible = !self.osd_visible;
                self.osd_until = now + Duration::from_secs(3);
            }
            return cmds;
        }

        // Check OSD controls if visible
        if self.osd_visible {
            // Top bar (52dp)
            if y >= top_ins && y < top_ins + 54.0 * d {
                if x < 54.0 * d {
                    let (_, back_cmds) = self.handle_back(now);
                    return back_cmds;
                }
                if x >= w - 50.0 * d {
                    self.locked = true;
                    self.osd_visible = false;
                    self.set_toast("Controls locked", now);
                    return cmds;
                }
                if x >= w - 104.0 * d {
                    self.drawer = Some(DrawerTab::Subtitles);
                    self.scroll_y = 0.0;
                    return cmds;
                }
                if x >= w - 158.0 * d {
                    cmds.push(AppCmd::EnterPip);
                    return cmds;
                }
                self.show_osd(now);
                return cmds;
            }

            // Bottom control bar (50dp)
            let bar_y = h - bot_ins - 46.0 * d;
            if y >= bar_y {
                let slot_w = w / 5.0;
                let slot = ((x / slot_w) as usize).min(4);
                match slot {
                    0 => {
                        self.speed = match self.speed {
                            s if s < 0.7 => 0.75,
                            s if s < 0.95 => 1.0,
                            s if s < 1.2 => 1.25,
                            s if s < 1.45 => 1.5,
                            s if s < 1.95 => 2.0,
                            _ => 0.5,
                        };
                        cmds.push(AppCmd::SetSpeed(self.speed));
                        self.set_toast(format!("Speed {:.2}×", self.speed), now);
                    }
                    1 => {
                        self.aspect = self.aspect.next();
                        self.set_toast(format!("Aspect: {}", self.aspect.label()), now);
                    }
                    2 => {
                        cmds.extend(self.cycle_repeat_mode(now));
                    }
                    3 => {
                        cmds.push(AppCmd::ToggleRotate);
                    }
                    _ => {
                        self.drawer = Some(if self.queue.len() > 1 {
                            DrawerTab::Queue
                        } else if !self.hls_variants.is_empty() {
                            DrawerTab::Quality
                        } else {
                            DrawerTab::Subtitles
                        });
                        self.scroll_y = 0.0;
                    }
                }
                self.show_osd(now);
                return cmds;
            }

            // Center transport buttons: [|<] [-10s] [PLAY / PAUSE / REPLAY] [+10s] [>|]
            let cx = w * 0.5;
            let cy = h * 0.5;
            let has_queue = self.queue.len() > 1;
            let seek_off = if has_queue { 86.0 * d } else { 104.0 * d };
            let seek_rad = if has_queue { 30.0 * d } else { 40.0 * d };
            if (y - cy).abs() < 44.0 * d {
                if (x - cx).abs() < 40.0 * d {
                    if self.playback_completed {
                        cmds.extend(self.replay_current(now));
                    } else if self.is_playing {
                        self.is_playing = false;
                        cmds.push(AppCmd::Pause);
                    } else {
                        self.is_playing = true;
                        cmds.push(AppCmd::Resume);
                    }
                    self.show_osd(now);
                    return cmds;
                }
                let step_ms = self.store.settings.seek_step_s as i64 * 1000;
                if (x - (cx - seek_off)).abs() < seek_rad && self.duration_ms > 0 {
                    let target = (self.position_ms - step_ms).max(0);
                    self.position_ms = target;
                    self.playback_completed = false;
                    cmds.push(AppCmd::SeekTo(target));
                    self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: -step_ms }, now + Duration::from_millis(800)));
                    self.show_osd(now);
                    return cmds;
                }
                if (x - (cx + seek_off)).abs() < seek_rad && self.duration_ms > 0 {
                    let target = (self.position_ms + step_ms).min(self.duration_ms);
                    self.position_ms = target;
                    self.playback_completed = false;
                    cmds.push(AppCmd::SeekTo(target));
                    self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: step_ms }, now + Duration::from_millis(800)));
                    self.show_osd(now);
                    return cmds;
                }
                if has_queue && (x - (cx - 146.0 * d)).abs() < 30.0 * d {
                    cmds.extend(self.play_prev(now));
                    return cmds;
                }
                if has_queue && (x - (cx + 146.0 * d)).abs() < 30.0 * d {
                    cmds.extend(self.play_next(now, false));
                    return cmds;
                }
            }
        }

        // Double-tap left/right = +/- seek_step_s jump!
        if let Some((lt, lx, ly)) = self.last_tap
            && now.duration_since(lt) <= Duration::from_millis(300)
            && (x - lx).hypot(y - ly) < 70.0 * d
            && self.duration_ms > 0
        {
            self.last_tap = None;
            let step_ms = self.store.settings.seek_step_s as i64 * 1000;
            let delta = if x < w * 0.42 {
                -step_ms
            } else if x > w * 0.58 {
                step_ms
            } else {
                0
            };
            if delta != 0 {
                let target = (self.position_ms + delta).clamp(0, self.duration_ms);
                self.position_ms = target;
                cmds.push(AppCmd::SeekTo(target));
                self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: delta }, now + Duration::from_millis(900)));
                return cmds;
            }
        }
        self.last_tap = Some((now, x, y));

        // Single tap toggles OSD visibility
        self.osd_visible = !self.osd_visible;
        if self.osd_visible {
            self.osd_until = now + Duration::from_secs(4);
        }
        cmds
    }

    pub fn hud_label(&self) -> Option<String> {
        let (g, _) = self.gesture_hud?;
        Some(match g {
            GestureHud::Brightness(v) => format!("BRIGHTNESS  {}%", (v * 100.0).round() as i32),
            GestureHud::Volume(v) => format!("VOLUME  {}%", (v * 100.0).round() as i32),
            GestureHud::Seek { target_ms, delta_ms } => {
                if delta_ms == 0 {
                    format_time(target_ms)
                } else {
                    let sign = if delta_ms > 0 { "+" } else { "-" };
                    format!("{}  ({sign}{})", format_time(target_ms), format_time(delta_ms.abs()))
                }
            }
            GestureHud::SpeedBoost(s) => format!("{s:.1}× SPEED"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fling_momentum_scrolls_smoothly_and_clamps() {
        let mut st = AppState::new(LocalStore::default());
        st.has_permission = true;
        st.local_videos = (0..30)
            .map(|i| VideoItem {
                id: format!("{i}"),
                title: format!("Video {i}.mp4"),
                folder: "Movies".into(),
                path: format!("/sdcard/Movies/v{i}.mp4"),
                content_uri: format!("content://media/{i}"),
                size_bytes: 10_000_000,
                duration_ms: 120_000,
                width: 1920,
                height: 1080,
                is_smb: false,
                is_dir: false,
                is_subtitle: false,
                smb_server_id: None,
            })
            .collect();

        let (w, h, d, top_ins, bot_ins) = (1080.0, 2160.0, 3.0, 72.0, 48.0);
        let max_s = st.max_scroll_y(w, h, d, top_ins, bot_ins);
        assert!(max_s > 500.0, "expected scrollable video grid, got max_s={max_s}");

        let t0 = Instant::now();
        st.touch_down(540.0, 1500.0, w, h, d, top_ins, bot_ins, t0);
        st.touch_move(540.0, 1400.0, w, h, d, top_ins, bot_ins, t0 + Duration::from_millis(16));
        st.touch_move(540.0, 1250.0, w, h, d, top_ins, bot_ins, t0 + Duration::from_millis(32));
        st.touch_move(540.0, 1080.0, w, h, d, top_ins, bot_ins, t0 + Duration::from_millis(48));
        st.touch_up(540.0, 1080.0, w, h, d, top_ins, bot_ins, t0 + Duration::from_millis(52));

        let pos_after_drag = st.scroll_y;
        assert!(pos_after_drag > 300.0);
        assert!(st.scroll_vel_y > 1000.0, "expected positive fling velocity, got {}", st.scroll_vel_y);
        assert!(st.is_scroll_animating(w, h, d, top_ins, bot_ins));

        // Simulate 120Hz frames (8.33ms step) until fling settles
        let mut t = t0 + Duration::from_millis(60);
        for _ in 0..240 {
            t += Duration::from_micros(8_333);
            st.tick_scroll(t, w, h, d, top_ins, bot_ins);
        }
        assert!(st.scroll_y > pos_after_drag, "expected inertia to carry scroll further");
        assert!(st.scroll_y <= max_s + 0.5, "expected scroll clamped to max_s");
        assert!(!st.is_scroll_animating(w, h, d, top_ins, bot_ins));
    }

    #[test]
    fn pinch_zooms_grid_columns_in_and_out() {
        let mut st = AppState::new(LocalStore::default());
        st.has_permission = true;
        st.local_videos = (0..24)
            .map(|i| VideoItem {
                id: format!("{i}"),
                title: format!("Clip {i}.mp4"),
                folder: "Movies".into(),
                path: format!("/sdcard/Movies/c{i}.mp4"),
                content_uri: format!("content://media/{i}"),
                size_bytes: 5_000_000,
                duration_ms: 60_000,
                width: 1920,
                height: 1080,
                is_smb: false,
                is_dir: false,
                is_subtitle: false,
                smb_server_id: None,
            })
            .collect();

        let (w, h, d, top_ins, bot_ins) = (1080.0, 2160.0, 3.0, 72.0, 48.0);
        let t0 = Instant::now();
        assert_eq!(st.local_grid_metrics(w, d).cols, 2);

        // Pinch IN (scale < 1.0) -> more videos per row: 2 -> 3 -> 4
        st.pinch_event(0, 1.0, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        st.pinch_event(1, 0.78, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.local_grid_metrics(w, d).cols, 3);
        st.pinch_event(1, 0.60, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.local_grid_metrics(w, d).cols, 4);
        st.pinch_event(2, 0.60, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);

        // Pinch OUT (scale > 1.0) -> fewer videos per row: 4 -> 3 -> 2 -> 1
        st.pinch_event(0, 1.0, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        st.pinch_event(1, 1.25, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.local_grid_metrics(w, d).cols, 3);
        st.pinch_event(1, 1.55, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.local_grid_metrics(w, d).cols, 2);
        st.pinch_event(1, 1.92, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.local_grid_metrics(w, d).cols, 1);
        st.pinch_event(2, 1.92, 540.0, 1000.0, w, h, d, top_ins, bot_ins, t0);
        assert_eq!(st.store.settings.grid_columns, 1);
    }

    #[test]
    fn replay_and_playlist_queue_advance_and_loop() {
        let mut st = AppState::new(LocalStore::default());
        let now = Instant::now();
        let pid = st.store.create_playlist("Anime Night");
        assert!(st.store.add_to_playlist(&pid, PlaylistEntry {
            key: "/sdcard/ep1.mp4".into(),
            title: "Episode 1".into(),
            path: "/sdcard/ep1.mp4".into(),
            uri: String::new(),
            is_url: false,
            is_vault: false,
        }));
        assert!(st.store.add_to_playlist(&pid, PlaylistEntry {
            key: "/sdcard/ep2.mp4".into(),
            title: "Episode 2".into(),
            path: "/sdcard/ep2.mp4".into(),
            uri: String::new(),
            is_url: false,
            is_vault: false,
        }));

        // Persistence roundtrip
        let rt = LocalStore::from_text(&st.store.to_text());
        assert_eq!(rt.playlists.len(), 1);
        assert_eq!(rt.playlists[0].items.len(), 2);

        // Start playlist at item 0 -> completion auto-advances to item 1
        let items = st.store.playlists[0].items.clone();
        let cmds = st.start_queue(items, 0, "Anime Night".into(), now);
        assert_eq!(st.queue_index, 0);
        assert!(matches!(cmds.first(), Some(AppCmd::PlayLocal { .. })));

        let cmds = st.on_playback_completed(now);
        assert_eq!(st.queue_index, 1);
        assert_eq!(st.playing_title, "Episode 2");
        assert!(matches!(cmds.first(), Some(AppCmd::PlayLocal { .. })));

        // RepeatMode::One auto-replays current item
        st.store.settings.repeat_mode = RepeatMode::One;
        let cmds = st.on_playback_completed(now);
        assert_eq!(st.queue_index, 1);
        assert!(matches!(cmds.first(), Some(AppCmd::Replay)));

        // RepeatMode::All wraps back to item 0 at end of playlist
        st.store.settings.repeat_mode = RepeatMode::All;
        let cmds = st.on_playback_completed(now);
        assert_eq!(st.queue_index, 0);
        assert_eq!(st.playing_title, "Episode 1");
        assert!(matches!(cmds.first(), Some(AppCmd::PlayLocal { .. })));

        // RepeatMode::Off at end of playlist sets playback_completed for REPLAY button
        st.queue_index = 1;
        st.store.settings.repeat_mode = RepeatMode::Off;
        let _ = st.on_playback_completed(now);
        assert!(st.playback_completed);
        assert!(!st.is_playing);
        let cmds = st.replay_current(now);
        assert!(!st.playback_completed);
        assert!(matches!(cmds.first(), Some(AppCmd::Replay)));
    }

    #[test]
    fn swipe_back_cancel_and_horizontal_drag_do_not_open_video() {
        let mut st = AppState::new(LocalStore::default());
        st.local_videos.push(VideoItem {
            id: "1".into(),
            title: "Clip".into(),
            folder: "Movies".into(),
            path: "/sdcard/Movies/clip.mp4".into(),
            content_uri: "content://media/external/video/media/1".into(),
            size_bytes: 1_000_000,
            duration_ms: 12_000,
            width: 1920,
            height: 1080,
            is_smb: false,
            is_dir: false,
            is_subtitle: false,
            smb_server_id: None,
        });
        let now = Instant::now();
        // 1. Edge down on video card + ACTION_CANCEL (system back gesture) -> must NOT open player
        let _ = st.touch_down(20.0, 500.0, 1080.0, 2160.0, 3.0, 72.0, 48.0, now);
        let cmds = st.touch_cancel();
        assert!(cmds.is_empty());
        assert_eq!(st.screen, Screen::Browser);

        // 2. Horizontal drag ending in ACTION_UP -> must NOT open player
        let _ = st.touch_down(20.0, 500.0, 1080.0, 2160.0, 3.0, 72.0, 48.0, now);
        let _ = st.touch_move(160.0, 504.0, 1080.0, 2160.0, 3.0, 72.0, 48.0, now);
        let cmds = st.touch_up(160.0, 504.0, 1080.0, 2160.0, 3.0, 72.0, 48.0, now);
        assert!(cmds.is_empty());
        assert_eq!(st.screen, Screen::Browser);
    }
}
