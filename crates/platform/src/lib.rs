//! Minimal Android OpenGL ES 3.0 + Holo drawing platform for `keyboard-rs`.
//! Works directly on a raw `ANativeWindow*` (from `SurfaceView`), requiring
//! no `NativeActivity`.

#[cfg(target_os = "android")]
pub mod fonts;
#[cfg(target_os = "android")]
pub mod gl_surface;
pub mod holo;
#[cfg(target_os = "android")]
pub mod render;
#[cfg(target_os = "android")]
pub use holo_video_gl::{anime4k, smooth, spatial, video_pass};
