//! Pure-Rust SMB2/3 client (NTLMv2) + random-access `SmbFileReader` + local HTTP Range proxy
//! (`127.0.0.1:<port>`) for instant zero-download LAN video streaming & seeking.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use md4::{Digest as Md4Digest, Md4};
use md5::Md5;

use crate::model::{SmbServer, VideoItem, is_subtitle_ext, is_video_ext};

const SMB2_MAGIC: [u8; 4] = [0xFE, b'S', b'M', b'B'];
const CMD_NEGOTIATE: u16 = 0x0000;
const CMD_SESSION_SETUP: u16 = 0x0001;
const CMD_TREE_CONNECT: u16 = 0x0003;
const CMD_CREATE: u16 = 0x0005;
const CMD_CLOSE: u16 = 0x0006;
const CMD_READ: u16 = 0x0008;
const CMD_QUERY_DIRECTORY: u16 = 0x000E;

const STATUS_SUCCESS: u32 = 0x0000_0000;
const STATUS_MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
const STATUS_NO_MORE_FILES: u32 = 0x8000_0006;
const STATUS_END_OF_FILE: u32 = 0xC000_0011;

const READ_CHUNK: usize = 64 * 1024;

pub struct SmbSession {
    stream: TcpStream,
    msg_id: u64,
    session_id: u64,
    tree_id: u32,
}

impl SmbSession {
    pub fn connect(srv: &SmbServer) -> Result<SmbSession, String> {
        let port = if srv.port == 0 { 445 } else { srv.port };
        let addr = format!("{}:{port}", srv.host)
            .to_socket_addrs()
            .map_err(|e| format!("Resolve {}: {e}", srv.host))?
            .next()
            .ok_or_else(|| format!("Cannot resolve {}", srv.host))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(8))
            .map_err(|e| format!("Connect {}:{port}: {e}", srv.host))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));

        let mut sess = SmbSession { stream, msg_id: 0, session_id: 0, tree_id: 0 };
        sess.negotiate()?;
        sess.authenticate(&srv.username, &srv.password)?;
        let share = if srv.share.is_empty() { "IPC$" } else { srv.share.trim_matches('/') };
        sess.tree_connect(&srv.host, share)?;
        Ok(sess)
    }

    fn send_recv(&mut self, cmd: u16, body: &[u8]) -> Result<(u32, u64, u32, Vec<u8>), String> {
        let mut hdr = [0u8; 64];
        hdr[0..4].copy_from_slice(&SMB2_MAGIC);
        hdr[4..6].copy_from_slice(&64u16.to_le_bytes());
        hdr[6..8].copy_from_slice(&1u16.to_le_bytes());
        hdr[12..14].copy_from_slice(&cmd.to_le_bytes());
        hdr[14..16].copy_from_slice(&32u16.to_le_bytes());
        hdr[24..32].copy_from_slice(&self.msg_id.to_le_bytes());
        self.msg_id += 1;
        hdr[36..40].copy_from_slice(&self.tree_id.to_le_bytes());
        hdr[40..48].copy_from_slice(&self.session_id.to_le_bytes());

        let total = 64 + body.len();
        let mut frame = Vec::with_capacity(4 + total);
        frame.push(0);
        frame.extend_from_slice(&(total as u32).to_be_bytes()[1..4]);
        frame.extend_from_slice(&hdr);
        frame.extend_from_slice(body);
        self.stream.write_all(&frame).map_err(|e| format!("SMB write: {e}"))?;

        let mut nb = [0u8; 4];
        self.stream.read_exact(&mut nb).map_err(|e| format!("SMB read hdr: {e}"))?;
        let resp_len = ((nb[1] as usize) << 16) | ((nb[2] as usize) << 8) | (nb[3] as usize);
        if resp_len < 64 {
            return Err("Truncated SMB2 response".into());
        }
        let mut resp = vec![0u8; resp_len];
        self.stream.read_exact(&mut resp).map_err(|e| format!("SMB read body: {e}"))?;
        if resp[0..4] != SMB2_MAGIC {
            return Err("Invalid SMB2 magic".into());
        }
        let status = u32::from_le_bytes(resp[8..12].try_into().unwrap());
        let tree_id = u32::from_le_bytes(resp[36..40].try_into().unwrap());
        let session_id = u64::from_le_bytes(resp[40..48].try_into().unwrap());
        Ok((status, session_id, tree_id, resp))
    }

    fn negotiate(&mut self) -> Result<(), String> {
        let dialects: [u16; 3] = [0x0202, 0x0210, 0x0300];
        let mut body = Vec::with_capacity(36 + dialects.len() * 2);
        body.extend_from_slice(&36u16.to_le_bytes());
        body.extend_from_slice(&(dialects.len() as u16).to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&[0x56, 0x49, 0x44, 0x45, 0x4F, 0x52, 0x53, 0x01, 0, 0, 0, 0, 0, 0, 0, 1]);
        body.extend_from_slice(&0u64.to_le_bytes());
        for d in dialects {
            body.extend_from_slice(&d.to_le_bytes());
        }
        let (status, ..) = self.send_recv(CMD_NEGOTIATE, &body)?;
        if status != STATUS_SUCCESS {
            return Err(format!("SMB2 Negotiate failed: 0x{status:08x}"));
        }
        Ok(())
    }

    fn authenticate(&mut self, username: &str, password: &str) -> Result<(), String> {
        let neg_tok = ntlm_negotiate_message();
        let (status, sid, _, resp) = self.session_setup(&neg_tok)?;
        self.session_id = sid;
        if status == STATUS_SUCCESS {
            return Ok(());
        }
        if status != STATUS_MORE_PROCESSING_REQUIRED {
            return Err(format!("SMB2 SessionSetup #1 failed: 0x{status:08x}"));
        }
        let sec_offset = u16::from_le_bytes(resp[68..70].try_into().unwrap()) as usize;
        let sec_len = u16::from_le_bytes(resp[70..72].try_into().unwrap()) as usize;
        let challenge = resp.get(sec_offset..sec_offset + sec_len).ok_or("Missing NTLM challenge")?;
        let auth_tok = ntlm_authenticate_message(challenge, username, password)?;
        let (status2, sid2, _, _) = self.session_setup(&auth_tok)?;
        self.session_id = sid2;
        if status2 != STATUS_SUCCESS {
            return Err(format!("SMB2 auth failed: 0x{status2:08x}"));
        }
        Ok(())
    }

    fn session_setup(&mut self, sec_buf: &[u8]) -> Result<(u32, u64, u32, Vec<u8>), String> {
        let mut body = Vec::with_capacity(24 + sec_buf.len());
        body.extend_from_slice(&25u16.to_le_bytes());
        body.push(0);
        body.push(1);
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&(64u16 + 24).to_le_bytes());
        body.extend_from_slice(&(sec_buf.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(sec_buf);
        self.send_recv(CMD_SESSION_SETUP, &body)
    }

    fn tree_connect(&mut self, host: &str, share: &str) -> Result<(), String> {
        let unc = encode_utf16le(&format!("\\\\{host}\\{share}"));
        let mut body = Vec::with_capacity(8 + unc.len());
        body.extend_from_slice(&9u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&(64u16 + 8).to_le_bytes());
        body.extend_from_slice(&(unc.len() as u16).to_le_bytes());
        body.extend_from_slice(&unc);
        let (status, _, tid, _) = self.send_recv(CMD_TREE_CONNECT, &body)?;
        if status != STATUS_SUCCESS {
            return Err(format!("SMB2 TreeConnect({share}) failed: 0x{status:08x}"));
        }
        self.tree_id = tid;
        Ok(())
    }

    pub fn open_path(&mut self, path: &str, is_dir: bool) -> Result<([u8; 16], u64), String> {
        let rel = path.trim_matches('/').replace('/', "\\");
        let name_bytes = encode_utf16le(&rel);
        let mut body = Vec::with_capacity(56 + name_bytes.len().max(1));
        body.extend_from_slice(&57u16.to_le_bytes());
        body.push(0);
        body.push(0);
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0x0010_0001u32.to_le_bytes()); // READ_DATA / LIST_DIR | SYNCHRONIZE
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&7u32.to_le_bytes()); // Share R/W/D
        body.extend_from_slice(&1u32.to_le_bytes()); // FILE_OPEN
        body.extend_from_slice(&(if is_dir { 0x0000_0001u32 } else { 0x0000_0040u32 }).to_le_bytes());
        body.extend_from_slice(&(64u16 + 56).to_le_bytes());
        body.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        if name_bytes.is_empty() {
            body.push(0);
        } else {
            body.extend_from_slice(&name_bytes);
        }
        let (status, _, _, resp) = self.send_recv(CMD_CREATE, &body)?;
        if status != STATUS_SUCCESS {
            return Err(format!("SMB2 Open({rel}) failed: 0x{status:08x}"));
        }
        if resp.len() < 64 + 88 {
            return Err("Truncated SMB2 Create".into());
        }
        let eof = u64::from_le_bytes(resp[64 + 48..64 + 56].try_into().unwrap());
        let fid: [u8; 16] = resp[64 + 64..64 + 80].try_into().unwrap();
        Ok((fid, eof))
    }

    pub fn close(&mut self, fid: [u8; 16]) {
        let mut body = Vec::with_capacity(24);
        body.extend_from_slice(&24u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&fid);
        let _ = self.send_recv(CMD_CLOSE, &body);
    }

    pub fn read_at(&mut self, fid: [u8; 16], offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let req_len = len.min(READ_CHUNK) as u32;
        let mut body = Vec::with_capacity(49);
        body.extend_from_slice(&49u16.to_le_bytes());
        body.push(0);
        body.push(0);
        body.extend_from_slice(&req_len.to_le_bytes());
        body.extend_from_slice(&offset.to_le_bytes());
        body.extend_from_slice(&fid);
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.push(0);

        let (status, _, _, resp) = self.send_recv(CMD_READ, &body)?;
        if status == STATUS_END_OF_FILE {
            return Ok(Vec::new());
        }
        if status != STATUS_SUCCESS {
            return Err(format!("SMB2 Read failed: 0x{status:08x}"));
        }
        let data_off = resp[66] as usize;
        let data_len = u32::from_le_bytes(resp[68..72].try_into().unwrap()) as usize;
        Ok(resp.get(data_off..data_off + data_len).unwrap_or(&[]).to_vec())
    }
}

/// List folders, videos, and subtitle files inside an SMB directory.
pub fn list_dir(srv: &SmbServer, dir_path: &str) -> Result<Vec<VideoItem>, String> {
    let mut sess = SmbSession::connect(srv)?;
    let (fid, _) = sess.open_path(dir_path, true)?;
    let pattern = encode_utf16le("*");
    let mut out = Vec::new();
    loop {
        let mut body = Vec::with_capacity(32 + pattern.len());
        body.extend_from_slice(&33u16.to_le_bytes());
        body.push(0x03);
        body.push(0);
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&fid);
        body.extend_from_slice(&(64u16 + 32).to_le_bytes());
        body.extend_from_slice(&(pattern.len() as u16).to_le_bytes());
        body.extend_from_slice(&65536u32.to_le_bytes());
        body.extend_from_slice(&pattern);

        let (status, _, _, resp) = sess.send_recv(CMD_QUERY_DIRECTORY, &body)?;
        if status == STATUS_NO_MORE_FILES {
            break;
        }
        if status != STATUS_SUCCESS {
            sess.close(fid);
            return Err(format!("SMB2 QueryDir failed: 0x{status:08x}"));
        }
        let off = u16::from_le_bytes(resp[66..68].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(resp[68..72].try_into().unwrap()) as usize;
        let buf = resp.get(off..off + len).unwrap_or(&[]);
        let mut pos = 0usize;
        while pos + 94 <= buf.len() {
            let next = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let eof = u64::from_le_bytes(buf[pos + 40..pos + 48].try_into().unwrap());
            let attrs = u32::from_le_bytes(buf[pos + 56..pos + 60].try_into().unwrap());
            let name_len = u32::from_le_bytes(buf[pos + 60..pos + 64].try_into().unwrap()) as usize;
            if pos + 94 + name_len <= buf.len() {
                let name = decode_utf16le(&buf[pos + 94..pos + 94 + name_len]);
                if name != "." && name != ".." {
                    let is_dir = (attrs & 0x10) != 0;
                    let is_sub = !is_dir && is_subtitle_ext(&name);
                    if is_dir || is_video_ext(&name) || is_sub {
                        let full = if dir_path.is_empty() || dir_path == "/" {
                            format!("/{name}")
                        } else {
                            format!("{}/{}", dir_path.trim_end_matches('/'), name)
                        };
                        out.push(VideoItem {
                            id: format!("smb:{}:{full}", srv.id),
                            title: name,
                            folder: srv.name.clone(),
                            path: full,
                            content_uri: String::new(),
                            size_bytes: if is_dir { 0 } else { eof },
                            duration_ms: 0,
                            width: 0,
                            height: 0,
                            is_smb: true,
                            is_dir,
                            is_subtitle: is_sub,
                            smb_server_id: Some(srv.id.clone()),
                        });
                    }
                }
            }
            if next == 0 {
                break;
            }
            pos += next;
        }
    }
    sess.close(fid);
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    Ok(out)
}

/// Read an entire small file over SMB (e.g. sidecar `.ass` / `.srt` subtitle up to 16 MB).
pub fn read_small_file(srv: &SmbServer, path: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut sess = SmbSession::connect(srv)?;
    let (fid, eof) = sess.open_path(path, false)?;
    let cap = (eof as usize).min(max_bytes);
    let mut out = Vec::with_capacity(cap);
    let mut off = 0u64;
    while (off as usize) < cap {
        let chunk = sess.read_at(fid, off, (cap - off as usize).min(READ_CHUNK))?;
        if chunk.is_empty() {
            break;
        }
        off += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    sess.close(fid);
    Ok(out)
}

/// Random-access `Read + Seek` over an SMB file (used for probing MKV chapters/fonts/subs directly over LAN!).
pub struct SmbFileReader {
    sess: SmbSession,
    fid: [u8; 16],
    size: u64,
    pos: u64,
    cache_start: u64,
    cache: Vec<u8>,
}

impl SmbFileReader {
    pub fn open(srv: &SmbServer, path: &str) -> Result<SmbFileReader, String> {
        let mut sess = SmbSession::connect(srv)?;
        let (fid, size) = sess.open_path(path, false)?;
        Ok(SmbFileReader { sess, fid, size, pos: 0, cache_start: 0, cache: Vec::new() })
    }
}

impl Drop for SmbFileReader {
    fn drop(&mut self) {
        self.sess.close(self.fid);
    }
}

impl Read for SmbFileReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.size || buf.is_empty() {
            return Ok(0);
        }
        if self.pos < self.cache_start || self.pos >= self.cache_start + self.cache.len() as u64 {
            let chunk = self
                .sess
                .read_at(self.fid, self.pos, READ_CHUNK)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
            if chunk.is_empty() {
                return Ok(0);
            }
            self.cache_start = self.pos;
            self.cache = chunk;
        }
        let in_cache = (self.pos - self.cache_start) as usize;
        let avail = self.cache.len() - in_cache;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.cache[in_cache..in_cache + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SmbFileReader {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let new_pos = match pos {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(off) => self.size as i128 + off as i128,
            SeekFrom::Current(off) => self.pos as i128 + off as i128,
        };
        if new_pos < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "negative seek"));
        }
        self.pos = (new_pos as u64).min(self.size);
        Ok(self.pos)
    }
}

/// Embedded pure-Rust `127.0.0.1` HTTP Range server that streams any SMB file to Android's
/// hardware `MediaPlayer` / `MediaCodec` with instant byte-range seeking (zero full download!).
struct ProxyRegistry {
    port: u16,
    next_id: u64,
    entries: HashMap<String, (SmbServer, String)>,
}

static PROXY: OnceLock<Arc<Mutex<ProxyRegistry>>> = OnceLock::new();

pub fn register_smb_stream_url(srv: SmbServer, path: String) -> Result<String, String> {
    let reg = PROXY.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(ProxyRegistry { port, next_id: 1, entries: HashMap::new() }));
        let st_bg = state.clone();
        thread::Builder::new()
            .name("smb-http-proxy".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let st_c = st_bg.clone();
                    let _ = thread::Builder::new()
                        .name("smb-http-conn".into())
                        .spawn(move || handle_http_conn(stream, st_c));
                }
            })
            .expect("spawn smb-http-proxy");
        state
    });

    let mut guard = reg.lock().unwrap();
    let id = format!("s{}", guard.next_id);
    guard.next_id += 1;
    let ext = path.rsplit('.').next().unwrap_or("mkv");
    let key = format!("/{id}.{ext}");
    guard.entries.insert(key.clone(), (srv, path));
    // Keep only recent 8 stream registrations
    if guard.entries.len() > 8 {
        let keep_key = key.clone();
        guard.entries.retain(|k, _| k == &keep_key);
    }
    Ok(format!("http://127.0.0.1:{}{key}", guard.port))
}

fn handle_http_conn(mut stream: TcpStream, reg: Arc<Mutex<ProxyRegistry>>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(clone) = stream.try_clone() else { return };
    let mut reader = BufReader::new(clone);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let target = raw_target.split('?').next().unwrap_or(raw_target).to_string();

    let mut range_hdr: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') && k.eq_ignore_ascii_case("range") {
            range_hdr = Some(v.trim().to_string());
        }
    }

    let entry = reg.lock().unwrap().entries.get(&target).cloned();
    let Some((srv, smb_path)) = entry else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };

    let Ok(mut sess) = SmbSession::connect(&srv) else {
        let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let Ok((fid, total_size)) = sess.open_path(&smb_path, false) else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };

    let (start, end, is_partial) = parse_range(range_hdr.as_deref(), total_size);
    let content_len = if total_size == 0 { 0 } else { end.saturating_sub(start) + 1 };
    let mime = mime_for_path(&smb_path);

    let header = if is_partial {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total_size}\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n"
        )
    };
    if stream.write_all(header.as_bytes()).is_err() {
        sess.close(fid);
        return;
    }
    if method.eq_ignore_ascii_case("HEAD") || content_len == 0 {
        sess.close(fid);
        return;
    }

    let mut pos = start;
    let mut remaining = content_len;
    while remaining > 0 {
        let want = (remaining as usize).min(READ_CHUNK);
        match sess.read_at(fid, pos, want) {
            Ok(chunk) if !chunk.is_empty() => {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
                let n = chunk.len() as u64;
                pos += n;
                remaining = remaining.saturating_sub(n);
            }
            _ => break,
        }
    }
    sess.close(fid);
}

fn parse_range(hdr: Option<&str>, total: u64) -> (u64, u64, bool) {
    if total == 0 {
        return (0, 0, false);
    }
    let Some(h) = hdr else { return (0, total - 1, false) };
    let Some(spec) = h.strip_prefix("bytes=") else { return (0, total - 1, false) };
    let first = spec.split(',').next().unwrap_or("");
    let Some((a, b)) = first.split_once('-') else { return (0, total - 1, false) };
    let start = a.trim().parse::<u64>().unwrap_or(0).min(total - 1);
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<u64>().unwrap_or(total - 1).min(total - 1).max(start)
    };
    (start, end, true)
}

fn mime_for_path(p: &str) -> &'static str {
    match p.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "ts" | "m2ts" => "video/mp2t",
        "m3u8" => "application/vnd.apple.mpegurl",
        _ => "application/octet-stream",
    }
}

// --- Pure-Rust NTLMv2 & UTF-16LE helpers ---

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

fn unix_to_filetime(now_secs: u64) -> u64 {
    now_secs * 10_000_000 + 116_444_736_000_000_000
}

fn ntlm_negotiate_message() -> Vec<u8> {
    let mut msg = Vec::with_capacity(32);
    msg.extend_from_slice(b"NTLMSSP\0");
    msg.extend_from_slice(&1u32.to_le_bytes());
    msg.extend_from_slice(&0x2008_8207u32.to_le_bytes());
    msg.extend_from_slice(&[0u8; 16]);
    msg
}

fn ntlm_authenticate_message(raw_blob: &[u8], username: &str, password: &str) -> Result<Vec<u8>, String> {
    let start = raw_blob.windows(8).position(|w| w == b"NTLMSSP\0").ok_or("No NTLMSSP signature")?;
    let ch = &raw_blob[start..];
    if ch.len() < 48 {
        return Err("Truncated NTLM challenge".into());
    }
    let server_challenge = &ch[24..32];
    let target_info = {
        let len = u16::from_le_bytes(ch[40..42].try_into().unwrap()) as usize;
        let off = u32::from_le_bytes(ch[44..48].try_into().unwrap()) as usize;
        ch.get(off..off + len).unwrap_or(&[])
    };

    let (domain, user) = username.split_once('\\').unwrap_or(("", username));
    let domain_u16 = encode_utf16le(domain);
    let user_u16 = encode_utf16le(user);
    let ws_u16 = encode_utf16le("VIDEORS");

    let nt_resp = if user.is_empty() && password.is_empty() {
        Vec::new()
    } else {
        let nt_hash: [u8; 16] = Md4::digest(encode_utf16le(password)).into();
        let identity = encode_utf16le(&format!("{}{}", user.to_uppercase(), domain));
        let ntlmv2_hash = hmac_md5(&nt_hash, &identity);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let ft = unix_to_filetime(now);
        let client_ch: [u8; 8] = (now.wrapping_mul(0x9E37_79B9_7F4A_7C15)).to_le_bytes();
        let mut blob = Vec::with_capacity(32 + target_info.len() + 4);
        blob.extend_from_slice(&[0x01, 0x01, 0x00, 0x00, 0, 0, 0, 0]);
        blob.extend_from_slice(&ft.to_le_bytes());
        blob.extend_from_slice(&client_ch);
        blob.extend_from_slice(&[0u8; 4]);
        blob.extend_from_slice(target_info);
        blob.extend_from_slice(&[0u8; 4]);
        let mut inp = Vec::with_capacity(server_challenge.len() + blob.len());
        inp.extend_from_slice(server_challenge);
        inp.extend_from_slice(&blob);
        let proof = hmac_md5(&ntlmv2_hash, &inp);
        let mut out = Vec::with_capacity(16 + blob.len());
        out.extend_from_slice(&proof);
        out.extend_from_slice(&blob);
        out
    };

    let mut payload = Vec::new();
    let mut field = |data: &[u8]| -> [u8; 8] {
        let off = (64 + payload.len()) as u32;
        let len = data.len() as u16;
        payload.extend_from_slice(data);
        let mut f = [0u8; 8];
        f[0..2].copy_from_slice(&len.to_le_bytes());
        f[2..4].copy_from_slice(&len.to_le_bytes());
        f[4..8].copy_from_slice(&off.to_le_bytes());
        f
    };

    let lm_f = field(&[]);
    let nt_f = field(&nt_resp);
    let dom_f = field(&domain_u16);
    let usr_f = field(&user_u16);
    let ws_f = field(&ws_u16);
    let key_f = field(&[]);

    let mut msg = Vec::with_capacity(64 + payload.len());
    msg.extend_from_slice(b"NTLMSSP\0");
    msg.extend_from_slice(&3u32.to_le_bytes());
    msg.extend_from_slice(&lm_f);
    msg.extend_from_slice(&nt_f);
    msg.extend_from_slice(&dom_f);
    msg.extend_from_slice(&usr_f);
    msg.extend_from_slice(&ws_f);
    msg.extend_from_slice(&key_f);
    msg.extend_from_slice(&0x2008_8205u32.to_le_bytes());
    msg.extend_from_slice(&payload);
    Ok(msg)
}

fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    let mut mac = <Hmac<Md5> as Mac>::new_from_slice(key).expect("HMAC");
    mac.update(data);
    mac.finalize().into_bytes().into()
}
