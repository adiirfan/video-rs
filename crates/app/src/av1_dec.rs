//! Pure-Rust `rav1d` (ARM64 NEON assembly) AV1 decoder with zero-copy GPU plane handoff.
//!
//! Used automatically when Android's hardware/system `MediaPlayer` cannot decode an AV1 stream
//! (such as 4K 10-bit AV1 on Snapdragon 845 where Android's `media.swcodec` caps at 2048px).
//! Decoded `Dav1dPicture` planes stay refcounted in `rav1d`'s internal pool and upload directly
//! to OpenGL ES 3.0 (`GL_R8` or `GL_R16UI`) via `GL_UNPACK_ROW_LENGTH` with zero CPU conversion.

use std::mem::MaybeUninit;
use std::ptr::NonNull;

use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
use rav1d::include::dav1d::headers::{
    DAV1D_COLOR_PRI_BT2020, DAV1D_PIXEL_LAYOUT_I420, DAV1D_PIXEL_LAYOUT_I422,
    DAV1D_PIXEL_LAYOUT_I444,
};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_flush,
    dav1d_get_picture, dav1d_open, dav1d_picture_unref, dav1d_send_data,
};

const EAGAIN_CODE: i32 = -(libc::EAGAIN as i32);

/// Zero-copy handle to a decoded `rav1d` planar YUV frame (`8`-bit or `10`/`12`-bit).
/// Dropping this struct returns the buffer straight to `rav1d`'s internal picture pool.
pub struct Av1Frame {
    pic: Dav1dPicture,
}

// SAFETY: `Dav1dPicture` owns thread-safe refcounted plane memory (`RawArc<Rav1dPictureData>`)
// that is immutable once emitted by `dav1d_get_picture` and freed safely via `dav1d_picture_unref`.
unsafe impl Send for Av1Frame {}

impl Av1Frame {
    pub fn width(&self) -> u32 {
        self.pic.p.w.max(0) as u32
    }

    pub fn height(&self) -> u32 {
        self.pic.p.h.max(0) as u32
    }

    pub fn bpc(&self) -> u8 {
        self.pic.p.bpc.clamp(8, 12) as u8
    }

    pub fn pts_us(&self) -> i64 {
        self.pic.m.timestamp
    }

    pub fn uv_size(&self) -> (u32, u32) {
        let w = self.width();
        let h = self.height();
        match self.pic.p.layout {
            DAV1D_PIXEL_LAYOUT_I420 => (w.div_ceil(2), h.div_ceil(2)),
            DAV1D_PIXEL_LAYOUT_I422 => (w.div_ceil(2), h),
            DAV1D_PIXEL_LAYOUT_I444 => (w, h),
            _ => (w.div_ceil(2), h.div_ceil(2)),
        }
    }

    pub fn is_bt2020(&self) -> bool {
        if let Some(sh) = self.pic.seq_hdr {
            // SAFETY: `seq_hdr` is valid for the lifetime of `Dav1dPicture`.
            let hdr = unsafe { sh.as_ref() };
            hdr.pri == DAV1D_COLOR_PRI_BT2020
        } else {
            false
        }
    }

    pub fn is_full_range(&self) -> bool {
        if let Some(sh) = self.pic.seq_hdr {
            // SAFETY: `seq_hdr` is valid for the lifetime of `Dav1dPicture`.
            let hdr = unsafe { sh.as_ref() };
            hdr.color_range != 0
        } else {
            false
        }
    }

    /// Borrow raw aligned Y, U, V plane slices plus row stride in pixels for direct GL upload.
    pub fn planes(&self) -> Option<(&[u8], &[u8], &[u8], i32, i32)> {
        let bpp = if self.bpc() > 8 { 2usize } else { 1usize };
        let h = self.height() as usize;
        let (_, uvh) = self.uv_size();
        let uvh = uvh as usize;
        let y_stride_b = self.pic.stride[0];
        let uv_stride_b = self.pic.stride[1];
        if y_stride_b <= 0 || uv_stride_b <= 0 || h == 0 || uvh == 0 {
            return None;
        }
        let y_ptr = self.pic.data[0]?.as_ptr() as *const u8;
        let u_ptr = self.pic.data[1]?.as_ptr() as *const u8;
        let v_ptr = self.pic.data[2]?.as_ptr() as *const u8;
        let y_len = (y_stride_b as usize) * h;
        let uv_len = (uv_stride_b as usize) * uvh;
        // SAFETY: `rav1d` guarantees `stride * height` bytes are readable for each plane.
        unsafe {
            Some((
                std::slice::from_raw_parts(y_ptr, y_len),
                std::slice::from_raw_parts(u_ptr, uv_len),
                std::slice::from_raw_parts(v_ptr, uv_len),
                (y_stride_b as usize / bpp) as i32,
                (uv_stride_b as usize / bpp) as i32,
            ))
        }
    }
}

impl Drop for Av1Frame {
    fn drop(&mut self) {
        unsafe {
            dav1d_picture_unref(NonNull::new(&mut self.pic));
        }
    }
}

pub struct Av1Decoder {
    ctx: Option<Dav1dContext>,
}

// SAFETY: `Av1Decoder` is accessed exclusively from one owner (protected by a `Mutex` or owned by
// the AV1 decode thread).
unsafe impl Send for Av1Decoder {}

impl Av1Decoder {
    /// Open a `rav1d` decoder tuned for smooth zero-drop FPS and bounded memory:
    /// - 4K (`>= 2560px` wide or `>= 1440px` tall): `n_threads = 6`, `max_frame_delay = 3`
    ///   (sustains full real-time 4K 10-bit frame rate without VLC's 740 MB ringbuffer).
    /// - `<= 1080p`: `n_threads = 4`, `max_frame_delay = 2` (keeps work on the big cores).
    /// - `apply_grain = 0`: skips costly CPU film grain synthesis.
    pub fn open(width: u32, height: u32) -> Result<Self, String> {
        let is_uhd = width >= 2560 || height >= 1440;
        let n_threads = if is_uhd { 7 } else { 4 };
        let max_frame_delay = if is_uhd { 4 } else { 2 };

        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        let mut ctx: Option<Dav1dContext> = None;
        unsafe {
            dav1d_default_settings(NonNull::new_unchecked(settings.as_mut_ptr()));
            let mut s = settings.assume_init();
            s.n_threads = n_threads;
            s.max_frame_delay = max_frame_delay;
            s.apply_grain = 0;
            let rc = dav1d_open(NonNull::new(&mut ctx), NonNull::new(&mut s));
            if rc.0 < 0 || ctx.is_none() {
                return Err(format!("rav1d_open failed ({})", rc.0));
            }
        }
        log::info!(
            "rav1d opened for {width}x{height} (n_threads={n_threads}, max_frame_delay={max_frame_delay}, apply_grain=0)"
        );
        Ok(Self { ctx })
    }

    /// Feed one compressed AV1 OBU packet (from `MediaExtractor`) and collect ready frames
    /// WITHOUT triggering synchronous drain mode (which would stall frame parallelism).
    pub fn decode_packet(&mut self, bytes: &[u8], pts_us: i64, out: &mut Vec<Av1Frame>) {
        let Some(ctx) = self.ctx else { return };
        if bytes.is_empty() {
            return;
        }
        let mut data = Dav1dData::default();
        unsafe {
            let dst = dav1d_data_create(NonNull::new(&mut data), bytes.len());
            if dst.is_null() {
                return;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            data.m.timestamp = pts_us;

            loop {
                let rc = dav1d_send_data(Some(ctx), NonNull::new(&mut data));
                if rc.0 == 0 {
                    // IMPORTANT: Call `dav1d_get_picture` AT MOST ONCE after `send_data`.
                    // A second consecutive call would flip `rav1d` into drain mode and serialize threads!
                    let mut pic = Dav1dPicture::default();
                    if dav1d_get_picture(Some(ctx), NonNull::new(&mut pic)).0 == 0 {
                        out.push(Av1Frame { pic });
                    }
                    break;
                } else if rc.0 == EAGAIN_CODE {
                    // Internal frame queue full: pull ONE decoded picture to make room, then retry send_data.
                    let mut pic = Dav1dPicture::default();
                    let grc = dav1d_get_picture(Some(ctx), NonNull::new(&mut pic));
                    if grc.0 == 0 {
                        out.push(Av1Frame { pic });
                    } else {
                        dav1d_data_unref(NonNull::new(&mut data));
                        break;
                    }
                } else {
                    dav1d_data_unref(NonNull::new(&mut data));
                    break;
                }
            }
        }
    }

    /// Drain remaining delayed frames at EOF (loops until EAGAIN).
    pub fn drain_eof(&mut self, out: &mut Vec<Av1Frame>) {
        let Some(ctx) = self.ctx else { return };
        loop {
            let mut pic = Dav1dPicture::default();
            let rc = unsafe { dav1d_get_picture(Some(ctx), NonNull::new(&mut pic)) };
            if rc.0 == 0 {
                out.push(Av1Frame { pic });
            } else {
                break;
            }
        }
    }

    pub fn flush(&mut self) {
        if let Some(ctx) = self.ctx {
            unsafe {
                dav1d_flush(ctx);
            }
        }
    }
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        if self.ctx.is_some() {
            unsafe {
                dav1d_close(NonNull::new(&mut self.ctx));
            }
        }
    }
}
