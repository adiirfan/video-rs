//! Pure-Rust responsive Dark Holo Video UI & player state machine.
//! Supports Local library, LAN/SMB browser, Network HLS streams, VLC touch gestures,
//! ASS/SRT subtitle controls, MKV chapters, HLS quality selector, and Android PiP.

use std::time::{Duration, Instant};

use crate::ass::SubtitleDoc;
use crate::hls::HlsVariant;
use crate::mkv::MkvChapter;
use crate::model::{AspectMode, LocalStore, SmbServer, VideoItem, format_time};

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
    Lan,
    Network,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerTab {
    Subtitles,
    Audio,
    Chapters,
    Quality,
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
    PlayUrl { url: String, title: String, resume_ms: i64, is_hls: bool },
    PlaySmb { server: SmbServer, path: String, title: String, resume_ms: i64 },
    Pause,
    Resume,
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
    RequestStoragePermission,
    PersistStore,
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
    pub smb_active_server: Option<SmbServer>,
    pub smb_path: String,
    pub smb_entries: Vec<VideoItem>,
    pub smb_loading: bool,
    pub scroll_y: f32,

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
            smb_active_server: None,
            smb_path: "/".into(),
            smb_entries: Vec::new(),
            smb_loading: false,
            scroll_y: 0.0,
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
        self.is_playing = false;
        self.is_buffering = true;
        self.is_live = false;
        self.position_ms = 0;
        self.duration_ms = 0;
        self.speed = 1.0;
        self.speed_boosted = false;
        self.locked = false;
        self.drawer = None;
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
        // Long-press on player canvas = live 2x speed boost!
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
            self.speed_boosted = true;
            self.gesture_hud = Some((GestureHud::SpeedBoost(2.0), now + Duration::from_secs(60)));
            cmds.push(AppCmd::SetSpeed(2.0));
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
            self.store.save_position(&self.playing_key, self.position_ms, self.duration_ms);
            cmds.push(AppCmd::PersistStore);
            cmds.push(AppCmd::Stop);
            self.screen = Screen::Browser;
            self.is_playing = false;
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

    pub fn touch_move(&mut self, x: f32, y: f32, w: f32, h: f32, d: f32, bot_ins: f32, now: Instant) -> Vec<AppCmd> {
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
            if self.drag == DragKind::None && dy_total.abs() > 8.0 * d {
                self.drag = DragKind::Scroll;
            }
            if self.drag == DragKind::Scroll {
                self.scroll_y = (self.scroll_y - dy_step).max(0.0);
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
        if self.drag != DragKind::None {
            self.drag = DragKind::None;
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

        // Bottom tab bar (portrait) or left sidebar (wide/unfolded)
        if wide && x < nav_w {
            let ty = y - (top_ins + header_h + 12.0 * d);
            if ty >= 0.0 {
                let idx = (ty / (48.0 * d)) as usize;
                let new_tab = match idx {
                    0 => Some(BrowserTab::Local),
                    1 => Some(BrowserTab::Lan),
                    2 => Some(BrowserTab::Network),
                    _ => None,
                };
                if let Some(t) = new_tab {
                    self.tab = t;
                    self.scroll_y = 0.0;
                    if t == BrowserTab::Local {
                        cmds.push(AppCmd::RefreshLocal);
                    }
                    return cmds;
                }
            }
            return cmds;
        }
        if !wide && y >= h - bot_ins - bottom_h {
            let slot = ((x / (w / 3.0)) as usize).min(2);
            self.tab = match slot {
                0 => BrowserTab::Local,
                1 => BrowserTab::Lan,
                _ => BrowserTab::Network,
            };
            self.scroll_y = 0.0;
            if self.tab == BrowserTab::Local {
                cmds.push(AppCmd::RefreshLocal);
            }
            return cmds;
        }

        // Top action button on right side of header
        if y >= top_ins && y < top_ins + header_h {
            if x >= w - 120.0 * d {
                match self.tab {
                    BrowserTab::Local => cmds.push(AppCmd::RefreshLocal),
                    BrowserTab::Lan => cmds.push(AppCmd::PromptAddSmb),
                    BrowserTab::Network => cmds.push(AppCmd::PromptOpenUrl),
                }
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

        match self.tab {
            BrowserTab::Local => {
                if !self.has_permission {
                    cmds.push(AppCmd::RequestStoragePermission);
                    return cmds;
                }
                // Folder chips strip (40dp tall)
                let chip_h = 40.0 * d;
                if y >= content_top && y < content_top + chip_h {
                    let folders = self.local_folders();
                    let mut cx = content_x + 12.0 * d;
                    let all_w = 56.0 * d;
                    if x >= cx && x < cx + all_w {
                        self.local_folder_filter = None;
                        self.scroll_y = 0.0;
                        return cmds;
                    }
                    cx += all_w + 8.0 * d;
                    for f in folders {
                        let cw = (f.chars().count().min(14) as f32 * 8.5 + 24.0) * d;
                        if x >= cx && x < cx + cw {
                            self.local_folder_filter = Some(f);
                            self.scroll_y = 0.0;
                            return cmds;
                        }
                        cx += cw + 8.0 * d;
                    }
                    return cmds;
                }

                // Video grid (2 columns narrow, 3 columns wide)
                let list_top = content_top + chip_h + 6.0 * d;
                let cols = if content_w / d >= 560.0 { 3 } else { 2 };
                let pad = 12.0 * d;
                let gap = 10.0 * d;
                let card_w = (content_w - 2.0 * pad - (cols - 1) as f32 * gap) / cols as f32;
                let card_h = card_w * 0.5625 + 52.0 * d;
                let rel_y = y - list_top + self.scroll_y;
                if rel_y >= 0.0 && x >= content_x + pad {
                    let col = ((x - content_x - pad) / (card_w + gap)) as usize;
                    let row = (rel_y / (card_h + gap)) as usize;
                    let idx = row * cols + col.min(cols - 1);
                    let list = self.filtered_local_videos();
                    if let Some(v) = list.get(idx) {
                        let key = if !v.path.is_empty() { v.path.clone() } else { v.content_uri.clone() };
                        let resume_ms = self.store.resume.get(&key).map_or(0, |&(p, _)| p);
                        let path = v.path.clone();
                        let uri = v.content_uri.clone();
                        let title = v.title.clone();
                        self.open_player_reset(key, title.clone(), now);
                        cmds.push(AppCmd::PlayLocal { path, uri, title, resume_ms });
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
                    } else {
                        let is_hls = st.url.to_ascii_lowercase().contains(".m3u8");
                        let resume_ms = self.store.resume.get(&st.url).map_or(0, |&(p, _)| p);
                        self.open_player_reset(st.url.clone(), st.title.clone(), now);
                        cmds.push(AppCmd::PlayUrl { url: st.url, title: st.title, resume_ms, is_hls });
                    }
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
            // Drawer tab strip at top
            let tab_y = top_ins + 46.0 * d;
            if y >= top_ins && y < tab_y {
                let idx = (((x - dx) / (dw / 4.0)) as usize).min(3);
                self.drawer = Some(match idx {
                    0 => DrawerTab::Subtitles,
                    1 => DrawerTab::Audio,
                    2 => DrawerTab::Chapters,
                    _ => DrawerTab::Quality,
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
                        if self.is_playing {
                            self.is_playing = false;
                            cmds.push(AppCmd::Pause);
                        } else {
                            self.is_playing = true;
                            cmds.push(AppCmd::Resume);
                        }
                    }
                    3 => {
                        cmds.push(AppCmd::ToggleRotate);
                    }
                    _ => {
                        self.drawer = Some(if !self.hls_variants.is_empty() {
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

            // Center transport buttons (Play/Pause, -10s, +10s)
            let cx = w * 0.5;
            let cy = h * 0.5;
            if (y - cy).abs() < 44.0 * d {
                if (x - cx).abs() < 42.0 * d {
                    if self.is_playing {
                        self.is_playing = false;
                        cmds.push(AppCmd::Pause);
                    } else {
                        self.is_playing = true;
                        cmds.push(AppCmd::Resume);
                    }
                    self.show_osd(now);
                    return cmds;
                }
                if (x - (cx - 104.0 * d)).abs() < 40.0 * d && self.duration_ms > 0 {
                    let target = (self.position_ms - 10_000).max(0);
                    self.position_ms = target;
                    cmds.push(AppCmd::SeekTo(target));
                    self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: -10_000 }, now + Duration::from_millis(800)));
                    self.show_osd(now);
                    return cmds;
                }
                if (x - (cx + 104.0 * d)).abs() < 40.0 * d && self.duration_ms > 0 {
                    let target = (self.position_ms + 10_000).min(self.duration_ms);
                    self.position_ms = target;
                    cmds.push(AppCmd::SeekTo(target));
                    self.gesture_hud = Some((GestureHud::Seek { target_ms: target, delta_ms: 10_000 }, now + Duration::from_millis(800)));
                    self.show_osd(now);
                    return cmds;
                }
            }
        }

        // Double-tap left/right = +/- 10s jump!
        if let Some((lt, lx, ly)) = self.last_tap
            && now.duration_since(lt) <= Duration::from_millis(300)
            && (x - lx).hypot(y - ly) < 70.0 * d
            && self.duration_ms > 0
        {
            self.last_tap = None;
            let delta = if x < w * 0.42 {
                -10_000
            } else if x > w * 0.58 {
                10_000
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
