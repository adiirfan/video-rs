//! Shared Private Vault (.HoloVault) backend for Holo Video (`video-rs`).
//!
//! - Shares `/storage/emulated/0/.HoloVault` with Holo Files and Holo Gallery.
//! - Zero-temp-file, zero-network playback via `VaultDataSource` (`MediaDataSource`)
//!   backed directly by seekable 64 KiB XChaCha20-Poly1305 `VaultReader`.
//! - Supports both hardware `MediaPlayer` AND pure-Rust `rav1d` AV1 + GPU YUV10 playback,
//!   plus in-RAM MKV embedded ASS/SRT subtitle & chapter extraction!

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;

use holo_vault::{Vault, VaultEntry, VaultKey, VaultReader};
use jni::objects::{Global, JByteArray, JClass, JLongArray, JObject, JValue};
use jni::sys::{jint, jlong};
use jni::{EnvUnowned, JavaVM, jni_sig, jni_str};
use video_core::model::VideoItem;

use crate::draw_ui::THUMB_PX;

pub const STORAGE_ROOT: &str = "/storage/emulated/0";
pub const VAULT_THUMB_PREFIX: &str = "vault_thumb:";

// --- Zero-temp-file MediaDataSource JNI stream table ---

struct StreamHandle {
    blob_path: PathBuf,
    key: VaultKey,
    reader: Arc<Mutex<VaultReader>>,
}

static NEXT_STREAM: AtomicI64 = AtomicI64::new(1);
static STREAMS: OnceLock<Mutex<HashMap<i64, StreamHandle>>> = OnceLock::new();

fn streams_map() -> &'static Mutex<HashMap<i64, StreamHandle>> {
    STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register_stream(blob_path: PathBuf, key: VaultKey, reader: VaultReader) -> i64 {
    let id = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
    streams_map().lock().unwrap().insert(
        id,
        StreamHandle {
            blob_path,
            key,
            reader: Arc::new(Mutex::new(reader)),
        },
    );
    id
}

pub fn clone_stream_handle(handle: i64) -> i64 {
    let info = {
        let map = streams_map().lock().unwrap();
        map.get(&handle).map(|h| (h.blob_path.clone(), h.key.clone()))
    };
    let Some((blob_path, key)) = info else { return -1 };
    let Ok(reader) = VaultReader::open(&blob_path, key.clone()) else { return -1 };
    register_stream(blob_path, key, reader)
}

pub fn open_cloned_reader(handle: i64) -> Option<VaultReader> {
    let info = {
        let map = streams_map().lock().unwrap();
        map.get(&handle).map(|h| (h.blob_path.clone(), h.key.clone()))
    };
    let (blob_path, key) = info?;
    VaultReader::open(&blob_path, key).ok()
}

pub fn close_stream_handle(handle: i64) {
    streams_map().lock().unwrap().remove(&handle);
}

pub fn revoke_all_streams() {
    streams_map().lock().unwrap().clear();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultStreamSize<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    handle: jlong,
) -> jlong {
    let entry = streams_map().lock().unwrap().get(&handle).map(|h| h.reader.clone());
    match entry {
        Some(r) => r.lock().unwrap().len() as jlong,
        None => -1,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultStreamClone<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    handle: jlong,
) -> jlong {
    clone_stream_handle(handle)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultStreamReadAt<'l>(
    mut unowned_env: EnvUnowned<'l>,
    _class: JClass<'l>,
    handle: jlong,
    pos: jlong,
    buf: JByteArray<'l>,
    offset: jint,
    size: jint,
) -> jint {
    if pos < 0 || offset < 0 || size <= 0 {
        return -1;
    }
    let Some(reader_arc) = streams_map().lock().unwrap().get(&handle).map(|h| h.reader.clone()) else {
        return -1;
    };
    let want = (size as usize).min(256 * 1024);
    let mut tmp = vec![0u8; want];
    let n = {
        let mut r = reader_arc.lock().unwrap();
        if r.seek(SeekFrom::Start(pos as u64)).is_err() {
            return -1;
        }
        match r.read(&mut tmp) {
            Ok(0) => return -1,
            Ok(n) => n,
            Err(_) => return -1,
        }
    };
    let outcome = unowned_env.with_env(|env| -> jni::errors::Result<jint> {
        let signed: &[i8] = unsafe { std::slice::from_raw_parts(tmp.as_ptr().cast(), n) };
        buf.set_region(env, offset, signed)?;
        Ok(n as jint)
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_videors_app_MainActivity_nativeVaultStreamClose<'l>(
    _env: EnvUnowned<'l>,
    _class: JClass<'l>,
    handle: jlong,
) {
    close_stream_handle(handle);
}

// --- Video entry filtering & square RGBA resizer ---

fn is_video_entry(e: &VaultEntry) -> bool {
    if e.is_dir {
        return false;
    }
    if e.mime.to_ascii_lowercase().starts_with("video/") {
        return true;
    }
    let ext = Path::new(&e.name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "mp4" | "mkv" | "webm" | "mov" | "3gp" | "m4v" | "avi" | "ts" | "flv" | "wmv")
}

fn to_video_items(entries: &[VaultEntry]) -> Vec<VideoItem> {
    let mut list: Vec<&VaultEntry> = entries.iter().filter(|e| is_video_entry(e)).collect();
    list.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    list.into_iter()
        .map(|e| VideoItem {
            id: e.id.clone(),
            title: e.name.clone(),
            folder: "Private Vault".into(),
            path: format!("{VAULT_THUMB_PREFIX}{}", e.id),
            content_uri: format!("vault_id:{}", e.id),
            size_bytes: e.size,
            duration_ms: 0,
            width: 0,
            height: 0,
            is_smb: false,
            is_dir: false,
            is_subtitle: false,
            smb_server_id: None,
        })
        .collect()
}

fn resize_square_rgba(src: &[u8], src_dim: u32, dst_dim: u32) -> Vec<u8> {
    if src_dim == dst_dim {
        return src.to_vec();
    }
    let (sw, dw) = (src_dim as usize, dst_dim as usize);
    let mut out = vec![0u8; dw * dw * 4];
    let scale = src_dim as f32 / dst_dim as f32;
    for dy in 0..dw {
        let sy = ((dy as f32 + 0.5) * scale - 0.5).clamp(0.0, (sw - 1) as f32);
        let y0 = sy as usize;
        let y1 = (y0 + 1).min(sw - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dw {
            let sx = ((dx as f32 + 0.5) * scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = sx as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;
            let p00 = (y0 * sw + x0) * 4;
            let p10 = (y0 * sw + x1) * 4;
            let p01 = (y1 * sw + x0) * 4;
            let p11 = (y1 * sw + x1) * 4;
            let dst = (dy * dw + dx) * 4;
            for c in 0..4 {
                let top = src[p00 + c] as f32 + (src[p10 + c] as f32 - src[p00 + c] as f32) * fx;
                let bot = src[p01 + c] as f32 + (src[p11 + c] as f32 - src[p01 + c] as f32) * fx;
                out[dst + c] = (top + (bot - top) * fy + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

pub fn vault_exists() -> bool {
    Vault::exists(Path::new(STORAGE_ROOT))
}

// --- Background Vault Worker ---

pub enum VaultReq {
    Create { password: String },
    UnlockPwd { password: String },
    UnlockKey { key: [u8; 32] },
    ChangePwd { old_pwd: String, new_pwd: String },
    ImportLocal { path: String, title: String },
    Restore { id: String, title: String },
    Delete { id: String, title: String },
    LoadThumbAndInfo { id: String },
    PreparePlay { id: String, title: String },
    Lock,
}

pub enum VaultEvent {
    Created(Result<(Vec<VideoItem>, [u8; 32]), String>),
    Unlocked(Result<(Vec<VideoItem>, [u8; 32], bool), String>),
    ChangedPwd(Result<(), String>),
    Imported { items: Vec<VideoItem>, title: String, err: Option<String> },
    Restored { items: Vec<VideoItem>, title: String, err: Option<String> },
    Deleted { items: Vec<VideoItem>, title: String, err: Option<String> },
    ThumbAndInfo { id: String, rgba: Option<Vec<u8>>, dur_ms: i64, width: u32, height: u32 },
    PlayReady { id: String, title: String, handle: i64 },
}

pub fn spawn_vault_worker<F>(vm: JavaVM, activity: Arc<Mutex<Option<Global<JObject<'static>>>>>, emit: F) -> mpsc::Sender<VaultReq>
where
    F: Fn(VaultEvent) + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<VaultReq>();
    thread::Builder::new()
        .name("video-vault".into())
        .spawn(move || {
            let mut vault: Option<Vault> = None;

            while let Ok(req) = rx.recv() {
                match req {
                    VaultReq::Lock => {
                        revoke_all_streams();
                        vault = None;
                    }
                    VaultReq::Create { password } => match Vault::create(Path::new(STORAGE_ROOT), &password) {
                        Ok(v) => {
                            let mk = *v.master_key().as_bytes();
                            let items = to_video_items(v.list_all());
                            vault = Some(v);
                            emit(VaultEvent::Created(Ok((items, mk))));
                        }
                        Err(e) => emit(VaultEvent::Created(Err(e.to_string()))),
                    },
                    VaultReq::UnlockPwd { password } => match Vault::unlock_with_password(Path::new(STORAGE_ROOT), &password) {
                        Ok(v) => {
                            let mk = *v.master_key().as_bytes();
                            let items = to_video_items(v.list_all());
                            vault = Some(v);
                            emit(VaultEvent::Unlocked(Ok((items, mk, false))));
                        }
                        Err(e) => emit(VaultEvent::Unlocked(Err(e.to_string()))),
                    },
                    VaultReq::UnlockKey { key } => match Vault::unlock_with_raw_key(Path::new(STORAGE_ROOT), key) {
                        Ok(v) => {
                            let mk = *v.master_key().as_bytes();
                            let items = to_video_items(v.list_all());
                            vault = Some(v);
                            emit(VaultEvent::Unlocked(Ok((items, mk, true))));
                        }
                        Err(e) => emit(VaultEvent::Unlocked(Err(e.to_string()))),
                    },
                    VaultReq::ChangePwd { old_pwd, new_pwd } => {
                        let res = match vault.as_mut() {
                            Some(v) => v.change_password(&old_pwd, &new_pwd).map_err(|e| e.to_string()),
                            None => Err("Vault is locked".into()),
                        };
                        emit(VaultEvent::ChangedPwd(res));
                    }
                    VaultReq::ImportLocal { path, title } => {
                        let Some(v) = vault.as_mut() else {
                            emit(VaultEvent::Imported { items: Vec::new(), title, err: Some("Unlock Private Vault first".into()) });
                            continue;
                        };
                        let _ = v.reload_index();
                        let cancel = AtomicBool::new(false);
                        match v.import_file(Path::new(&path), "/", false, None, &cancel, |_| {}) {
                            Ok(entry) => {
                                // Pre-generate 128x128 encrypted thumb via VaultDataSource so Files & Gallery also see it instantly
                                if let Ok(reader) = v.open_reader(&entry.id) {
                                    let h = register_stream(v.blob_path(&entry.id), v.master_key(), reader);
                                    if let Some(t256) = call_java_vault_thumb(&vm, &activity, h, THUMB_PX as i32)
                                        && t256.len() == (THUMB_PX * THUMB_PX * 4) as usize
                                    {
                                        let t128 = resize_square_rgba(&t256, THUMB_PX, 128);
                                        let _ = v.save_thumb(&entry.id, &t128);
                                    }
                                    close_stream_handle(h);
                                }
                                call_java_delete_local(&vm, &activity, &path);
                                emit(VaultEvent::Imported {
                                    items: to_video_items(v.list_all()),
                                    title: entry.name,
                                    err: None,
                                });
                            }
                            Err(e) => emit(VaultEvent::Imported {
                                items: to_video_items(v.list_all()),
                                title,
                                err: Some(e.to_string()),
                            }),
                        }
                    }
                    VaultReq::Restore { id, title } => {
                        let Some(v) = vault.as_mut() else {
                            emit(VaultEvent::Restored { items: Vec::new(), title, err: Some("Vault is locked".into()) });
                            continue;
                        };
                        let cancel = AtomicBool::new(false);
                        let fallback = Path::new("/storage/emulated/0/Movies/Restored");
                        match v.export_entry(&id, None, fallback, true, &cancel, &mut |_, _| {}) {
                            Ok(out_path) => {
                                call_java_scan_file(&vm, &activity, &out_path.to_string_lossy());
                                emit(VaultEvent::Restored {
                                    items: to_video_items(v.list_all()),
                                    title,
                                    err: None,
                                });
                            }
                            Err(e) => emit(VaultEvent::Restored {
                                items: to_video_items(v.list_all()),
                                title,
                                err: Some(e.to_string()),
                            }),
                        }
                    }
                    VaultReq::Delete { id, title } => {
                        let Some(v) = vault.as_mut() else {
                            emit(VaultEvent::Deleted { items: Vec::new(), title, err: Some("Vault is locked".into()) });
                            continue;
                        };
                        match v.delete(&id) {
                            Ok(()) => emit(VaultEvent::Deleted {
                                items: to_video_items(v.list_all()),
                                title,
                                err: None,
                            }),
                            Err(e) => emit(VaultEvent::Deleted {
                                items: to_video_items(v.list_all()),
                                title,
                                err: Some(e.to_string()),
                            }),
                        }
                    }
                    VaultReq::LoadThumbAndInfo { id } => {
                        let Some(v) = vault.as_mut() else { continue };
                        let mut rgba = None;
                        if let Ok(Some(t128)) = v.read_thumb(&id)
                            && t128.len() == 128 * 128 * 4
                        {
                            rgba = Some(resize_square_rgba(&t128, 128, THUMB_PX));
                        }
                        let mut dur_ms = 0i64;
                        let mut width = 0u32;
                        let mut height = 0u32;
                        if let Ok(reader) = v.open_reader(&id) {
                            let h = register_stream(v.blob_path(&id), v.master_key(), reader);
                            let h_info = clone_stream_handle(h);
                            if h_info > 0 {
                                let (d, w, hi) = call_java_vault_info(&vm, &activity, h_info);
                                dur_ms = d;
                                width = w;
                                height = hi;
                                close_stream_handle(h_info);
                            }
                            if rgba.is_none() {
                                let h_th = clone_stream_handle(h);
                                if h_th > 0 {
                                    if let Some(t256) = call_java_vault_thumb(&vm, &activity, h_th, THUMB_PX as i32)
                                        && t256.len() == (THUMB_PX * THUMB_PX * 4) as usize
                                    {
                                        let t128 = resize_square_rgba(&t256, THUMB_PX, 128);
                                        let _ = v.save_thumb(&id, &t128);
                                        rgba = Some(t256);
                                    }
                                    close_stream_handle(h_th);
                                }
                            }
                            close_stream_handle(h);
                        }
                        emit(VaultEvent::ThumbAndInfo { id, rgba, dur_ms, width, height });
                    }
                    VaultReq::PreparePlay { id, title } => {
                        let Some(v) = vault.as_ref() else { continue };
                        if let Ok(reader) = v.open_reader(&id) {
                            let handle = register_stream(v.blob_path(&id), v.master_key(), reader);
                            emit(VaultEvent::PlayReady { id, title, handle });
                        }
                    }
                }
            }
        })
        .expect("video-vault thread");
    tx
}

// --- JNI helpers used by the Vault worker thread ---

fn call_java_vault_thumb(vm: &JavaVM, activity: &Mutex<Option<Global<JObject<'static>>>>, handle: i64, size: i32) -> Option<Vec<u8>> {
    let act_guard = activity.lock().unwrap();
    let act = act_guard.as_ref()?;
    let mut out = None;
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let obj = env
            .call_method(act, jni_str!("onVaultThumbFromStream"), jni_sig!("(JI)[B"), &[JValue::Long(handle), JValue::Int(size)])?
            .l()?;
        if !obj.is_null() {
            let arr = env.cast_local::<JByteArray>(obj)?;
            out = Some(env.convert_byte_array(&arr)?);
        }
        Ok(())
    });
    out
}

fn call_java_vault_info(vm: &JavaVM, activity: &Mutex<Option<Global<JObject<'static>>>>, handle: i64) -> (i64, u32, u32) {
    let act_guard = activity.lock().unwrap();
    let Some(act) = act_guard.as_ref() else { return (0, 0, 0) };
    let mut out = (0i64, 0u32, 0u32);
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let obj = env
            .call_method(act, jni_str!("onVaultVideoInfo"), jni_sig!("(J)[J"), &[JValue::Long(handle)])?
            .l()?;
        if !obj.is_null() {
            let arr = env.cast_local::<JLongArray>(obj)?;
            let mut v = [0i64; 3];
            arr.get_region(env, 0, &mut v)?;
            out = (v[0].max(0), v[1].max(0) as u32, v[2].max(0) as u32);
        }
        Ok(())
    });
    out
}

fn call_java_delete_local(vm: &JavaVM, activity: &Mutex<Option<Global<JObject<'static>>>>, path: &str) {
    let act_guard = activity.lock().unwrap();
    let Some(act) = act_guard.as_ref() else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let jp = env.new_string(path)?;
        let _ = env.call_method(act, jni_str!("onDeleteLocalVideo"), jni_sig!("(Ljava/lang/String;)Z"), &[JValue::Object(&jp)]);
        Ok(())
    });
}

fn call_java_scan_file(vm: &JavaVM, activity: &Mutex<Option<Global<JObject<'static>>>>, path: &str) {
    let act_guard = activity.lock().unwrap();
    let Some(act) = act_guard.as_ref() else { return };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let jp = env.new_string(path)?;
        let _ = env.call_method(act, jni_str!("onScanFile"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&jp)]);
        Ok(())
    });
}
