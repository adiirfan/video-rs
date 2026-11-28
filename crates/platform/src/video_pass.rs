//! Zero-copy OpenGL ES 3.0 external video (`GL_TEXTURE_EXTERNAL_OES`),
//! GPU-offloaded planar YUV8/YUV10->RGB shader (`rav1d` AV1 fallback), and RGBA subtitle pass.

use glow::HasContext;

const GL_TEXTURE_EXTERNAL_OES: u32 = 0x8D65;

const VIDEO_VS: &str = r#"#version 300 es
uniform vec4 u_rect;
uniform vec2 u_screen;
uniform mat4 u_st;
out vec2 v_uv;
void main() {
    vec2 c = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    vec2 p = u_rect.xy + c * u_rect.zw;
    // Android SurfaceTexture origin is bottom-left; c.y=0 is top of screen -> flip Y before ST matrix
    vec4 uv4 = u_st * vec4(c.x, 1.0 - c.y, 0.0, 1.0);
    v_uv = uv4.xy;
    gl_Position = vec4(p.x / u_screen.x * 2.0 - 1.0, 1.0 - p.y / u_screen.y * 2.0, 0.0, 1.0);
}"#;

const VIDEO_FS: &str = r#"#version 300 es
#extension GL_OES_EGL_image_external_essl3 : require
precision highp float;
in vec2 v_uv;
uniform samplerExternalOES u_tex;
out vec4 o;
void main() {
    o = vec4(texture(u_tex, v_uv).rgb, 1.0);
}"#;

const SUB_VS: &str = r#"#version 300 es
uniform vec4 u_rect;
uniform vec2 u_screen;
out vec2 v_uv;
void main() {
    vec2 c = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    vec2 p = u_rect.xy + c * u_rect.zw;
    v_uv = c;
    gl_Position = vec4(p.x / u_screen.x * 2.0 - 1.0, 1.0 - p.y / u_screen.y * 2.0, 0.0, 1.0);
}"#;

const SUB_FS: &str = r#"#version 300 es
precision highp float;
in vec2 v_uv;
uniform sampler2D u_tex;
out vec4 o;
void main() {
    o = texture(u_tex, v_uv);
}"#;

const YUV8_FS: &str = r#"#version 300 es
precision highp float;
in vec2 v_uv;
uniform sampler2D u_y;
uniform sampler2D u_u;
uniform sampler2D u_v;
uniform int u_bt2020;
uniform int u_full_range;
out vec4 o;
void main() {
    float y = texture(u_y, v_uv).r;
    float u = texture(u_u, v_uv).r - 0.5;
    float v = texture(u_v, v_uv).r - 0.5;
    if (u_full_range == 0) {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        u = u * (255.0 / 224.0);
        v = v * (255.0 / 224.0);
    }
    vec3 rgb;
    if (u_bt2020 != 0) {
        rgb = vec3(
            y + 1.4746 * v,
            y - 0.16455 * u - 0.57135 * v,
            y + 1.8814 * u
        );
    } else {
        rgb = vec3(
            y + 1.5748 * v,
            y - 0.18732 * u - 0.46812 * v,
            y + 1.8556 * u
        );
    }
    o = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}"#;

const YUV10_FS: &str = r#"#version 300 es
precision highp float;
precision highp usampler2D;
in vec2 v_uv;
uniform usampler2D u_y;
uniform usampler2D u_u;
uniform usampler2D u_v;
uniform ivec2 u_y_size;
uniform ivec2 u_uv_size;
uniform float u_max_val;
uniform int u_bt2020;
uniform int u_full_range;
out vec4 o;

float sample_bilinear(usampler2D tex, vec2 uv, ivec2 sz) {
    vec2 fc = uv * vec2(sz) - 0.5;
    ivec2 p0 = clamp(ivec2(floor(fc)), ivec2(0), sz - 1);
    ivec2 p1 = min(p0 + 1, sz - 1);
    vec2 f = clamp(fract(fc), 0.0, 1.0);
    float s00 = float(texelFetch(tex, p0, 0).r);
    float s10 = float(texelFetch(tex, ivec2(p1.x, p0.y), 0).r);
    float s01 = float(texelFetch(tex, ivec2(p0.x, p1.y), 0).r);
    float s11 = float(texelFetch(tex, p1, 0).r);
    return mix(mix(s00, s10, f.x), mix(s01, s11, f.x), f.y) / u_max_val;
}

void main() {
    ivec2 yp = clamp(ivec2(v_uv * vec2(u_y_size)), ivec2(0), u_y_size - 1);
    float y = float(texelFetch(u_y, yp, 0).r) / u_max_val;
    float u = sample_bilinear(u_u, v_uv, u_uv_size) - 0.5;
    float v = sample_bilinear(u_v, v_uv, u_uv_size) - 0.5;
    if (u_full_range == 0) {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        u = u * (255.0 / 224.0);
        v = v * (255.0 / 224.0);
    }
    vec3 rgb;
    if (u_bt2020 != 0) {
        rgb = vec3(
            y + 1.4746 * v,
            y - 0.16455 * u - 0.57135 * v,
            y + 1.8814 * u
        );
    } else {
        rgb = vec3(
            y + 1.5748 * v,
            y - 0.18732 * u - 0.46812 * v,
            y + 1.8556 * u
        );
    }
    o = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}"#;

pub struct VideoPass {
    vid_prog: glow::Program,
    vid_u_rect: Option<glow::UniformLocation>,
    vid_u_screen: Option<glow::UniformLocation>,
    vid_u_st: Option<glow::UniformLocation>,
    oes_tex: glow::Texture,
    oes_tex_raw: u32,

    sub_prog: glow::Program,
    sub_u_rect: Option<glow::UniformLocation>,
    sub_u_screen: Option<glow::UniformLocation>,
    sub_tex: glow::Texture,
    sub_size: (u32, u32),

    // GPU-offloaded planar YUV8/YUV10->RGB pipeline (used by rav1d AV1 fallback)
    yuv8_prog: glow::Program,
    yuv8_u_rect: Option<glow::UniformLocation>,
    yuv8_u_screen: Option<glow::UniformLocation>,
    yuv8_u_bt2020: Option<glow::UniformLocation>,
    yuv8_u_full: Option<glow::UniformLocation>,

    yuv10_prog: glow::Program,
    yuv10_u_rect: Option<glow::UniformLocation>,
    yuv10_u_screen: Option<glow::UniformLocation>,
    yuv10_u_y_size: Option<glow::UniformLocation>,
    yuv10_u_uv_size: Option<glow::UniformLocation>,
    yuv10_u_max_val: Option<glow::UniformLocation>,
    yuv10_u_bt2020: Option<glow::UniformLocation>,
    yuv10_u_full: Option<glow::UniformLocation>,

    yuv_tex: [glow::Texture; 3],
    yuv_y_size: (u32, u32),
    yuv_uv_size: (u32, u32),
    yuv_bpc: u8,
    yuv_bt2020: bool,
    yuv_full_range: bool,

    vao: glow::VertexArray,
}

impl VideoPass {
    pub fn new(gl: &glow::Context) -> VideoPass {
        unsafe {
            let vid_prog = compile_program(gl, VIDEO_VS, VIDEO_FS);
            let sub_prog = compile_program(gl, SUB_VS, SUB_FS);
            let yuv8_prog = compile_program(gl, SUB_VS, YUV8_FS);
            let yuv10_prog = compile_program(gl, SUB_VS, YUV10_FS);
            let vao = gl.create_vertex_array().expect("vao");

            // Bind constant sampler units once for YUV8 and YUV10 shaders
            gl.use_program(Some(yuv8_prog));
            gl.uniform_1_i32(gl.get_uniform_location(yuv8_prog, "u_y").as_ref(), 0);
            gl.uniform_1_i32(gl.get_uniform_location(yuv8_prog, "u_u").as_ref(), 1);
            gl.uniform_1_i32(gl.get_uniform_location(yuv8_prog, "u_v").as_ref(), 2);

            gl.use_program(Some(yuv10_prog));
            gl.uniform_1_i32(gl.get_uniform_location(yuv10_prog, "u_y").as_ref(), 0);
            gl.uniform_1_i32(gl.get_uniform_location(yuv10_prog, "u_u").as_ref(), 1);
            gl.uniform_1_i32(gl.get_uniform_location(yuv10_prog, "u_v").as_ref(), 2);

            let oes_tex = gl.create_texture().expect("oes_tex");
            gl.bind_texture(GL_TEXTURE_EXTERNAL_OES, Some(oes_tex));
            gl.tex_parameter_i32(GL_TEXTURE_EXTERNAL_OES, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(GL_TEXTURE_EXTERNAL_OES, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(GL_TEXTURE_EXTERNAL_OES, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(GL_TEXTURE_EXTERNAL_OES, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let oes_tex_raw = oes_tex.0.get();

            let sub_tex = gl.create_texture().expect("sub_tex");
            gl.bind_texture(glow::TEXTURE_2D, Some(sub_tex));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);

            let yuv_tex = [
                gl.create_texture().expect("yuv_y"),
                gl.create_texture().expect("yuv_u"),
                gl.create_texture().expect("yuv_v"),
            ];
            for t in yuv_tex {
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            }

            VideoPass {
                vid_u_rect: gl.get_uniform_location(vid_prog, "u_rect"),
                vid_u_screen: gl.get_uniform_location(vid_prog, "u_screen"),
                vid_u_st: gl.get_uniform_location(vid_prog, "u_st"),
                vid_prog,
                oes_tex,
                oes_tex_raw,
                sub_u_rect: gl.get_uniform_location(sub_prog, "u_rect"),
                sub_u_screen: gl.get_uniform_location(sub_prog, "u_screen"),
                sub_prog,
                sub_tex,
                sub_size: (0, 0),
                yuv8_u_rect: gl.get_uniform_location(yuv8_prog, "u_rect"),
                yuv8_u_screen: gl.get_uniform_location(yuv8_prog, "u_screen"),
                yuv8_u_bt2020: gl.get_uniform_location(yuv8_prog, "u_bt2020"),
                yuv8_u_full: gl.get_uniform_location(yuv8_prog, "u_full_range"),
                yuv8_prog,
                yuv10_u_rect: gl.get_uniform_location(yuv10_prog, "u_rect"),
                yuv10_u_screen: gl.get_uniform_location(yuv10_prog, "u_screen"),
                yuv10_u_y_size: gl.get_uniform_location(yuv10_prog, "u_y_size"),
                yuv10_u_uv_size: gl.get_uniform_location(yuv10_prog, "u_uv_size"),
                yuv10_u_max_val: gl.get_uniform_location(yuv10_prog, "u_max_val"),
                yuv10_u_bt2020: gl.get_uniform_location(yuv10_prog, "u_bt2020"),
                yuv10_u_full: gl.get_uniform_location(yuv10_prog, "u_full_range"),
                yuv10_prog,
                yuv_tex,
                yuv_y_size: (0, 0),
                yuv_uv_size: (0, 0),
                yuv_bpc: 0,
                yuv_bt2020: false,
                yuv_full_range: false,
                vao,
            }
        }
    }

    /// Raw GL texture ID to pass to Android's `new SurfaceTexture(texId)`.
    pub fn oes_texture_id(&self) -> u32 {
        self.oes_tex_raw
    }

    pub fn draw_video(
        &self,
        gl: &glow::Context,
        rect: (f32, f32, f32, f32),
        screen: (u32, u32),
        st_matrix: &[f32; 16],
    ) {
        unsafe {
            gl.viewport(0, 0, screen.0 as i32, screen.1 as i32);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.vid_prog));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(GL_TEXTURE_EXTERNAL_OES, Some(self.oes_tex));
            gl.uniform_4_f32(self.vid_u_rect.as_ref(), rect.0, rect.1, rect.2, rect.3);
            gl.uniform_2_f32(self.vid_u_screen.as_ref(), screen.0 as f32, screen.1 as f32);
            gl.uniform_matrix_4_f32_slice(self.vid_u_st.as_ref(), false, st_matrix);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.bind_texture(GL_TEXTURE_EXTERNAL_OES, None);
        }
    }

    /// Zero-copy upload of raw planar YUV8 (`GL_R8`) or YUV10/12 (`GL_R16UI`) planes directly
    /// from `rav1d`'s aligned stride buffers via `GL_UNPACK_ROW_LENGTH`.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_yuv_planes(
        &mut self,
        gl: &glow::Context,
        y_size: (u32, u32),
        uv_size: (u32, u32),
        bpc: u8,
        y_stride_px: i32,
        uv_stride_px: i32,
        y_bytes: &[u8],
        u_bytes: &[u8],
        v_bytes: &[u8],
        bt2020: bool,
        full_range: bool,
    ) {
        if y_size.0 == 0 || y_size.1 == 0 || uv_size.0 == 0 || uv_size.1 == 0 {
            return;
        }
        let is_high_bpc = bpc > 8;
        let realloc = self.yuv_y_size != y_size || self.yuv_uv_size != uv_size || self.yuv_bpc != bpc;
        let (internal_fmt, fmt, ty, filter, align) = if is_high_bpc {
            (glow::R16UI as i32, glow::RED_INTEGER, glow::UNSIGNED_SHORT, glow::NEAREST as i32, 2)
        } else {
            (glow::R8 as i32, glow::RED, glow::UNSIGNED_BYTE, glow::LINEAR as i32, 1)
        };

        let planes = [
            (0usize, y_size, y_stride_px, y_bytes),
            (1usize, uv_size, uv_stride_px, u_bytes),
            (2usize, uv_size, uv_stride_px, v_bytes),
        ];

        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, align);
            for (idx, (pw, ph), stride_px, data) in planes {
                gl.bind_texture(glow::TEXTURE_2D, Some(self.yuv_tex[idx]));
                if realloc {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filter);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filter);
                }
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, stride_px);
                if realloc {
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        internal_fmt,
                        pw as i32,
                        ph as i32,
                        0,
                        fmt,
                        ty,
                        glow::PixelUnpackData::Slice(Some(data)),
                    );
                } else {
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        pw as i32,
                        ph as i32,
                        fmt,
                        ty,
                        glow::PixelUnpackData::Slice(Some(data)),
                    );
                }
            }
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }

        self.yuv_y_size = y_size;
        self.yuv_uv_size = uv_size;
        self.yuv_bpc = bpc;
        self.yuv_bt2020 = bt2020;
        self.yuv_full_range = full_range;
    }

    pub fn clear_yuv(&mut self) {
        self.yuv_y_size = (0, 0);
        self.yuv_uv_size = (0, 0);
        self.yuv_bpc = 0;
    }

    pub fn has_yuv(&self) -> bool {
        self.yuv_y_size.0 > 0 && self.yuv_y_size.1 > 0 && self.yuv_bpc > 0
    }

    pub fn draw_yuv(&self, gl: &glow::Context, rect: (f32, f32, f32, f32), screen: (u32, u32)) {
        if !self.has_yuv() {
            return;
        }
        unsafe {
            gl.viewport(0, 0, screen.0 as i32, screen.1 as i32);
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.yuv_tex[0]));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.yuv_tex[1]));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.yuv_tex[2]));

            if self.yuv_bpc > 8 {
                let max_val = ((1u32 << self.yuv_bpc) - 1) as f32;
                gl.use_program(Some(self.yuv10_prog));
                gl.uniform_4_f32(self.yuv10_u_rect.as_ref(), rect.0, rect.1, rect.2, rect.3);
                gl.uniform_2_f32(self.yuv10_u_screen.as_ref(), screen.0 as f32, screen.1 as f32);
                gl.uniform_2_i32(self.yuv10_u_y_size.as_ref(), self.yuv_y_size.0 as i32, self.yuv_y_size.1 as i32);
                gl.uniform_2_i32(self.yuv10_u_uv_size.as_ref(), self.yuv_uv_size.0 as i32, self.yuv_uv_size.1 as i32);
                gl.uniform_1_f32(self.yuv10_u_max_val.as_ref(), max_val);
                gl.uniform_1_i32(self.yuv10_u_bt2020.as_ref(), i32::from(self.yuv_bt2020));
                gl.uniform_1_i32(self.yuv10_u_full.as_ref(), i32::from(self.yuv_full_range));
            } else {
                gl.use_program(Some(self.yuv8_prog));
                gl.uniform_4_f32(self.yuv8_u_rect.as_ref(), rect.0, rect.1, rect.2, rect.3);
                gl.uniform_2_f32(self.yuv8_u_screen.as_ref(), screen.0 as f32, screen.1 as f32);
                gl.uniform_1_i32(self.yuv8_u_bt2020.as_ref(), i32::from(self.yuv_bt2020));
                gl.uniform_1_i32(self.yuv8_u_full.as_ref(), i32::from(self.yuv_full_range));
            }
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    pub fn upload_subtitle(&mut self, gl: &glow::Context, w: u32, h: u32, premul_rgba: &[u8]) {
        if w == 0 || h == 0 || premul_rgba.len() < (w * h * 4) as usize {
            self.sub_size = (0, 0);
            return;
        }
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.sub_tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            if self.sub_size != (w, h) {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w as i32,
                    h as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(premul_rgba)),
                );
                self.sub_size = (w, h);
            } else {
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(premul_rgba)),
                );
            }
        }
    }

    pub fn clear_subtitle(&mut self) {
        self.sub_size = (0, 0);
    }

    pub fn draw_subtitle(&self, gl: &glow::Context, rect: (f32, f32, f32, f32), screen: (u32, u32)) {
        if self.sub_size.0 == 0 || self.sub_size.1 == 0 {
            return;
        }
        unsafe {
            gl.viewport(0, 0, screen.0 as i32, screen.1 as i32);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.use_program(Some(self.sub_prog));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.sub_tex));
            gl.uniform_4_f32(self.sub_u_rect.as_ref(), rect.0, rect.1, rect.2, rect.3);
            gl.uniform_2_f32(self.sub_u_screen.as_ref(), screen.0 as f32, screen.1 as f32);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }
}

unsafe fn compile_program(gl: &glow::Context, vs_src: &str, fs_src: &str) -> glow::Program {
    unsafe {
        let p = gl.create_program().expect("program");
        let vs = gl.create_shader(glow::VERTEX_SHADER).expect("vs");
        gl.shader_source(vs, vs_src);
        gl.compile_shader(vs);
        if !gl.get_shader_compile_status(vs) {
            log::error!("VideoPass VS error: {}", gl.get_shader_info_log(vs));
        }
        let fs = gl.create_shader(glow::FRAGMENT_SHADER).expect("fs");
        gl.shader_source(fs, fs_src);
        gl.compile_shader(fs);
        if !gl.get_shader_compile_status(fs) {
            log::error!("VideoPass FS error: {}", gl.get_shader_info_log(fs));
        }
        gl.attach_shader(p, vs);
        gl.attach_shader(p, fs);
        gl.link_program(p);
        if !gl.get_program_link_status(p) {
            log::error!("VideoPass link error: {}", gl.get_program_info_log(p));
        }
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        p
    }
}
