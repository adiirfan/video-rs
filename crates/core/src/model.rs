//! Local library models, SMB server configs, network HLS stream history, and resume positions.

use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct VideoItem {
    pub id: String,
    pub title: String,
    pub folder: String,
    pub path: String,
    pub content_uri: String,
    pub size_bytes: u64,
    pub duration_ms: i64,
    pub width: u32,
    pub height: u32,
    pub is_smb: bool,
    pub is_dir: bool,
    pub is_subtitle: bool,
    pub smb_server_id: Option<String>,
}

impl VideoItem {
    pub fn resolution_tag(&self) -> String {
        if self.height >= 2100 {
            "4K".into()
        } else if self.height >= 1400 {
            "1440p".into()
        } else if self.height >= 1000 {
            "1080p".into()
        } else if self.height >= 700 {
            "720p".into()
        } else if self.height > 0 {
            format!("{}p", self.height)
        } else {
            String::new()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmbServer {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub share: String,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamEntry {
    pub title: String,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    One,
    All,
}

impl RepeatMode {
    pub fn next(self) -> RepeatMode {
        match self {
            RepeatMode::Off => RepeatMode::One,
            RepeatMode::One => RepeatMode::All,
            RepeatMode::All => RepeatMode::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RepeatMode::Off => "RPT OFF",
            RepeatMode::One => "RPT 1",
            RepeatMode::All => "RPT ALL",
        }
    }

    pub fn toast_label(self) -> &'static str {
        match self {
            RepeatMode::Off => "Repeat: OFF",
            RepeatMode::One => "Repeat: Replay Current Video",
            RepeatMode::All => "Repeat: Loop Playlist",
        }
    }

    pub fn to_code(self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::One => "one",
            RepeatMode::All => "all",
        }
    }

    pub fn from_code(s: &str) -> RepeatMode {
        match s {
            "one" => RepeatMode::One,
            "all" => RepeatMode::All,
            _ => RepeatMode::Off,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub key: String,
    pub title: String,
    pub path: String,
    pub uri: String,
    pub is_url: bool,
    pub is_vault: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub items: Vec<PlaylistEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AspectMode {
    Fit,
    Fill,
    Ratio16x9,
    Ratio4x3,
    Zoom,
}

impl AspectMode {
    pub fn next(self) -> AspectMode {
        match self {
            AspectMode::Fit => AspectMode::Fill,
            AspectMode::Fill => AspectMode::Ratio16x9,
            AspectMode::Ratio16x9 => AspectMode::Ratio4x3,
            AspectMode::Ratio4x3 => AspectMode::Zoom,
            AspectMode::Zoom => AspectMode::Fit,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AspectMode::Fit => "FIT",
            AspectMode::Fill => "FILL",
            AspectMode::Ratio16x9 => "16:9",
            AspectMode::Ratio4x3 => "4:3",
            AspectMode::Zoom => "ZOOM",
        }
    }

    pub fn to_code(self) -> &'static str {
        match self {
            AspectMode::Fit => "fit",
            AspectMode::Fill => "fill",
            AspectMode::Ratio16x9 => "16x9",
            AspectMode::Ratio4x3 => "4x3",
            AspectMode::Zoom => "zoom",
        }
    }

    pub fn from_code(s: &str) -> AspectMode {
        match s {
            "fill" => AspectMode::Fill,
            "16x9" => AspectMode::Ratio16x9,
            "4x3" => AspectMode::Ratio4x3,
            "zoom" => AspectMode::Zoom,
            _ => AspectMode::Fit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Av1Profile {
    MaxFps,
    Balanced,
    Eco,
}

impl Av1Profile {
    pub fn next(self) -> Av1Profile {
        match self {
            Av1Profile::MaxFps => Av1Profile::Balanced,
            Av1Profile::Balanced => Av1Profile::Eco,
            Av1Profile::Eco => Av1Profile::MaxFps,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Av1Profile::MaxFps => "MAX FPS (7T)",
            Av1Profile::Balanced => "BALANCED (5T)",
            Av1Profile::Eco => "ECO (4T)",
        }
    }

    pub fn to_code(self) -> &'static str {
        match self {
            Av1Profile::MaxFps => "max",
            Av1Profile::Balanced => "balanced",
            Av1Profile::Eco => "eco",
        }
    }

    pub fn from_code(s: &str) -> Av1Profile {
        match s {
            "balanced" => Av1Profile::Balanced,
            "eco" => Av1Profile::Eco,
            _ => Av1Profile::MaxFps,
        }
    }

    pub fn uhd_threads_delay(self) -> (i32, i32) {
        match self {
            Av1Profile::MaxFps => (7, 4),
            Av1Profile::Balanced => (5, 3),
            Av1Profile::Eco => (4, 2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpscalerMode {
    Off,
    Anime4k,
    Gsr,
    Fsr,
    Nis,
}

impl UpscalerMode {
    pub fn next(self) -> UpscalerMode {
        match self {
            UpscalerMode::Off => UpscalerMode::Anime4k,
            UpscalerMode::Anime4k => UpscalerMode::Gsr,
            UpscalerMode::Gsr => UpscalerMode::Fsr,
            UpscalerMode::Fsr => UpscalerMode::Nis,
            UpscalerMode::Nis => UpscalerMode::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            UpscalerMode::Off => "OFF",
            UpscalerMode::Anime4k => "ANIME4K",
            UpscalerMode::Gsr => "GSR 1",
            UpscalerMode::Fsr => "FSR 1",
            UpscalerMode::Nis => "NIS",
        }
    }

    pub fn to_code(self) -> &'static str {
        match self {
            UpscalerMode::Off => "off",
            UpscalerMode::Anime4k => "anime4k",
            UpscalerMode::Gsr => "gsr",
            UpscalerMode::Fsr => "fsr",
            UpscalerMode::Nis => "nis",
        }
    }

    pub fn from_code(s: &str) -> UpscalerMode {
        match s {
            "anime4k" => UpscalerMode::Anime4k,
            "gsr" => UpscalerMode::Gsr,
            "fsr" => UpscalerMode::Fsr,
            "nis" => UpscalerMode::Nis,
            _ => UpscalerMode::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmoothMode {
    Off,
    X2,
    X3,
    Auto,
}

impl SmoothMode {
    pub fn next(self) -> SmoothMode {
        match self {
            SmoothMode::Off => SmoothMode::X2,
            SmoothMode::X2 => SmoothMode::X3,
            SmoothMode::X3 => SmoothMode::Auto,
            SmoothMode::Auto => SmoothMode::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SmoothMode::Off => "OFF",
            SmoothMode::X2 => "2×",
            SmoothMode::X3 => "3×",
            SmoothMode::Auto => "AUTO",
        }
    }

    pub fn to_code(self) -> &'static str {
        match self {
            SmoothMode::Off => "off",
            SmoothMode::X2 => "2x",
            SmoothMode::X3 => "3x",
            SmoothMode::Auto => "auto",
        }
    }

    pub fn from_code(s: &str) -> SmoothMode {
        match s {
            "2x" => SmoothMode::X2,
            "3x" => SmoothMode::X3,
            "auto" => SmoothMode::Auto,
            _ => SmoothMode::Off,
        }
    }

    pub fn rate(self) -> u32 {
        match self {
            SmoothMode::X2 => 2,
            SmoothMode::X3 => 3,
            SmoothMode::Off | SmoothMode::Auto => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserSettings {
    pub high_refresh_rate: bool,
    pub default_aspect: AspectMode,
    pub resume_enabled: bool,
    pub auto_pip: bool,
    pub seek_step_s: u32,
    pub boost_speed: f32,
    pub av1_hybrid_gpu: bool,
    pub av1_profile: Av1Profile,
    pub upscaler: UpscalerMode,
    pub smooth_motion: SmoothMode,
    pub sub_scale_pct: u32,
    /// Video list grid columns (`0` = Auto, `1..=5` = manual / pinch-selected).
    pub grid_columns: u32,
    pub repeat_mode: RepeatMode,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            high_refresh_rate: true,
            default_aspect: AspectMode::Fit,
            resume_enabled: true,
            auto_pip: true,
            seek_step_s: 10,
            boost_speed: 2.0,
            av1_hybrid_gpu: true,
            av1_profile: Av1Profile::MaxFps,
            upscaler: UpscalerMode::Off,
            smooth_motion: SmoothMode::Off,
            sub_scale_pct: 100,
            grid_columns: 0,
            repeat_mode: RepeatMode::Off,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LocalStore {
    /// Key (file path or URL) -> (position_ms, duration_ms)
    pub resume: HashMap<String, (i64, i64)>,
    pub smb_servers: Vec<SmbServer>,
    pub streams: Vec<StreamEntry>,
    pub playlists: Vec<Playlist>,
    pub settings: UserSettings,
}

impl LocalStore {
    pub fn from_text(text: &str) -> LocalStore {
        let mut s = LocalStore::default();
        for line in text.lines() {
            let p: Vec<&str> = line.split('\t').collect();
            match p.as_slice() {
                ["pos", key, pos, dur] => {
                    if let (Ok(pm), Ok(dm)) = (pos.parse::<i64>(), dur.parse::<i64>()) {
                        s.resume.insert((*key).to_string(), (pm, dm));
                    }
                }
                ["smb", id, name, host, port, share, user, pass] => {
                    s.smb_servers.push(SmbServer {
                        id: (*id).to_string(),
                        name: (*name).to_string(),
                        host: (*host).to_string(),
                        port: port.parse().unwrap_or(445),
                        share: (*share).to_string(),
                        username: (*user).to_string(),
                        password: (*pass).to_string(),
                    });
                }
                ["url", title, url] => {
                    s.streams.push(StreamEntry {
                        title: (*title).to_string(),
                        url: (*url).to_string(),
                    });
                }
                ["pl", id, name] => {
                    if !id.is_empty() && !name.is_empty() {
                        s.playlists.push(Playlist {
                            id: (*id).to_string(),
                            name: (*name).to_string(),
                            items: Vec::new(),
                        });
                    }
                }
                ["pli", pl_id, key, title, path, uri, is_url] => {
                    if let Some(pl) = s.playlists.iter_mut().find(|x| x.id == *pl_id) {
                        pl.items.push(PlaylistEntry {
                            key: (*key).to_string(),
                            title: (*title).to_string(),
                            path: (*path).to_string(),
                            uri: (*uri).to_string(),
                            is_url: *is_url == "1",
                            is_vault: false,
                        });
                    }
                }
                ["cfg", k, v] => match *k {
                    "high_hz" => s.settings.high_refresh_rate = *v != "0",
                    "aspect" => s.settings.default_aspect = AspectMode::from_code(v),
                    "resume" => s.settings.resume_enabled = *v != "0",
                    "auto_pip" => s.settings.auto_pip = *v != "0",
                    "seek_step" => {
                        if let Ok(n) = v.parse::<u32>() {
                            s.settings.seek_step_s = n.clamp(5, 60);
                        }
                    }
                    "boost" => {
                        if let Ok(f) = v.parse::<f32>() {
                            s.settings.boost_speed = f.clamp(1.25, 4.0);
                        }
                    }
                    "av1_gpu" => s.settings.av1_hybrid_gpu = *v != "0",
                    "av1_prof" => s.settings.av1_profile = Av1Profile::from_code(v),
                    "upscaler" => s.settings.upscaler = UpscalerMode::from_code(v),
                    "smooth" => s.settings.smooth_motion = SmoothMode::from_code(v),
                    "sub_scale" => {
                        if let Ok(n) = v.parse::<u32>() {
                            s.settings.sub_scale_pct = n.clamp(60, 200);
                        }
                    }
                    "grid_cols" => {
                        if let Ok(n) = v.parse::<u32>() {
                            s.settings.grid_columns = n.min(5);
                        }
                    }
                    "repeat" => s.settings.repeat_mode = RepeatMode::from_code(v),
                    _ => {}
                },
                _ => {}
            }
        }
        if s.streams.is_empty() {
            // Helpful built-in public HLS test stream so users can verify HLS playback in 1 tap!
            s.streams.push(StreamEntry {
                title: "Mux Test Stream (HLS 1080p)".into(),
                url: "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8".into(),
            });
            s.streams.push(StreamEntry {
                title: "Apple BipBop (HLS fMP4)".into(),
                url: "https://devstreaming-cdn.apple.com/videos/streaming/examples/img_bipbop_adv_example_fmp4/master.m3u8".into(),
            });
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (k, (p, d)) in &self.resume {
            let clean = k.replace(['\t', '\n', '\r'], " ");
            out.push_str(&format!("pos\t{clean}\t{p}\t{d}\n"));
        }
        for srv in &self.smb_servers {
            let c = |x: &str| x.replace(['\t', '\n', '\r'], " ");
            out.push_str(&format!(
                "smb\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                c(&srv.id), c(&srv.name), c(&srv.host), srv.port, c(&srv.share), c(&srv.username), c(&srv.password)
            ));
        }
        for st in &self.streams {
            let c = |x: &str| x.replace(['\t', '\n', '\r'], " ");
            out.push_str(&format!("url\t{}\t{}\n", c(&st.title), c(&st.url)));
        }
        for pl in &self.playlists {
            let c = |x: &str| x.replace(['\t', '\n', '\r'], " ");
            out.push_str(&format!("pl\t{}\t{}\n", c(&pl.id), c(&pl.name)));
            for it in &pl.items {
                if it.is_vault {
                    continue;
                }
                out.push_str(&format!(
                    "pli\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    c(&pl.id),
                    c(&it.key),
                    c(&it.title),
                    c(&it.path),
                    c(&it.uri),
                    u8::from(it.is_url)
                ));
            }
        }
        let cfg = &self.settings;
        out.push_str(&format!("cfg\thigh_hz\t{}\n", u8::from(cfg.high_refresh_rate)));
        out.push_str(&format!("cfg\taspect\t{}\n", cfg.default_aspect.to_code()));
        out.push_str(&format!("cfg\tresume\t{}\n", u8::from(cfg.resume_enabled)));
        out.push_str(&format!("cfg\tauto_pip\t{}\n", u8::from(cfg.auto_pip)));
        out.push_str(&format!("cfg\tseek_step\t{}\n", cfg.seek_step_s));
        out.push_str(&format!("cfg\tboost\t{:.2}\n", cfg.boost_speed));
        out.push_str(&format!("cfg\tav1_gpu\t{}\n", u8::from(cfg.av1_hybrid_gpu)));
        out.push_str(&format!("cfg\tav1_prof\t{}\n", cfg.av1_profile.to_code()));
        out.push_str(&format!("cfg\tupscaler\t{}\n", cfg.upscaler.to_code()));
        out.push_str(&format!("cfg\tsmooth\t{}\n", cfg.smooth_motion.to_code()));
        out.push_str(&format!("cfg\tsub_scale\t{}\n", cfg.sub_scale_pct));
        out.push_str(&format!("cfg\tgrid_cols\t{}\n", cfg.grid_columns));
        out.push_str(&format!("cfg\trepeat\t{}\n", cfg.repeat_mode.to_code()));
        out
    }

    pub fn save_position(&mut self, key: &str, pos_ms: i64, dur_ms: i64) {
        if key.is_empty() || dur_ms <= 0 {
            return;
        }
        // If within the last 5% or 10 seconds, clear resume position (finished watching)
        if dur_ms > 20_000 && pos_ms >= dur_ms - 10_000 {
            self.resume.remove(key);
        } else if pos_ms >= 3_000 {
            self.resume.insert(key.to_string(), (pos_ms, dur_ms));
        }
    }

    pub fn resume_fraction(&self, key: &str) -> Option<f32> {
        let &(p, d) = self.resume.get(key)?;
        if d > 0 && p > 0 {
            Some((p as f32 / d as f32).clamp(0.0, 1.0))
        } else {
            None
        }
    }

    pub fn add_stream(&mut self, title: String, url: String) {
        let trimmed = url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.streams.retain(|s| s.url != trimmed);
        let t = if title.trim().is_empty() {
            trimmed.rsplit('/').next().unwrap_or(&trimmed).to_string()
        } else {
            title.trim().to_string()
        };
        self.streams.insert(0, StreamEntry { title: t, url: trimmed });
        self.streams.truncate(30);
    }

    pub fn create_playlist(&mut self, name: &str) -> String {
        let clean = name.trim();
        let final_name = if clean.is_empty() { "Playlist" } else { clean };
        let mut n = self.playlists.len() + 1;
        let mut id = format!("pl_{n}");
        while self.playlists.iter().any(|p| p.id == id) {
            n += 1;
            id = format!("pl_{n}");
        }
        self.playlists.push(Playlist {
            id: id.clone(),
            name: final_name.to_string(),
            items: Vec::new(),
        });
        id
    }

    pub fn delete_playlist(&mut self, id: &str) -> bool {
        let before = self.playlists.len();
        self.playlists.retain(|p| p.id != id);
        self.playlists.len() != before
    }

    pub fn add_to_playlist(&mut self, pl_id: &str, entry: PlaylistEntry) -> bool {
        if let Some(pl) = self.playlists.iter_mut().find(|p| p.id == pl_id) {
            if pl.items.iter().any(|x| x.key == entry.key) {
                return false;
            }
            pl.items.push(entry);
            return true;
        }
        false
    }

    pub fn remove_from_playlist(&mut self, pl_id: &str, index: usize) -> bool {
        if let Some(pl) = self.playlists.iter_mut().find(|p| p.id == pl_id)
            && index < pl.items.len()
        {
            pl.items.remove(index);
            return true;
        }
        false
    }
}

pub fn format_time(ms: i64) -> String {
    let total_s = (ms.max(0) / 1000) as u64;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn is_video_ext(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp4" | "mkv" | "webm" | "mov" | "m4v" | "3gp" | "ts" | "m2ts" | "avi" | "flv" | "wmv" | "m3u8"
    )
}

pub fn is_subtitle_ext(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "ass" | "ssa" | "srt" | "vtt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_store_and_formats_time() {
        let mut st = LocalStore::default();
        st.save_position("/sdcard/ep1.mkv", 125_000, 1_440_000);
        st.add_stream("My HLS".into(), "https://example.com/live.m3u8".into());
        st.smb_servers.push(SmbServer {
            id: "nas1".into(),
            name: "Home NAS".into(),
            host: "192.168.1.10".into(),
            port: 445,
            share: "Anime".into(),
            username: "guest".into(),
            password: String::new(),
        });
        let rt = LocalStore::from_text(&st.to_text());
        assert_eq!(rt.resume.get("/sdcard/ep1.mkv"), Some(&(125_000, 1_440_000)));
        assert_eq!(rt.smb_servers.len(), 1);
        assert_eq!(rt.streams[0].url, "https://example.com/live.m3u8");
        assert_eq!(format_time(3_665_000), "1:01:05");
        assert_eq!(format_time(125_000), "02:05");
    }

    #[test]
    fn roundtrips_user_settings() {
        let mut st = LocalStore::default();
        st.settings.high_refresh_rate = false;
        st.settings.default_aspect = AspectMode::Fill;
        st.settings.resume_enabled = false;
        st.settings.auto_pip = false;
        st.settings.seek_step_s = 15;
        st.settings.boost_speed = 2.5;
        st.settings.av1_hybrid_gpu = false;
        st.settings.av1_profile = Av1Profile::Eco;
        st.settings.upscaler = UpscalerMode::Anime4k;
        st.settings.smooth_motion = SmoothMode::X2;
        st.settings.sub_scale_pct = 130;
        st.settings.grid_columns = 3;

        let rt = LocalStore::from_text(&st.to_text());
        assert_eq!(rt.settings, st.settings);
        assert_eq!(rt.settings.av1_profile.uhd_threads_delay(), (4, 2));
    }
}
