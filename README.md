# Holo Video (`video-rs`)

A lightweight, Dark Holo (Android 4) Android video player built in **Rust** with direct **OpenGL ES 3.0** GPU rendering, zero-copy hardware decoding, pure-Rust anime `.ass` fansub typesetting, LAN/SMB2–3 streaming, modern fMP4 HLS `.m3u8` playback, Picture-in-Picture, and an automatic `rav1d` ARM64 NEON + GPU YUV10 AV1 fallback.

## Features

- **Dark Holo GPU UI** (`crates/draw`, `crates/platform`, `crates/app`): single-draw-call OpenGL ES 3.0 renderer with responsive sidebar layout on wide/unfolded screens (`>= 600dp`) and portrait bottom tabs (`LOCAL`, `LAN / SMB`, `HLS / NET`).
- **Zero-Copy Hardware Playback**: Android `MediaPlayer` -> `SurfaceTexture` -> `GL_TEXTURE_EXTERNAL_OES` shader with strict frame-driven rendering and adaptive 1 Hz sync.
- **Pure-Rust Anime Fansub ASS/SSA Engine** ([holo-player](https://github.com/adiirfan/holo-player) `holo-media`: `ass.rs`, `ass_render.rs`): supports `.ass`/`.ssa`/`.srt`/`.vtt` including `\pos`, `\move`, `\an`, `\fn`, `\fs`, `\frz`, `\fscx`/`\fscy`, `\bord`, `\shad`, `\c`/`\1c`/`\2c`/`\3c`/`\4c`, `\alpha`, `\fad`/`\fade`, `\k`/`\kf` karaoke sweeps, `\clip`, and embedded MKV `.ttf`/`.otf` fonts via a pure-Rust Matroska EBML demuxer (holo-player `holo-media`: `mkv.rs`).
- **Local + LAN/SMB2–3 + Network HLS (`.m3u8`)**:
  - **Local**: `MediaStore.Video` library with folder chips, 16:9 thumbnails, resolution/duration badges, resume bars, and `ACTION_VIEW` intent support.
  - **LAN / SMB**: Pure-Rust SMB2/3 client with NTLMv2 auth and an embedded `127.0.0.1` HTTP Range-request proxy (`206 Partial Content`) for instant streaming and seeking.
  - **Network HLS**: Pure-Rust `.m3u8` master/media parser with variant quality switching and an embedded `127.0.0.1` HTTP `206` fMP4 proxy supporting modern `#EXT-X-MAP` / `.m4s` / `#EXT-X-BYTERANGE` streams (including 4K 10-bit HEVC HLS).
- **Hybrid CPU+GPU 4K 10-bit AV1 Fallback (`rav1d` + GLES 3.0 Fused CDEF & Film Grain)**: automatically engages `rav1d` (ARM64 NEON/dotprod/i8mm/sve2 assembly) with zero-copy `GL_UNPACK_ROW_LENGTH` upload to a GLES 3.0 `GL_R8` / `GL_R16UI` planar YUV->RGB shader when system `MediaPlayer` cannot decode an AV1 profile. For `>= 1080p` streams, reference frames stay 100% bit-exact on CPU NEON (zero drift) while non-reference frames offload spec-exact 8-direction Y+U+V AV1 CDEF and film grain synthesis directly into the display fragment shader with zero GPU->CPU readback.
- **Picture-in-Picture & VLC Gestures**: auto-PiP on Home with matched aspect ratio and `RemoteAction` controls (`-10s`, `Play/Pause`, `+10s`), left-half brightness, right-half volume, horizontal scrub seek, double-tap `+/-10s`, long-press `2x` speed, screen lock, and slide-over Tracks/Subtitles/Chapters/HLS Quality drawer.

## Building

```bash
cargo test -p video-core -p video-draw
cargo build --target aarch64-linux-android --release -p video-app
cp target/aarch64-linux-android/release/libvideo.so android/app/src/main/jniLibs/arm64-v8a/libvideo.so
cd android && gradle assembleRelease
```

## License

MIT
