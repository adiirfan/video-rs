//! Single-draw-call Dark Holo OpenGL ES 3.0 UI renderer for `video-rs`.
//! Draws both the responsive Browser (Local / LAN SMB / Network HLS) and the Player OSD,
//! chapter ticks, VLC gesture HUD, and slide-over Tracks/Subtitles/Chapters/Quality drawer.

use video_core::model::{AspectMode, RepeatMode, format_size, format_time};
use video_core::ui::{AppState, BrowserTab, DrawerTab, Screen, SettingRow};
use video_draw::batch::Batch;
use video_draw::{Rect, Rgba};
use video_platform::fonts::Weight;
use video_platform::holo::{self, BLACK, DIVIDER, ROW_LINE, TEXT_QUIET, WHITE};
use video_platform::render::Renderer;

pub const THUMB_PX: u32 = 256;

const BG_DARK: u32 = 0x050505;
const SURFACE_DARK: u32 = 0x111111;
const CARD_BG: u32 = 0x151515;
const BAR_BG: u32 = 0x0C0C0C;

/// Compute the destination rectangle of the video frame on screen given `AspectMode`.
pub fn compute_video_rect(w: f32, h: f32, vw: u32, vh: u32, aspect: AspectMode) -> (f32, f32, f32, f32) {
    let vid_ar = match aspect {
        AspectMode::Ratio16x9 => 16.0 / 9.0,
        AspectMode::Ratio4x3 => 4.0 / 3.0,
        _ => {
            if vw > 0 && vh > 0 {
                vw as f32 / vh as f32
            } else {
                16.0 / 9.0
            }
        }
    };
    let scr_ar = w / h.max(1.0);
    match aspect {
        AspectMode::Fill => (0.0, 0.0, w, h),
        AspectMode::Zoom => {
            if vid_ar > scr_ar {
                let tw = h * vid_ar;
                ((w - tw) * 0.5, 0.0, tw, h)
            } else {
                let th = w / vid_ar;
                (0.0, (h - th) * 0.5, w, th)
            }
        }
        AspectMode::Fit | AspectMode::Ratio16x9 | AspectMode::Ratio4x3 => {
            if vid_ar > scr_ar {
                let th = w / vid_ar;
                (0.0, (h - th) * 0.5, w, th)
            } else {
                let tw = h * vid_ar;
                ((w - tw) * 0.5, 0.0, tw, h)
            }
        }
    }
}

pub fn draw_ui<F>(
    gl: &glow::Context,
    r: &mut Renderer,
    batch: &mut Batch,
    state: &AppState,
    screen: (u32, u32),
    d: f32,
    top_ins: f32,
    bot_ins: f32,
    fetch_thumb: F,
) where
    F: FnMut(&str),
{
    let w = screen.0 as f32;
    let h = screen.1 as f32;
    let accent = Rgba::hex(holo::accent());
    let white = Rgba::hex(WHITE);
    let quiet = Rgba::hex(TEXT_QUIET);

    match state.screen {
        Screen::Browser => draw_browser(gl, r, batch, state, w, h, d, top_ins, bot_ins, accent, white, quiet, fetch_thumb),
        Screen::Player => draw_player_osd(gl, r, batch, state, w, h, d, top_ins, bot_ins, accent, white, quiet),
    }

    // Centered busy overlay while Vault Argon2id / encryption / restore runs
    if let Some(msg) = &state.vault_busy {
        batch.rect(Rect::new(0.0, 0.0, w, h), Rgba::hex(BLACK).with_alpha(0.62), 0.0);
        let em = 14.5 * d;
        let tw = r.measure(msg, em, w - 72.0 * d, Weight::Medium);
        let bw = (tw + 48.0 * d).max(200.0 * d);
        let bh = 62.0 * d;
        let bx = (w - bw) * 0.5;
        let by = (h - bh) * 0.5;
        batch.rect(Rect::new(bx, by, bw, bh), Rgba::hex(0x1B1B1B), 3.0 * d);
        batch.outline(Rect::new(bx, by, bw, bh), accent, 3.0 * d, 1.5 * d);
        r.text(gl, batch, msg, bx + (bw - tw) * 0.5, by + bh * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, white, Weight::Medium);
    }

    // Floating Holo toast (hidden in PiP)
    if !state.in_pip && let Some((msg, _)) = &state.toast {
        let em = 13.0 * d;
        let tw = r.measure(msg, em, w - 48.0 * d, Weight::Regular);
        let bw = tw + 28.0 * d;
        let bh = 36.0 * d;
        let bx = (w - bw) * 0.5;
        let by = h - bot_ins - 96.0 * d;
        batch.rect(Rect::new(bx, by, bw, bh), Rgba::hex(0x1B1B1B).with_alpha(0.95), 3.0 * d);
        batch.outline(Rect::new(bx, by, bw, bh), accent, 3.0 * d, 1.0 * d);
        r.text(gl, batch, msg, bx + 14.0 * d, by + bh * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, white, Weight::Regular);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_browser<F>(
    gl: &glow::Context,
    r: &mut Renderer,
    batch: &mut Batch,
    state: &AppState,
    w: f32,
    h: f32,
    d: f32,
    top_ins: f32,
    bot_ins: f32,
    accent: Rgba,
    white: Rgba,
    quiet: Rgba,
    mut fetch_thumb: F,
) where
    F: FnMut(&str),
{
    batch.rect(Rect::new(0.0, 0.0, w, h), Rgba::hex(BG_DARK), 0.0);
    let wide = w / d.max(0.5) >= 600.0;
    let nav_w = if wide { 190.0 * d } else { 0.0 };
    let header_h = 52.0 * d;
    let bottom_h = if wide { 0.0 } else { 54.0 * d };
    let content_x = nav_w;
    let content_w = w - nav_w;
    let content_top = top_ins + header_h;
    let content_bot = h - bot_ins - bottom_h;

    // 1. Scrollable content area first (header & bottom bar overdraw cleanly on top)
    match state.tab {
        BrowserTab::Local => {
            if !state.has_permission {
                let msg = "Tap to grant Storage access for local videos";
                let em = 14.5 * d;
                let tw = r.measure(msg, em, content_w - 40.0 * d, Weight::Regular);
                let bx = content_x + (content_w - tw - 32.0 * d) * 0.5;
                let by = content_top + 80.0 * d;
                batch.rect(Rect::new(bx, by, tw + 32.0 * d, 46.0 * d), Rgba::hex(CARD_BG), 3.0 * d);
                batch.outline(Rect::new(bx, by, tw + 32.0 * d, 46.0 * d), accent, 3.0 * d, 1.5 * d);
                r.text(gl, batch, msg, bx + 16.0 * d, by + 23.0 * d + r.ascent(em) * 0.5, em, tw + 4.0, white, Weight::Regular);
            } else {
                let chip_h = 40.0 * d;
                let list_top = content_top + chip_h + 6.0 * d;
                if state.show_playlists {
                    let row_h = 64.0 * d;
                    if let Some(pid) = &state.active_playlist_id {
                        if let Some(pl) = state.store.playlists.iter().find(|p| &p.id == pid) {
                            let play_card = Rect::new(content_x + 12.0 * d, list_top + 4.0 * d - state.scroll_y, content_w - 24.0 * d, 54.0 * d);
                            batch.rect(play_card, accent.with_alpha(0.16), 3.0 * d);
                            batch.outline(play_card, accent, 3.0 * d, 1.2 * d);
                            let lbl = format!("PLAY ALL  ({} videos)", pl.items.len());
                            let em = 13.0 * d;
                            let tw = r.measure(&lbl, em, play_card.w - 20.0 * d, Weight::Bold);
                            r.text(gl, batch, &lbl, play_card.x + (play_card.w - tw) * 0.5, play_card.y + play_card.h * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, accent, Weight::Bold);

                            if pl.items.is_empty() {
                                let msg = "Empty playlist — long-press any video in ALL or HLS to add";
                                let em_e = 13.0 * d;
                                let ew = r.measure(msg, em_e, content_w - 32.0 * d, Weight::Regular);
                                r.text(gl, batch, msg, content_x + (content_w - ew) * 0.5, list_top + 100.0 * d, em_e, content_w - 32.0 * d, quiet, Weight::Regular);
                            } else {
                                for (i, it) in pl.items.iter().enumerate() {
                                    let ry = list_top + (i + 1) as f32 * row_h - state.scroll_y;
                                    if ry + row_h < content_top || ry > content_bot { continue; }
                                    let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, row_h - 6.0 * d);
                                    batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                                    let num = format!("{}", i + 1);
                                    batch.rect(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 30.0 * d, 24.0 * d), accent.with_alpha(0.18), 2.0 * d);
                                    batch.outline(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 30.0 * d, 24.0 * d), accent, 2.0 * d, 1.0 * d);
                                    let nw = r.measure(&num, 11.0 * d, 28.0 * d, Weight::Bold);
                                    r.text(gl, batch, &num, card.x + 10.0 * d + (30.0 * d - nw) * 0.5, card.y + 32.0 * d, 11.0 * d, 28.0 * d, accent, Weight::Bold);
                                    r.text(gl, batch, &it.title, card.x + 50.0 * d, card.y + 25.0 * d, 14.5 * d, card.w - 86.0 * d, white, Weight::Medium);
                                    let sub = if it.is_url { "Stream / URL" } else { "Local Video" };
                                    r.text(gl, batch, sub, card.x + 50.0 * d, card.y + 44.0 * d, 11.0 * d, card.w - 86.0 * d, quiet, Weight::Regular);
                                    r.text(gl, batch, "×", card.x + card.w - 26.0 * d, card.y + card.h * 0.5 + r.ascent(18.0 * d) * 0.5, 18.0 * d, 24.0 * d, quiet, Weight::Light);
                                }
                            }
                        }
                    } else {
                        let add_card = Rect::new(content_x + 12.0 * d, list_top + 4.0 * d - state.scroll_y, content_w - 24.0 * d, 54.0 * d);
                        batch.rect(add_card, Rgba::hex(SURFACE_DARK), 3.0 * d);
                        batch.outline(add_card, accent, 3.0 * d, 1.2 * d);
                        let lbl = "+ NEW PLAYLIST";
                        let em = 13.0 * d;
                        let tw = r.measure(lbl, em, add_card.w - 20.0 * d, Weight::Bold);
                        r.text(gl, batch, lbl, add_card.x + (add_card.w - tw) * 0.5, add_card.y + add_card.h * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, accent, Weight::Bold);

                        if state.store.playlists.is_empty() {
                            let msg = "No playlists yet — create one or long-press any video";
                            let em_e = 13.0 * d;
                            let ew = r.measure(msg, em_e, content_w - 32.0 * d, Weight::Regular);
                            r.text(gl, batch, msg, content_x + (content_w - ew) * 0.5, list_top + 100.0 * d, em_e, content_w - 32.0 * d, quiet, Weight::Regular);
                        } else {
                            for (i, pl) in state.store.playlists.iter().enumerate() {
                                let ry = list_top + (i + 1) as f32 * row_h - state.scroll_y;
                                if ry + row_h < content_top || ry > content_bot { continue; }
                                let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, row_h - 6.0 * d);
                                batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                                batch.rect(Rect::new(card.x, card.y, 3.0 * d, card.h), accent, 0.0);
                                r.text(gl, batch, &pl.name, card.x + 14.0 * d, card.y + 25.0 * d, 15.0 * d, card.w - 132.0 * d, white, Weight::Medium);
                                let sub = format!("{} video{}", pl.items.len(), if pl.items.len() == 1 { "" } else { "s" });
                                r.text(gl, batch, &sub, card.x + 14.0 * d, card.y + 44.0 * d, 11.5 * d, card.w - 132.0 * d, quiet, Weight::Regular);
                                // PLAY pill
                                let pr = Rect::new(card.x + card.w - 102.0 * d, card.y + 15.0 * d, 56.0 * d, 28.0 * d);
                                batch.rect(pr, accent.with_alpha(0.18), 2.5 * d);
                                batch.outline(pr, accent, 2.5 * d, 1.0 * d);
                                let pem = 11.0 * d;
                                let pw = r.measure("PLAY", pem, pr.w, Weight::Bold);
                                r.text(gl, batch, "PLAY", pr.x + (pr.w - pw) * 0.5, pr.y + pr.h * 0.5 + r.ascent(pem) * 0.5 - 0.5 * d, pem, pw + 4.0, accent, Weight::Bold);
                                r.text(gl, batch, "×", card.x + card.w - 26.0 * d, card.y + card.h * 0.5 + r.ascent(18.0 * d) * 0.5, 18.0 * d, 24.0 * d, quiet, Weight::Light);
                            }
                        }
                    }
                } else {
                    let list = state.filtered_local_videos();
                    if list.is_empty() {
                        let msg = "No local videos found — tap REFRESH or open LAN / HLS";
                        let em = 13.5 * d;
                        let tw = r.measure(msg, em, content_w - 32.0 * d, Weight::Regular);
                        r.text(gl, batch, msg, content_x + (content_w - tw) * 0.5, list_top + 60.0 * d, em, content_w - 32.0 * d, quiet, Weight::Regular);
                    } else {
                    let gm = state.local_grid_metrics(content_w, d);
                    let cols = gm.cols;
                    let pad = gm.pad;
                    let gap = gm.gap;
                    let card_w = gm.card_w;
                    let thumb_h = gm.thumb_h;
                    let card_h = gm.card_h;
                    let pscale = state.pinch_visual_scale;

                    for (idx, v) in list.iter().enumerate() {
                        let col = idx % cols;
                        let row = idx / cols;
                        let base_cx = content_x + pad + col as f32 * (card_w + gap);
                        let base_cy = list_top + row as f32 * (card_h + gap) - state.scroll_y;
                        if base_cy + card_h < content_top || base_cy > content_bot {
                            continue;
                        }
                        let dw = card_w * pscale;
                        let dh = card_h * pscale;
                        let dth = thumb_h * pscale;
                        let cx = base_cx + (card_w - dw) * 0.5;
                        let cy = base_cy + (card_h - dh) * 0.5;

                        batch.rect(Rect::new(cx, cy, dw, dh), Rgba::hex(CARD_BG), 3.0 * d);
                        batch.outline(Rect::new(cx, cy, dw, dh), Rgba::hex(ROW_LINE), 3.0 * d, 1.0 * d);

                        // Thumbnail
                        let thumb_rect = Rect::new(cx, cy, dw, dth);
                        let key = if !v.path.is_empty() { &v.path } else { &v.content_uri };
                        if let Some(uv) = r.icon_uv(key) {
                            batch.image(thumb_rect, uv, 2.0 * d, 1.0);
                        } else {
                            batch.rect(thumb_rect, Rgba::hex(0x0B141A), 2.0 * d);
                            let tri = if cols >= 4 { 7.5 * d } else if cols == 3 { 9.0 * d } else { 11.0 * d };
                            draw_play_triangle(batch, cx + dw * 0.5, cy + dth * 0.5, tri, accent.with_alpha(0.75));
                            fetch_thumb(key);
                        }

                        // Duration pill (bottom-right of thumbnail)
                        if v.duration_ms > 0 {
                            let dur = format_time(v.duration_ms);
                            let em_d = if cols >= 4 { 8.5 * d } else if cols == 3 { 9.5 * d } else { 10.5 * d };
                            let hpad = if cols >= 4 { 3.5 * d } else { 5.0 * d };
                            let dw_t = r.measure(&dur, em_d, dw - 8.0 * d, Weight::Medium);
                            let pw = dw_t + hpad * 2.0;
                            let ph = if cols >= 4 { 14.0 * d } else if cols == 3 { 16.0 * d } else { 18.0 * d };
                            let inset = if cols >= 4 { 3.0 * d } else { 5.0 * d };
                            let px = cx + dw - pw - inset;
                            let py = cy + dth - ph - inset;
                            batch.rect(Rect::new(px, py, pw, ph), Rgba::hex(BLACK).with_alpha(0.78), 2.0 * d);
                            r.text(gl, batch, &dur, px + hpad, py + ph * 0.5 + r.ascent(em_d) * 0.5 - 0.5 * d, em_d, dw_t + 2.0, white, Weight::Medium);
                        }

                        // Resolution tag (top-left of thumbnail; keep ultra-dense 4+/row thumbnails uncluttered)
                        if cols <= 3 {
                            let res = v.resolution_tag();
                            if !res.is_empty() {
                                let em_r = if cols == 3 { 8.5 * d } else { 9.5 * d };
                                let rw = r.measure(&res, em_r, 48.0 * d, Weight::Bold);
                                let pw = rw + (if cols == 3 { 6.0 * d } else { 8.0 * d });
                                let ph = if cols == 3 { 14.0 * d } else { 16.0 * d };
                                let inset = if cols == 3 { 4.0 * d } else { 5.0 * d };
                                batch.rect(Rect::new(cx + inset, cy + inset, pw, ph), accent.with_alpha(0.88), 2.0 * d);
                                r.text(
                                    gl,
                                    batch,
                                    &res,
                                    cx + inset + (pw - rw) * 0.5,
                                    cy + inset + ph * 0.5 + r.ascent(em_r) * 0.5 - 0.5 * d,
                                    em_r,
                                    rw + 2.0,
                                    Rgba::hex(BLACK),
                                    Weight::Bold,
                                );
                            }
                        }

                        // Holo Blue resume progress bar along thumbnail bottom
                        if let Some(frac) = state.store.resume_fraction(key) {
                            let bh = if cols >= 4 { 2.5 * d } else { 3.0 * d };
                            batch.rect(Rect::new(cx, cy + dth - bh, dw, bh), Rgba::hex(0x222222), 0.0);
                            batch.rect(Rect::new(cx, cy + dth - bh, dw * frac, bh), accent, 0.0);
                        }

                        // Title & metadata adapted per column density
                        if cols == 1 {
                            let em_t = 15.0 * d;
                            r.text(gl, batch, &v.title, cx + 10.0 * d, cy + dth + 23.0 * d, em_t, dw - 20.0 * d, white, Weight::Medium);
                            let sub = format!("{} · {}", v.folder, format_size(v.size_bytes));
                            let em_s = 11.5 * d;
                            r.text(gl, batch, &sub, cx + 10.0 * d, cy + dth + 43.0 * d, em_s, dw - 20.0 * d, quiet, Weight::Regular);
                        } else if cols == 2 {
                            let em_t = 13.0 * d;
                            r.text(gl, batch, &v.title, cx + 8.0 * d, cy + dth + 21.0 * d, em_t, dw - 16.0 * d, white, Weight::Regular);
                            let sub = format!("{} · {}", v.folder, format_size(v.size_bytes));
                            let em_s = 10.5 * d;
                            r.text(gl, batch, &sub, cx + 8.0 * d, cy + dth + 40.0 * d, em_s, dw - 16.0 * d, quiet, Weight::Regular);
                        } else if cols == 3 {
                            let em_t = 11.5 * d;
                            r.text(gl, batch, &v.title, cx + 6.0 * d, cy + dth + 17.0 * d, em_t, dw - 12.0 * d, white, Weight::Regular);
                            let sub = format_size(v.size_bytes);
                            let em_s = 9.5 * d;
                            r.text(gl, batch, &sub, cx + 6.0 * d, cy + dth + 32.0 * d, em_s, dw - 12.0 * d, quiet, Weight::Regular);
                        } else {
                            let em_t = 10.5 * d;
                            r.text(
                                gl,
                                batch,
                                &v.title,
                                cx + 5.0 * d,
                                cy + dth + (dh - dth) * 0.5 + r.ascent(em_t) * 0.5 - 1.0 * d,
                                em_t,
                                dw - 10.0 * d,
                                white,
                                Weight::Regular,
                            );
                        }
                    }
                    }
                }

                // Folder & Playlists filter chips bar (drawn over scrolled grid)
                batch.rect(Rect::new(content_x, content_top, content_w, chip_h), Rgba::hex(BG_DARK), 0.0);
                let mut cx = content_x + 12.0 * d;
                let cy = content_top + 6.0 * d;
                let ch = 28.0 * d;
                let all_sel = !state.show_playlists && state.local_folder_filter.is_none();
                draw_chip(gl, r, batch, cx, cy, 56.0 * d, ch, "ALL", all_sel, accent, white, quiet, d);
                cx += 64.0 * d;
                let pl_lbl = if state.store.playlists.is_empty() {
                    "PLAYLISTS".to_string()
                } else {
                    format!("LISTS ({})", state.store.playlists.len())
                };
                draw_chip(gl, r, batch, cx, cy, 88.0 * d, ch, &pl_lbl, state.show_playlists, accent, white, quiet, d);
                cx += 96.0 * d;
                for f in state.local_folders() {
                    let cw = (f.chars().count().min(14) as f32 * 8.5 + 24.0) * d;
                    if cx + cw > w - 8.0 * d {
                        break;
                    }
                    let sel = !state.show_playlists && state.local_folder_filter.as_deref() == Some(f.as_str());
                    draw_chip(gl, r, batch, cx, cy, cw, ch, &f, sel, accent, white, quiet, d);
                    cx += cw + 8.0 * d;
                }
            }
        }
        BrowserTab::Vault => {
            if !state.vault_has_all_files {
                let cy = content_top + 110.0 * d;
                draw_lock_icon(batch, content_x + content_w * 0.5 - 22.0 * d, cy - 52.0 * d, 44.0 * d, accent);
                let h1 = "Allow All Files Access";
                let h2 = "Needed to share .HoloVault with Holo Files & Gallery";
                let em1 = 17.0 * d;
                let em2 = 12.5 * d;
                let w1 = r.measure(h1, em1, content_w - 32.0 * d, Weight::Medium);
                let w2 = r.measure(h2, em2, content_w - 32.0 * d, Weight::Regular);
                r.text(gl, batch, h1, content_x + (content_w - w1) * 0.5, cy + 16.0 * d, em1, content_w - 32.0 * d, white, Weight::Medium);
                r.text(gl, batch, h2, content_x + (content_w - w2) * 0.5, cy + 40.0 * d, em2, content_w - 32.0 * d, quiet, Weight::Regular);
                let btn_w = 210.0 * d;
                let btn = Rect::new(content_x + (content_w - btn_w) * 0.5, cy + 64.0 * d, btn_w, 42.0 * d);
                batch.rect(btn, accent.with_alpha(0.18), 3.0 * d);
                batch.outline(btn, accent, 3.0 * d, 1.4 * d);
                let bl = "OPEN SETTINGS";
                let bem = 13.0 * d;
                let bw = r.measure(bl, bem, btn.w, Weight::Bold);
                r.text(gl, batch, bl, btn.x + (btn.w - bw) * 0.5, btn.y + btn.h * 0.5 + r.ascent(bem) * 0.5 - 0.5 * d, bem, bw + 4.0, accent, Weight::Bold);
            } else if !state.vault_unlocked {
                let cy = content_top + 110.0 * d;
                draw_lock_icon(batch, content_x + content_w * 0.5 - 22.0 * d, cy - 52.0 * d, 44.0 * d, accent);
                let h1 = if state.vault_exists { "Private Vault is locked" } else { "Create Private Vault" };
                let h2 = "Shared encrypted vault across Holo Files, Gallery & Video";
                let em1 = 17.5 * d;
                let em2 = 12.5 * d;
                let w1 = r.measure(h1, em1, content_w - 32.0 * d, Weight::Medium);
                let w2 = r.measure(h2, em2, content_w - 32.0 * d, Weight::Regular);
                r.text(gl, batch, h1, content_x + (content_w - w1) * 0.5, cy + 16.0 * d, em1, content_w - 32.0 * d, white, Weight::Medium);
                r.text(gl, batch, h2, content_x + (content_w - w2) * 0.5, cy + 40.0 * d, em2, content_w - 32.0 * d, quiet, Weight::Regular);
                let btn_w = 220.0 * d;
                let btn = Rect::new(content_x + (content_w - btn_w) * 0.5, cy + 66.0 * d, btn_w, 44.0 * d);
                batch.rect(btn, accent.with_alpha(0.18), 3.0 * d);
                batch.outline(btn, accent, 3.0 * d, 1.4 * d);
                let bl = if state.vault_exists { "UNLOCK PRIVATE VAULT" } else { "SET UP PRIVATE VAULT" };
                let bem = 13.0 * d;
                let bw = r.measure(bl, bem, btn.w, Weight::Bold);
                r.text(gl, batch, bl, btn.x + (btn.w - bw) * 0.5, btn.y + btn.h * 0.5 + r.ascent(bem) * 0.5 - 0.5 * d, bem, bw + 4.0, accent, Weight::Bold);
                let tip = "Tip: Long-press any Local video to lock it in Private Vault";
                let em3 = 11.5 * d;
                let w3 = r.measure(tip, em3, content_w - 32.0 * d, Weight::Regular);
                r.text(gl, batch, tip, content_x + (content_w - w3) * 0.5, cy + 138.0 * d, em3, content_w - 32.0 * d, quiet, Weight::Regular);
            } else if state.vault_videos.is_empty() {
                let cy = content_top + 110.0 * d;
                draw_lock_icon(batch, content_x + content_w * 0.5 - 22.0 * d, cy - 52.0 * d, 44.0 * d, accent);
                for (i, msg) in [
                    "No encrypted videos in Private Vault",
                    "Long-press any video in LOCAL to lock it here",
                    "Videos locked in Holo Files & Gallery also appear here",
                ]
                .iter()
                .enumerate()
                {
                    let em = if i == 0 { 16.0 * d } else { 12.5 * d };
                    let col = if i == 0 { white } else { quiet };
                    let tw = r.measure(msg, em, content_w - 32.0 * d, Weight::Regular);
                    r.text(gl, batch, msg, content_x + (content_w - tw) * 0.5, cy + 16.0 * d + i as f32 * 26.0 * d, em, content_w - 32.0 * d, col, Weight::Regular);
                }
            } else {
                let list_top = content_top + 36.0 * d;
                let gm = state.local_grid_metrics(content_w, d);
                let cols = gm.cols;
                let pad = gm.pad;
                let gap = gm.gap;
                let card_w = gm.card_w;
                let thumb_h = gm.thumb_h;
                let card_h = gm.card_h;
                let pscale = state.pinch_visual_scale;

                for (idx, v) in state.vault_videos.iter().enumerate() {
                    let col = idx % cols;
                    let row = idx / cols;
                    let base_cx = content_x + pad + col as f32 * (card_w + gap);
                    let base_cy = list_top + row as f32 * (card_h + gap) - state.scroll_y;
                    if base_cy + card_h < content_top || base_cy > content_bot {
                        continue;
                    }
                    let dw = card_w * pscale;
                    let dh = card_h * pscale;
                    let dth = thumb_h * pscale;
                    let cx = base_cx + (card_w - dw) * 0.5;
                    let cy = base_cy + (card_h - dh) * 0.5;

                    batch.rect(Rect::new(cx, cy, dw, dh), Rgba::hex(CARD_BG), 3.0 * d);
                    batch.outline(Rect::new(cx, cy, dw, dh), accent.with_alpha(0.32), 3.0 * d, 1.0 * d);

                    let thumb_rect = Rect::new(cx, cy, dw, dth);
                    if let Some(uv) = r.icon_uv(&v.path) {
                        batch.image(thumb_rect, uv, 2.0 * d, 1.0);
                    } else {
                        batch.rect(thumb_rect, Rgba::hex(0x0B141A), 2.0 * d);
                        let tri = if cols >= 4 { 7.5 * d } else if cols == 3 { 9.0 * d } else { 11.0 * d };
                        draw_play_triangle(batch, cx + dw * 0.5, cy + dth * 0.5, tri, accent.with_alpha(0.8));
                        fetch_thumb(&v.path);
                    }

                    // Duration pill (bottom-right)
                    if v.duration_ms > 0 {
                        let dur = format_time(v.duration_ms);
                        let em_d = if cols >= 4 { 8.5 * d } else if cols == 3 { 9.5 * d } else { 10.5 * d };
                        let hpad = if cols >= 4 { 3.5 * d } else { 5.0 * d };
                        let dw_t = r.measure(&dur, em_d, dw - 8.0 * d, Weight::Medium);
                        let pw = dw_t + hpad * 2.0;
                        let ph = if cols >= 4 { 14.0 * d } else if cols == 3 { 16.0 * d } else { 18.0 * d };
                        let inset = if cols >= 4 { 3.0 * d } else { 5.0 * d };
                        let px = cx + dw - pw - inset;
                        let py = cy + dth - ph - inset;
                        batch.rect(Rect::new(px, py, pw, ph), Rgba::hex(BLACK).with_alpha(0.78), 2.0 * d);
                        r.text(gl, batch, &dur, px + hpad, py + ph * 0.5 + r.ascent(em_d) * 0.5 - 0.5 * d, em_d, dw_t + 2.0, white, Weight::Medium);
                    }

                    // Resolution or VAULT badge (top-left)
                    if cols <= 3 {
                        let res = v.resolution_tag();
                        let tag = if res.is_empty() { "VAULT" } else { res.as_str() };
                        let em_r = if cols == 3 { 8.5 * d } else { 9.5 * d };
                        let rw = r.measure(tag, em_r, 56.0 * d, Weight::Bold);
                        let pw = rw + (if cols == 3 { 6.0 * d } else { 8.0 * d });
                        let ph = if cols == 3 { 14.0 * d } else { 16.0 * d };
                        let inset = if cols == 3 { 4.0 * d } else { 5.0 * d };
                        batch.rect(Rect::new(cx + inset, cy + inset, pw, ph), accent.with_alpha(0.88), 2.0 * d);
                        r.text(gl, batch, tag, cx + inset + (pw - rw) * 0.5, cy + inset + ph * 0.5 + r.ascent(em_r) * 0.5 - 0.5 * d, em_r, rw + 2.0, Rgba::hex(BLACK), Weight::Bold);
                    }

                    // Metadata + ⋮ action dots on right
                    let meta_right = if cols <= 2 { 28.0 * d } else { 18.0 * d };
                    if cols == 1 {
                        r.text(gl, batch, &v.title, cx + 10.0 * d, cy + dth + 23.0 * d, 15.0 * d, dw - meta_right - 14.0 * d, white, Weight::Medium);
                        let sub = format!("Encrypted · {}", format_size(v.size_bytes));
                        r.text(gl, batch, &sub, cx + 10.0 * d, cy + dth + 43.0 * d, 11.5 * d, dw - meta_right - 14.0 * d, quiet, Weight::Regular);
                    } else if cols == 2 {
                        r.text(gl, batch, &v.title, cx + 8.0 * d, cy + dth + 21.0 * d, 13.0 * d, dw - meta_right - 10.0 * d, white, Weight::Regular);
                        let sub = format!("Encrypted · {}", format_size(v.size_bytes));
                        r.text(gl, batch, &sub, cx + 8.0 * d, cy + dth + 40.0 * d, 10.5 * d, dw - meta_right - 10.0 * d, quiet, Weight::Regular);
                    } else if cols == 3 {
                        r.text(gl, batch, &v.title, cx + 6.0 * d, cy + dth + 17.0 * d, 11.5 * d, dw - meta_right - 6.0 * d, white, Weight::Regular);
                        r.text(gl, batch, &format_size(v.size_bytes), cx + 6.0 * d, cy + dth + 32.0 * d, 9.5 * d, dw - meta_right - 6.0 * d, quiet, Weight::Regular);
                    } else {
                        let em_t = 10.5 * d;
                        r.text(gl, batch, &v.title, cx + 5.0 * d, cy + dth + (dh - dth) * 0.5 + r.ascent(em_t) * 0.5 - 1.0 * d, em_t, dw - 10.0 * d, white, Weight::Regular);
                    }
                    if cols <= 3 {
                        let mx = cx + dw - 14.0 * d;
                        let my = cy + dth + (dh - dth) * 0.5;
                        for dy in [-5.0, 0.0, 5.0] {
                            batch.circle(mx, my + dy * d, 1.5 * d, quiet);
                        }
                    }
                }

                // Subtle encrypted banner strip at top of vault grid
                batch.rect(Rect::new(content_x, content_top, content_w, 34.0 * d), Rgba::hex(BG_DARK), 0.0);
                let summary = format!("{} encrypted · Tap ⋮ or long-press to Restore / Delete", state.vault_videos.len());
                r.text(gl, batch, &summary, content_x + 14.0 * d, content_top + 22.0 * d, 11.5 * d, content_w - 28.0 * d, quiet, Weight::Regular);
            }
        }
        BrowserTab::Lan => {
            let list_top = content_top + 8.0 * d;
            let row_h = 64.0 * d;
            if state.smb_active_server.is_none() {
                for (i, srv) in state.store.smb_servers.iter().enumerate() {
                    let ry = list_top + i as f32 * row_h - state.scroll_y;
                    if ry + row_h < content_top || ry > content_bot { continue; }
                    let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, row_h - 6.0 * d);
                    batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                    batch.rect(Rect::new(card.x, card.y, 3.0 * d, card.h), accent, 0.0);
                    let em_t = 15.0 * d;
                    r.text(gl, batch, &srv.name, card.x + 14.0 * d, card.y + 24.0 * d, em_t, card.w - 64.0 * d, white, Weight::Medium);
                    let sub = format!("smb://{}:{}/{}", srv.host, srv.port, srv.share);
                    let em_s = 11.5 * d;
                    r.text(gl, batch, &sub, card.x + 14.0 * d, card.y + 44.0 * d, em_s, card.w - 64.0 * d, quiet, Weight::Regular);
                    r.text(gl, batch, "×", card.x + card.w - 26.0 * d, card.y + card.h * 0.5 + r.ascent(18.0 * d) * 0.5, 18.0 * d, 24.0 * d, quiet, Weight::Light);
                }
                let add_y = list_top + state.store.smb_servers.len() as f32 * row_h - state.scroll_y;
                let card = Rect::new(content_x + 12.0 * d, add_y + 4.0 * d, content_w - 24.0 * d, 54.0 * d);
                batch.rect(card, Rgba::hex(SURFACE_DARK), 3.0 * d);
                batch.outline(card, accent, 3.0 * d, 1.2 * d);
                let lbl = "+ ADD LAN / SMB SERVER";
                let em = 13.0 * d;
                let tw = r.measure(lbl, em, card.w - 20.0 * d, Weight::Bold);
                r.text(gl, batch, lbl, card.x + (card.w - tw) * 0.5, card.y + card.h * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, accent, Weight::Bold);
            } else if state.smb_loading {
                let msg = "Connecting to SMB share...";
                let em = 14.0 * d;
                let tw = r.measure(msg, em, content_w - 32.0 * d, Weight::Regular);
                r.text(gl, batch, msg, content_x + (content_w - tw) * 0.5, list_top + 60.0 * d, em, content_w - 32.0 * d, accent, Weight::Regular);
            } else if state.smb_entries.is_empty() {
                let msg = "No videos or folders in this directory";
                let em = 13.5 * d;
                let tw = r.measure(msg, em, content_w - 32.0 * d, Weight::Regular);
                r.text(gl, batch, msg, content_x + (content_w - tw) * 0.5, list_top + 60.0 * d, em, content_w - 32.0 * d, quiet, Weight::Regular);
            } else {
                for (i, it) in state.smb_entries.iter().enumerate() {
                    let ry = list_top + i as f32 * row_h - state.scroll_y;
                    if ry + row_h < content_top || ry > content_bot { continue; }
                    let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, row_h - 6.0 * d);
                    batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                    let badge = if it.is_dir { "DIR" } else if it.is_subtitle { "SUB" } else { "VID" };
                    let bcol = if it.is_dir { Rgba::hex(0xFFBB33) } else if it.is_subtitle { Rgba::hex(0x99CC00) } else { accent };
                    batch.rect(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 36.0 * d, 24.0 * d), bcol.with_alpha(0.18), 2.0 * d);
                    batch.outline(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 36.0 * d, 24.0 * d), bcol, 2.0 * d, 1.0 * d);
                    let em_b = 10.0 * d;
                    let bw = r.measure(badge, em_b, 34.0 * d, Weight::Bold);
                    r.text(gl, batch, badge, card.x + 10.0 * d + (36.0 * d - bw) * 0.5, card.y + 32.0 * d, em_b, 34.0 * d, bcol, Weight::Bold);

                    r.text(gl, batch, &it.title, card.x + 56.0 * d, card.y + 25.0 * d, 14.5 * d, card.w - 68.0 * d, white, Weight::Regular);
                    let sub = if it.is_dir { "Folder".into() } else { format_size(it.size_bytes) };
                    r.text(gl, batch, &sub, card.x + 56.0 * d, card.y + 45.0 * d, 11.5 * d, card.w - 68.0 * d, quiet, Weight::Regular);
                }
            }
        }
        BrowserTab::Network => {
            let list_top = content_top + 8.0 * d;
            let row_h = 64.0 * d;
            let add_card = Rect::new(content_x + 12.0 * d, list_top + 4.0 * d - state.scroll_y, content_w - 24.0 * d, 54.0 * d);
            batch.rect(add_card, Rgba::hex(SURFACE_DARK), 3.0 * d);
            batch.outline(add_card, accent, 3.0 * d, 1.2 * d);
            let lbl = "+ OPEN HLS (.M3U8) OR VIDEO URL";
            let em = 13.0 * d;
            let tw = r.measure(lbl, em, add_card.w - 20.0 * d, Weight::Bold);
            r.text(gl, batch, lbl, add_card.x + (add_card.w - tw) * 0.5, add_card.y + add_card.h * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, accent, Weight::Bold);

            for (i, st) in state.store.streams.iter().enumerate() {
                let ry = list_top + (i + 1) as f32 * row_h - state.scroll_y;
                if ry + row_h < content_top || ry > content_bot { continue; }
                let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, row_h - 6.0 * d);
                batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                let is_hls = st.url.to_ascii_lowercase().contains(".m3u8");
                let tag = if is_hls { "HLS" } else { "NET" };
                batch.rect(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 36.0 * d, 24.0 * d), accent.with_alpha(0.18), 2.0 * d);
                batch.outline(Rect::new(card.x + 10.0 * d, card.y + 16.0 * d, 36.0 * d, 24.0 * d), accent, 2.0 * d, 1.0 * d);
                let em_b = 10.0 * d;
                let bw = r.measure(tag, em_b, 34.0 * d, Weight::Bold);
                r.text(gl, batch, tag, card.x + 10.0 * d + (36.0 * d - bw) * 0.5, card.y + 32.0 * d, em_b, 34.0 * d, accent, Weight::Bold);
                r.text(gl, batch, &st.title, card.x + 56.0 * d, card.y + 25.0 * d, 14.5 * d, card.w - 92.0 * d, white, Weight::Medium);
                r.text(gl, batch, &st.url, card.x + 56.0 * d, card.y + 45.0 * d, 11.0 * d, card.w - 92.0 * d, quiet, Weight::Regular);
                r.text(gl, batch, "×", card.x + card.w - 26.0 * d, card.y + card.h * 0.5 + r.ascent(18.0 * d) * 0.5, 18.0 * d, 24.0 * d, quiet, Weight::Light);
            }
        }
        BrowserTab::Settings => {
            let list_top = content_top + 8.0 * d;
            let mut ry = list_top - state.scroll_y;
            for row in state.settings_rows() {
                match row {
                    SettingRow::Header(hdr) => {
                        let rh = 34.0 * d;
                        if ry + rh >= content_top && ry <= content_bot {
                            let em = 11.0 * d;
                            r.text(gl, batch, hdr, content_x + 16.0 * d, ry + 22.0 * d, em, content_w - 32.0 * d, accent, Weight::Bold);
                            batch.rect(Rect::new(content_x + 16.0 * d, ry + rh - 1.5 * d, content_w - 32.0 * d, 1.5 * d), accent.with_alpha(0.55), 0.0);
                        }
                        ry += rh;
                    }
                    SettingRow::Item { id, title, subtitle, value, active } => {
                        let rh = 60.0 * d;
                        if ry + rh >= content_top && ry <= content_bot {
                            let card = Rect::new(content_x + 12.0 * d, ry + 3.0 * d, content_w - 24.0 * d, rh - 6.0 * d);
                            batch.rect(card, Rgba::hex(CARD_BG), 3.0 * d);
                            batch.rect(Rect::new(card.x, card.y + card.h - 1.0 * d, card.w, 1.0 * d), Rgba::hex(ROW_LINE), 0.0);

                            // Value pill on right
                            let em_v = 11.0 * d;
                            let vw = r.measure(&value, em_v, 110.0 * d, Weight::Bold);
                            let pw = (vw + 18.0 * d).max(52.0 * d);
                            let ph = 26.0 * d;
                            let px = card.x + card.w - pw - 10.0 * d;
                            let py = card.y + (card.h - ph) * 0.5;
                            let pill_col = if active { accent } else { quiet };
                            batch.rect(Rect::new(px, py, pw, ph), pill_col.with_alpha(if active { 0.18 } else { 0.10 }), 3.0 * d);
                            batch.outline(Rect::new(px, py, pw, ph), pill_col.with_alpha(if active { 0.9 } else { 0.45 }), 3.0 * d, 1.0 * d);
                            r.text(gl, batch, &value, px + (pw - vw) * 0.5, py + ph * 0.5 + r.ascent(em_v) * 0.5 - 0.5 * d, em_v, vw + 4.0, pill_col, Weight::Bold);

                            let text_max = (px - card.x - 22.0 * d).max(60.0 * d);
                            r.text(gl, batch, title, card.x + 12.0 * d, card.y + 23.0 * d, 14.5 * d, text_max, white, Weight::Medium);
                            let sub_txt = if id == "updates" && !state.update_status.is_empty() {
                                state.update_status.as_str()
                            } else {
                                subtitle
                            };
                            r.text(gl, batch, sub_txt, card.x + 12.0 * d, card.y + 42.0 * d, 11.0 * d, text_max, quiet, Weight::Regular);
                        }
                        ry += rh;
                    }
                }
            }
        }
    }

    // Subtle Holo Blue right-edge scrollbar indicator when scrollable
    let max_s = state.max_scroll_y(w, h, d, top_ins, bot_ins);
    if max_s > 2.0 {
        let track_top = content_top + 6.0 * d;
        let track_h = (content_bot - track_top - 6.0 * d).max(24.0 * d);
        let frac = (state.scroll_y / max_s).clamp(0.0, 1.0);
        let thumb_h = (track_h * (track_h / (track_h + max_s))).clamp(28.0 * d, track_h * 0.5);
        let thumb_y = track_top + frac * (track_h - thumb_h);
        let alpha = if state.is_scroll_animating(w, h, d, top_ins, bot_ins) { 0.78 } else { 0.25 };
        batch.rect(Rect::new(w - 4.0 * d, thumb_y, 2.5 * d, thumb_h), accent.with_alpha(alpha), 1.5 * d);
    }

    // 2. Top Holo Action Bar
    batch.rect(Rect::new(0.0, 0.0, w, top_ins + header_h), Rgba::hex(BAR_BG), 0.0);
    batch.rect(Rect::new(0.0, top_ins + header_h - 2.0 * d, w, 2.0 * d), accent, 0.0);
    let title = match state.tab {
        BrowserTab::Local => {
            if state.show_playlists {
                if let Some(pid) = &state.active_playlist_id
                    && let Some(pl) = state.store.playlists.iter().find(|p| &p.id == pid)
                {
                    format!("‹  {}", pl.name)
                } else {
                    "Playlists".to_string()
                }
            } else {
                "Holo Video".to_string()
            }
        }
        BrowserTab::Vault => "Private Vault".to_string(),
        BrowserTab::Lan => match &state.smb_active_server {
            Some(srv) => format!("‹  {} {}", srv.name, state.smb_path),
            None => "LAN / SMB".to_string(),
        },
        BrowserTab::Network => "HLS & Streams".to_string(),
        BrowserTab::Settings => "Settings".to_string(),
    };
    let em_h = 19.0 * d;
    r.text(gl, batch, &title, content_x + 16.0 * d, top_ins + header_h * 0.5 + r.ascent(em_h) * 0.5 - 1.0 * d, em_h, content_w - 150.0 * d, white, Weight::Light);

    if state.tab == BrowserTab::Vault && state.vault_unlocked {
        let em_a = 11.5 * d;
        let lw = r.measure("LOCK", em_a, 60.0 * d, Weight::Bold);
        let lock_rc = Rect::new(w - 72.0 * d, top_ins + 10.0 * d, 58.0 * d, 32.0 * d);
        batch.rect(lock_rc, accent.with_alpha(0.18), 2.0 * d);
        batch.outline(lock_rc, accent, 2.0 * d, 1.0 * d);
        r.text(gl, batch, "LOCK", lock_rc.x + (lock_rc.w - lw) * 0.5, lock_rc.y + lock_rc.h * 0.5 + r.ascent(em_a) * 0.5 - 0.5 * d, em_a, lw + 4.0, accent, Weight::Bold);

        let pw = r.measure("PWD", em_a, 54.0 * d, Weight::Bold);
        r.text(gl, batch, "PWD", lock_rc.x - pw - 16.0 * d, top_ins + header_h * 0.5 + r.ascent(em_a) * 0.5, em_a, pw + 4.0, quiet, Weight::Bold);
    } else {
        let act_lbl = match state.tab {
            BrowserTab::Local => {
                if state.show_playlists {
                    if state.active_playlist_id.is_some() { "PLAY ALL" } else { "+ NEW" }
                } else {
                    "REFRESH"
                }
            }
            BrowserTab::Vault => "UNLOCK",
            BrowserTab::Lan => "+ SERVER",
            BrowserTab::Network => "+ URL",
            BrowserTab::Settings => "RESET",
        };
        let em_a = 11.5 * d;
        let aw = r.measure(act_lbl, em_a, 100.0 * d, Weight::Bold);
        r.text(gl, batch, act_lbl, w - aw - 16.0 * d, top_ins + header_h * 0.5 + r.ascent(em_a) * 0.5, em_a, aw + 4.0, accent, Weight::Bold);
    }

    // 3. Responsive Navigation: Left Sidebar (unfolded/wide) OR Bottom Holo Bar (portrait)
    let tabs = [
        (BrowserTab::Local, "LOCAL"),
        (BrowserTab::Vault, "VAULT"),
        (BrowserTab::Lan, "LAN"),
        (BrowserTab::Network, "HLS"),
        (BrowserTab::Settings, "SETTINGS"),
    ];
    if wide {
        batch.rect(Rect::new(0.0, top_ins + header_h, nav_w, h - top_ins - header_h), Rgba::hex(0x090909), 0.0);
        batch.rect(Rect::new(nav_w - 1.0 * d, top_ins + header_h, 1.0 * d, h), Rgba::hex(DIVIDER), 0.0);
        for (i, (t, lbl)) in tabs.iter().enumerate() {
            let ty = top_ins + header_h + 12.0 * d + i as f32 * 48.0 * d;
            let active = state.tab == *t;
            if active {
                batch.rect(Rect::new(0.0, ty, 3.0 * d, 40.0 * d), accent, 0.0);
                batch.rect(Rect::new(3.0 * d, ty, nav_w - 4.0 * d, 40.0 * d), accent.with_alpha(0.14), 0.0);
            }
            let em = 13.0 * d;
            r.text(gl, batch, lbl, 18.0 * d, ty + 20.0 * d + r.ascent(em) * 0.5, em, nav_w - 28.0 * d, if active { accent } else { quiet }, Weight::Bold);
        }
    } else {
        let by = h - bot_ins - bottom_h;
        batch.rect(Rect::new(0.0, by, w, bottom_h + bot_ins), Rgba::hex(BAR_BG), 0.0);
        batch.rect(Rect::new(0.0, by, w, 1.0 * d), Rgba::hex(DIVIDER), 0.0);
        let sw = w / 5.0;
        for (i, (t, lbl)) in tabs.iter().enumerate() {
            let active = state.tab == *t;
            let tx = i as f32 * sw;
            if active {
                batch.rect(Rect::new(tx + 6.0 * d, by, sw - 12.0 * d, 2.5 * d), accent, 0.0);
            }
            let em = 10.8 * d;
            let tw = r.measure(lbl, em, sw - 6.0 * d, Weight::Bold);
            r.text(gl, batch, lbl, tx + (sw - tw) * 0.5, by + bottom_h * 0.5 + r.ascent(em) * 0.5, em, sw - 6.0 * d, if active { accent } else { quiet }, Weight::Bold);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_player_osd(
    gl: &glow::Context,
    r: &mut Renderer,
    batch: &mut Batch,
    state: &AppState,
    w: f32,
    h: f32,
    d: f32,
    top_ins: f32,
    bot_ins: f32,
    accent: Rgba,
    white: Rgba,
    quiet: Rgba,
) {
    // In Picture-in-Picture mode, draw ZERO OSD chrome (pure crisp video + ASS subtitles!)
    if state.in_pip {
        return;
    }

    // Buffering pill
    if state.is_buffering {
        let msg = "BUFFERING...";
        let em = 12.5 * d;
        let tw = r.measure(msg, em, 160.0 * d, Weight::Bold);
        let bw = tw + 24.0 * d;
        let bh = 32.0 * d;
        let bx = (w - bw) * 0.5;
        let by = h * 0.5 - 70.0 * d;
        batch.rect(Rect::new(bx, by, bw, bh), Rgba::hex(BLACK).with_alpha(0.75), 3.0 * d);
        batch.outline(Rect::new(bx, by, bw, bh), accent, 3.0 * d, 1.0 * d);
        r.text(gl, batch, msg, bx + 12.0 * d, by + bh * 0.5 + r.ascent(em) * 0.5, em, tw + 4.0, accent, Weight::Bold);
    }

    // Floating VLC gesture HUD pill (Brightness / Volume / Seek delta / 2x speed)
    if let Some(lbl) = state.hud_label() {
        let em = 15.0 * d;
        let tw = r.measure(&lbl, em, w - 60.0 * d, Weight::Bold);
        let bw = tw + 32.0 * d;
        let bh = 42.0 * d;
        let bx = (w - bw) * 0.5;
        let by = top_ins + 76.0 * d;
        batch.rect(Rect::new(bx, by, bw, bh), Rgba::hex(BLACK).with_alpha(0.82), 4.0 * d);
        batch.outline(Rect::new(bx, by, bw, bh), accent, 4.0 * d, 1.2 * d);
        r.text(gl, batch, &lbl, bx + 16.0 * d, by + bh * 0.5 + r.ascent(em) * 0.5 - 0.5 * d, em, tw + 4.0, white, Weight::Bold);
    }

    if state.locked {
        if state.osd_visible {
            let box_r = Rect::new(14.0 * d, top_ins + 12.0 * d, 46.0 * d, 46.0 * d);
            batch.rect(box_r, Rgba::hex(BLACK).with_alpha(0.75), 4.0 * d);
            batch.outline(box_r, accent, 4.0 * d, 1.5 * d);
            let lbl = "LOCK";
            let em = 10.5 * d;
            let tw = r.measure(lbl, em, 40.0 * d, Weight::Bold);
            r.text(gl, batch, lbl, box_r.x + (box_r.w - tw) * 0.5, box_r.y + 27.0 * d, em, 40.0 * d, accent, Weight::Bold);
        }
        return;
    }

    if state.osd_visible && state.drawer.is_none() {
        // Top translucent Holo bar
        let top_h = 54.0 * d;
        batch.rect(Rect::new(0.0, 0.0, w, top_ins + top_h), Rgba::hex(BLACK).with_alpha(0.72), 0.0);
        batch.rect(Rect::new(0.0, top_ins + top_h - 1.0 * d, w, 1.0 * d), accent.with_alpha(0.5), 0.0);

        // Back arrow
        let cy = top_ins + top_h * 0.5;
        r.text(gl, batch, "‹", 18.0 * d, cy + r.ascent(26.0 * d) * 0.5 - 2.0 * d, 26.0 * d, 30.0 * d, white, Weight::Light);

        // Title + LIVE / resolution tag
        let title_x = 52.0 * d;
        let title_max = (w - 220.0 * d).max(60.0 * d);
        r.text(gl, batch, &state.playing_title, title_x, cy + r.ascent(15.0 * d) * 0.5 - 1.0 * d, 15.0 * d, title_max, white, Weight::Regular);

        // Right buttons: [PIP] [SUB] [LOCK]
        let btn_em = 11.0 * d;
        let draw_top_btn = |r: &mut Renderer, batch: &mut Batch, x: f32, lbl: &str, hi: bool| {
            let bw = 48.0 * d;
            let bh = 28.0 * d;
            let by = cy - bh * 0.5;
            batch.rect(Rect::new(x, by, bw, bh), Rgba::hex(0x181818).with_alpha(0.85), 2.5 * d);
            batch.outline(Rect::new(x, by, bw, bh), if hi { accent } else { Rgba::hex(0x444444) }, 2.5 * d, 1.0 * d);
            let tw = r.measure(lbl, btn_em, bw - 4.0 * d, Weight::Bold);
            r.text(gl, batch, lbl, x + (bw - tw) * 0.5, cy + r.ascent(btn_em) * 0.5, btn_em, bw - 4.0 * d, if hi { accent } else { white }, Weight::Bold);
        };
        draw_top_btn(r, batch, w - 156.0 * d, "PiP", false);
        draw_top_btn(r, batch, w - 102.0 * d, "SUB", state.selected_sub.is_some());
        draw_top_btn(r, batch, w - 48.0 * d, "LOCK", false);

        // Center transport: [|<] [-10s] [PLAY / PAUSE / REPLAY] [+10s] [>|]
        let cx = w * 0.5;
        let mid_y = h * 0.5;
        let has_queue = state.queue.len() > 1;
        let seek_off = if has_queue { 86.0 * d } else { 104.0 * d };
        let seek_r = if has_queue { 23.0 * d } else { 26.0 * d };

        batch.circle(cx, mid_y, 34.0 * d, Rgba::hex(BLACK).with_alpha(0.75));
        batch.outline(Rect::new(cx - 34.0 * d, mid_y - 34.0 * d, 68.0 * d, 68.0 * d), accent, 34.0 * d, 2.0 * d);
        if state.playback_completed {
            let em_r = 12.0 * d;
            let rw = r.measure("REPLAY", em_r, 60.0 * d, Weight::Bold);
            r.text(gl, batch, "REPLAY", cx - rw * 0.5, mid_y + r.ascent(em_r) * 0.5, em_r, 60.0 * d, accent, Weight::Bold);
        } else if state.is_playing {
            // Two crisp pause bars
            batch.rect(Rect::new(cx - 10.0 * d, mid_y - 12.0 * d, 6.0 * d, 24.0 * d), white, 1.0 * d);
            batch.rect(Rect::new(cx + 4.0 * d, mid_y - 12.0 * d, 6.0 * d, 24.0 * d), white, 1.0 * d);
        } else {
            draw_play_triangle(batch, cx + 2.0 * d, mid_y, 13.0 * d, accent);
        }
        // -10s / +10s circles
        let step_s = state.store.settings.seek_step_s;
        let rew_lbl = format!("-{step_s}s");
        let fwd_lbl = format!("+{step_s}s");
        for (ox, lbl) in [(-seek_off, rew_lbl.as_str()), (seek_off, fwd_lbl.as_str())] {
            batch.circle(cx + ox, mid_y, seek_r, Rgba::hex(BLACK).with_alpha(0.65));
            batch.outline(Rect::new(cx + ox - seek_r, mid_y - seek_r, seek_r * 2.0, seek_r * 2.0), Rgba::hex(0x555555), seek_r, 1.2 * d);
            let em = if has_queue { 11.0 * d } else { 12.0 * d };
            let tw = r.measure(lbl, em, seek_r * 1.9, Weight::Bold);
            r.text(gl, batch, lbl, cx + ox - tw * 0.5, mid_y + r.ascent(em) * 0.5, em, seek_r * 1.9, white, Weight::Bold);
        }
        // Prev |< and Next >| circles when playing from a playlist / queue
        if has_queue {
            let qr = 21.0 * d;
            for (ox, lbl) in [(-146.0 * d, "|<"), (146.0 * d, ">|")] {
                batch.circle(cx + ox, mid_y, qr, Rgba::hex(BLACK).with_alpha(0.68));
                batch.outline(Rect::new(cx + ox - qr, mid_y - qr, qr * 2.0, qr * 2.0), accent.with_alpha(0.75), qr, 1.2 * d);
                let em = 12.0 * d;
                let tw = r.measure(lbl, em, qr * 1.8, Weight::Bold);
                r.text(gl, batch, lbl, cx + ox - tw * 0.5, mid_y + r.ascent(em) * 0.5, em, qr * 1.8, accent, Weight::Bold);
            }
        }

        // Bottom translucent Holo panel
        let bot_h = 98.0 * d;
        let bot_y = h - bot_ins - bot_h;
        batch.rect(Rect::new(0.0, bot_y, w, bot_h + bot_ins), Rgba::hex(BLACK).with_alpha(0.76), 0.0);

        // Time stamps above seekbar
        let t_em = 11.5 * d;
        let cur_s = if state.is_live { "LIVE".into() } else { format_time(state.position_ms) };
        let tot_s = if state.is_live { "HLS".into() } else { format_time(state.duration_ms) };
        r.text(gl, batch, &cur_s, 16.0 * d, bot_y + 19.0 * d, t_em, 90.0 * d, if state.is_live { accent } else { white }, Weight::Medium);
        let tw_tot = r.measure(&tot_s, t_em, 90.0 * d, Weight::Regular);
        r.text(gl, batch, &tot_s, w - 16.0 * d - tw_tot, bot_y + 19.0 * d, t_em, 90.0 * d, quiet, Weight::Regular);

        // Holo Blue seekbar + MKV chapter ticks
        let seek_x = 16.0 * d;
        let seek_w = (w - 32.0 * d).max(1.0);
        let seek_y = h - bot_ins - 62.0 * d;
        let frac = if state.duration_ms > 0 {
            (state.position_ms as f32 / state.duration_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        batch.rect(Rect::new(seek_x, seek_y - 2.0 * d, seek_w, 4.0 * d), Rgba::hex(0x3A3A3A), 2.0 * d);
        batch.rect(Rect::new(seek_x, seek_y - 2.0 * d, seek_w * frac, 4.0 * d), accent, 2.0 * d);
        // Chapter markers
        if state.duration_ms > 0 {
            for ch in &state.chapters {
                let cf = (ch.start_ms as f32 / state.duration_ms as f32).clamp(0.0, 1.0);
                batch.rect(Rect::new(seek_x + seek_w * cf - 1.0 * d, seek_y - 5.0 * d, 2.0 * d, 10.0 * d), white.with_alpha(0.75), 0.0);
            }
        }
        // Glowing Holo scrubber thumb
        let kx = seek_x + seek_w * frac;
        batch.circle(kx, seek_y, 11.0 * d, accent.with_alpha(0.28));
        batch.circle(kx, seek_y, 6.0 * d, accent);

        // 5 Bottom action pills: [1.0×] [FIT] [RPT OFF/1/ALL] [ROTATE] [QUEUE/TRACKS]
        let bar_y = h - bot_ins - 44.0 * d;
        let slot_w = w / 5.0;
        let spd_lbl = format!("{:.2}×", state.speed).replace(".00", "");
        let rpt = state.repeat_mode();
        let rpt_lbl = rpt.label();
        let trk_lbl = if state.queue.len() > 1 {
            format!("LIST {}/{}", state.queue_index + 1, state.queue.len())
        } else if !state.hls_variants.is_empty() {
            "QUALITY".to_string()
        } else {
            "TRACKS".to_string()
        };
        let items = [spd_lbl.as_str(), state.aspect.label(), rpt_lbl, "ROTATE", trk_lbl.as_str()];
        let p_em = 11.0 * d;
        for (i, lbl) in items.iter().enumerate() {
            let sx = i as f32 * slot_w;
            let tw = r.measure(lbl, p_em, slot_w - 6.0 * d, Weight::Bold);
            let col = if (i == 2 && rpt != RepeatMode::Off) || (i == 4 && state.queue.len() > 1) {
                accent
            } else {
                white
            };
            r.text(gl, batch, lbl, sx + (slot_w - tw) * 0.5, bar_y + 22.0 * d + r.ascent(p_em) * 0.5, p_em, slot_w - 6.0 * d, col, Weight::Bold);
        }
    }

    // Slide-over Dark Holo Drawer (Subtitles / Audio / Chapters / HLS Quality / Playlist Queue)
    if let Some(dtab) = state.drawer {
        let dw = (310.0 * d).min(w * 0.84);
        let dx = w - dw;
        batch.rect(Rect::new(dx, 0.0, dw, h), Rgba::hex(0x0D0D0D).with_alpha(0.95), 0.0);
        batch.rect(Rect::new(dx, 0.0, 2.0 * d, h), accent, 0.0);

        let tab_h = 46.0 * d;
        let tab_y = top_ins;
        let dtabs = [
            (DrawerTab::Subtitles, "SUBS"),
            (DrawerTab::Audio, "AUDIO"),
            (DrawerTab::Chapters, "CHAPS"),
            (DrawerTab::Quality, "HLS"),
            (DrawerTab::Queue, "LIST"),
        ];
        let tw_slot = dw / 5.0;
        for (i, (t, lbl)) in dtabs.iter().enumerate() {
            let active = dtab == *t;
            let tx = dx + i as f32 * tw_slot;
            if active {
                batch.rect(Rect::new(tx + 3.0 * d, tab_y + tab_h - 2.5 * d, tw_slot - 6.0 * d, 2.5 * d), accent, 0.0);
            }
            let em = 10.0 * d;
            let mw = r.measure(lbl, em, tw_slot - 4.0 * d, Weight::Bold);
            r.text(gl, batch, lbl, tx + (tw_slot - mw) * 0.5, tab_y + tab_h * 0.5 + r.ascent(em) * 0.5, em, tw_slot - 4.0 * d, if active { accent } else { quiet }, Weight::Bold);
        }
        batch.rect(Rect::new(dx, tab_y + tab_h, dw, 1.0 * d), Rgba::hex(DIVIDER), 0.0);

        let list_y = tab_y + tab_h + 8.0 * d;
        let row_h = 46.0 * d;
        let draw_row = |r: &mut Renderer, batch: &mut Batch, row_idx: usize, lbl: &str, selected: bool| {
            let ry = list_y + row_idx as f32 * row_h - state.scroll_y;
            if ry + row_h < list_y || ry > h - bot_ins { return; }
            if selected {
                batch.rect(Rect::new(dx + 4.0 * d, ry + 2.0 * d, dw - 8.0 * d, row_h - 4.0 * d), accent.with_alpha(0.18), 2.0 * d);
                batch.rect(Rect::new(dx + 4.0 * d, ry + 2.0 * d, 3.0 * d, row_h - 4.0 * d), accent, 0.0);
            }
            let em = 13.0 * d;
            r.text(gl, batch, lbl, dx + 16.0 * d, ry + row_h * 0.5 + r.ascent(em) * 0.5, em, dw - 28.0 * d, if selected { accent } else { white }, if selected { Weight::Medium } else { Weight::Regular });
            batch.rect(Rect::new(dx + 12.0 * d, ry + row_h - 1.0 * d, dw - 24.0 * d, 1.0 * d), Rgba::hex(ROW_LINE), 0.0);
        };

        match dtab {
            DrawerTab::Subtitles => {
                let delay_lbl = format!("-100ms   Delay: {:+}ms   +100ms", state.sub_delay_ms);
                draw_row(r, batch, 0, &delay_lbl, state.sub_delay_ms != 0);
                draw_row(r, batch, 1, "+ Load external .ass / .srt", false);
                draw_row(r, batch, 2, "Off", state.selected_sub.is_none());
                for (i, st) in state.sub_tracks.iter().enumerate() {
                    draw_row(r, batch, i + 3, &st.label, state.selected_sub == Some(i));
                }
            }
            DrawerTab::Audio => {
                if state.audio_tracks.is_empty() {
                    draw_row(r, batch, 0, "Default audio track", true);
                } else {
                    for (i, a) in state.audio_tracks.iter().enumerate() {
                        draw_row(r, batch, i, &a.label, state.selected_audio == a.index);
                    }
                }
            }
            DrawerTab::Chapters => {
                if state.chapters.is_empty() {
                    draw_row(r, batch, 0, "No chapters in file", false);
                } else {
                    for (i, ch) in state.chapters.iter().enumerate() {
                        let lbl = format!("{}  {}", format_time(ch.start_ms), ch.title);
                        draw_row(r, batch, i, &lbl, false);
                    }
                }
            }
            DrawerTab::Quality => {
                if state.hls_variants.is_empty() {
                    draw_row(r, batch, 0, "Auto / Single stream", true);
                } else {
                    for (i, v) in state.hls_variants.iter().enumerate() {
                        draw_row(r, batch, i, &v.label, state.selected_hls == Some(i));
                    }
                }
            }
            DrawerTab::Queue => {
                if state.queue.is_empty() {
                    draw_row(r, batch, 0, "Single video", true);
                } else {
                    for (i, q) in state.queue.iter().enumerate() {
                        let lbl = format!("{}.  {}", i + 1, q.title);
                        draw_row(r, batch, i, &lbl, i == state.queue_index);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_chip(
    gl: &glow::Context,
    r: &mut Renderer,
    batch: &mut Batch,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    lbl: &str,
    selected: bool,
    accent: Rgba,
    white: Rgba,
    quiet: Rgba,
    d: f32,
) {
    let rect = Rect::new(x, y, w, h);
    batch.rect(rect, if selected { accent.with_alpha(0.22) } else { Rgba::hex(CARD_BG) }, 3.0 * d);
    batch.outline(rect, if selected { accent } else { Rgba::hex(ROW_LINE) }, 3.0 * d, 1.0 * d);
    let em = 11.0 * d;
    let tw = r.measure(lbl, em, w - 10.0 * d, Weight::Bold);
    r.text(gl, batch, lbl, x + (w - tw) * 0.5, y + h * 0.5 + r.ascent(em) * 0.5, em, w - 10.0 * d, if selected { white } else { quiet }, Weight::Bold);
}

fn draw_lock_icon(batch: &mut Batch, x: f32, y: f32, size: f32, c: Rgba) {
    let u = size / 24.0;
    let lw = 1.9 * u;
    batch.outline(Rect::new(x + 7.5 * u, y + 3.0 * u, 9.0 * u, 9.0 * u), c, 4.5 * u, lw);
    let body = Rect::new(x + 4.5 * u, y + 10.5 * u, 15.0 * u, 10.5 * u);
    batch.rect(body, Rgba::hex(BG_DARK), 1.5 * u);
    batch.outline(body, c, 1.5 * u, lw);
    batch.circle(x + 12.0 * u, y + 14.8 * u, 1.6 * u, c);
    batch.rect(Rect::new(x + 11.2 * u, y + 15.5 * u, 1.6 * u, 2.8 * u), c, 0.0);
}

fn draw_play_triangle(batch: &mut Batch, cx: f32, cy: f32, r: f32, col: Rgba) {
    // Crisp geometric play triangle built from 3 Holo strokes + inner fill bars
    let x0 = cx - r * 0.55;
    let x1 = cx + r * 0.78;
    let y0 = cy - r * 0.72;
    let y1 = cy + r * 0.72;
    let steps = 10;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let x = x0 + (x1 - x0) * t;
        let half_h = (y1 - y0) * 0.5 * (1.0 - t);
        let slice_w = (x1 - x0) / steps as f32 + 1.0;
        batch.rect(Rect::new(x - slice_w * 0.5, cy - half_h, slice_w, (half_h * 2.0).max(1.0)), col, 0.0);
    }
}
