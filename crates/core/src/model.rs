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
}

#[derive(Clone, Debug, Default)]
pub struct LocalStore {
    /// Key (file path or URL) -> (position_ms, duration_ms)
    pub resume: HashMap<String, (i64, i64)>,
    pub smb_servers: Vec<SmbServer>,
    pub streams: Vec<StreamEntry>,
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
}
