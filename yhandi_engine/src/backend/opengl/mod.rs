use crate::backend::{ImageAtlas, RenderBackend};
use crate::text::{self, FontAtlas, GlyphMap};
use crate::ui::{FontType, TextMeasurer, UiCanvas, UiPrimitive};
use glam::{Vec2, Vec4};
use glow::HasContext;
use glutin::prelude::*;
use raw_window_handle::HasWindowHandle;
use std::collections::HashMap;
use std::ffi::CStr;
use std::num::NonZeroU32;

const MAX_UI_PRIMITIVES: usize = 16000;

pub struct OpenGLBackend {
    gl: glow::Context,
    _gl_context: glutin::context::PossiblyCurrentContext,
    gl_surface: glutin::surface::Surface<glutin::surface::WindowSurface>,
    program: glow::Program,
    vao: glow::VertexArray,
    _vbo: glow::Buffer,
    ubo_primitives: glow::Buffer,
    ubo_uniforms: glow::Buffer,
    font_texture: glow::Texture,
    ui_texture: glow::Texture,
    sans_font: fontdue::Font,
    mono_font: fontdue::Font,
    fallback_fonts: Vec<fontdue::Font>,
    /// Edge of the uploaded font atlas, for UV normalisation.
    font_atlas_size: f32,
    glyphs: GlyphMap,
    image_atlas: ImageAtlas,
    screen_width: u32,
    screen_height: u32,
    metrics_cache: HashMap<(u32, u64, FontType), fontdue::Metrics>,
    /// Last generation uploaded per image id (video frames change every frame).
    image_generations: HashMap<u32, u64>,
}

impl OpenGLBackend {
    fn init(event_loop: &winit::event_loop::EventLoop<()>, window_attrs: winit::window::WindowAttributes) -> Result<(Self, winit::window::Window), Box<dyn std::error::Error>> {
        use glutin::config::ConfigTemplateBuilder;
        use glutin::context::ContextAttributesBuilder;
        use glutin::display::GetGlDisplay;
        use glutin::surface::SurfaceAttributesBuilder;

        let display_builder = glutin_winit::DisplayBuilder::new().with_window_attributes(Some(window_attrs));
        let (window, gl_config) = display_builder
            .build(event_loop, ConfigTemplateBuilder::new(), |configs| {
                configs.reduce(|accum, config| {
                    if config.num_samples() > accum.num_samples() { config } else { accum }
                }).unwrap()
            })
            .unwrap();

        let window = window.unwrap();
        let raw_window_handle = window.window_handle().unwrap().as_raw();
        let gl_display = gl_config.display();

        let context_attributes = ContextAttributesBuilder::new()
            .with_context_api(glutin::context::ContextApi::OpenGl(Some(glutin::context::Version::new(3, 3))))
            .build(Some(raw_window_handle));

        let gl_context = unsafe {
            gl_display.create_context(&gl_config, &context_attributes).unwrap()
        };

        let size = window.inner_size();
        let surface_attributes = SurfaceAttributesBuilder::<glutin::surface::WindowSurface>::new()
            .build(
                raw_window_handle,
                NonZeroU32::new(size.width).unwrap(),
                NonZeroU32::new(size.height).unwrap(),
            );

        let gl_surface = unsafe {
            gl_display.create_window_surface(&gl_config, &surface_attributes).unwrap()
        };

        let gl_context = gl_context.make_current(&gl_surface).unwrap();

        let gl = unsafe {
            glow::Context::from_loader_function(|s| {
                gl_display.get_proc_address(CStr::from_ptr(s.as_ptr() as *const std::ffi::c_char))
            })
        };

        unsafe {
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.viewport(0, 0, size.width as i32, size.height as i32);
        }

        let vert_src = include_str!("../../../shaders/ui_gl.vert");
        let frag_src = include_str!("../../../shaders/ui_gl.frag");

        let program = unsafe {
            let vert_shader = gl.create_shader(glow::VERTEX_SHADER).unwrap();
            gl.shader_source(vert_shader, vert_src);
            gl.compile_shader(vert_shader);
            if !gl.get_shader_compile_status(vert_shader) {
                panic!("Vertex shader compilation failed: {}", gl.get_shader_info_log(vert_shader));
            }

            let frag_shader = gl.create_shader(glow::FRAGMENT_SHADER).unwrap();
            gl.shader_source(frag_shader, frag_src);
            gl.compile_shader(frag_shader);
            if !gl.get_shader_compile_status(frag_shader) {
                panic!("Fragment shader compilation failed: {}", gl.get_shader_info_log(frag_shader));
            }

            let program = gl.create_program().unwrap();
            gl.attach_shader(program, vert_shader);
            gl.attach_shader(program, frag_shader);
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                panic!("Program linking failed: {}", gl.get_program_info_log(program));
            }

            gl.delete_shader(vert_shader);
            gl.delete_shader(frag_shader);
            program
        };

        let (vao, vbo) = unsafe {
            let vao = gl.create_vertex_array().unwrap();
            let vbo = gl.create_buffer().unwrap();
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let vertices: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytemuck::cast_slice(&vertices), glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            (vao, vbo)
        };

        let ubo_primitives = unsafe {
            let ubo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            let size = std::mem::size_of::<UiPrimitive>() * MAX_UI_PRIMITIVES;
            gl.buffer_data_size(glow::UNIFORM_BUFFER, size as i32, glow::DYNAMIC_DRAW);
            let block_index = gl.get_uniform_block_index(program, "PrimitiveBlock").unwrap();
            gl.uniform_block_binding(program, block_index, 0);
            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(ubo));
            ubo
        };

        let ubo_uniforms = unsafe {
            let ubo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            gl.buffer_data_size(glow::UNIFORM_BUFFER, 16, glow::DYNAMIC_DRAW);
            let block_index = gl.get_uniform_block_index(program, "Uniforms").unwrap();
            gl.uniform_block_binding(program, block_index, 1);
            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 1, Some(ubo));
            ubo
        };

        let mut font_atlas = FontAtlas::load_system();
        let font_atlas_data = font_atlas.take_data();
        let atlas_width = font_atlas.width;
        let atlas_height = font_atlas.height;
        let glyphs = font_atlas.glyphs.clone();
        let sans_font = font_atlas.sans;
        let mono_font = font_atlas.mono;
        let fallback_fonts = font_atlas.fallbacks;

        let font_texture = unsafe {
            let tex = gl.create_texture().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::R8 as i32, atlas_width as i32, atlas_height as i32, 0, glow::RED, glow::UNSIGNED_BYTE, Some(&font_atlas_data));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            tex
        };

        let ui_img_size = crate::backend::IMAGE_ATLAS_SIZE;
        let ui_texture = unsafe {
            let tex = gl.create_texture().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, ui_img_size as i32, ui_img_size as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(&vec![0u8; (ui_img_size * ui_img_size * 4) as usize]));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            tex
        };
        let image_atlas = ImageAtlas::new(ui_img_size);

        Ok((Self {
            gl,
            _gl_context: gl_context,
            gl_surface,
            program,
            vao,
            _vbo: vbo,
            ubo_primitives,
            ubo_uniforms,
            font_texture,
            ui_texture,
            sans_font,
            mono_font,
            fallback_fonts,
            font_atlas_size: atlas_width as f32,
            glyphs,
            image_atlas,
            screen_width: size.width,
            screen_height: size.height,
            metrics_cache: HashMap::new(),
            image_generations: HashMap::new(),
        }, window))
    }

}

impl OpenGLBackend {
    fn sync_images(&mut self, images: &[crate::ui::UiImage]) {
        for image in images {
            let Some(slot) = self.image_atlas.insert(image.id, image.width, image.height) else { continue };
            let previous = self.image_generations.get(&image.id).copied();
            if !slot.fresh && previous == Some(image.generation) {
                continue;
            }
            self.image_generations.insert(image.id, image.generation);
            unsafe {
                self.gl.texture_sub_image_2d(
                    self.ui_texture,
                    0,
                    slot.x as i32,
                    slot.y as i32,
                    image.width as i32,
                    image.height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(&image.rgba),
                );
            }
        }
    }
}

impl RenderBackend for OpenGLBackend {
    fn new(event_loop: &winit::event_loop::EventLoop<()>) -> Result<(Self, winit::window::Window), Box<dyn std::error::Error>> {
        let attrs = winit::window::WindowAttributes::default()
            .with_title("yhandi IDE")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0))
            .with_transparent(false)
            .with_decorations(true)
            .with_resizable(true);
        Self::init(event_loop, attrs)
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), Box<dyn std::error::Error>> {
        self.screen_width = width;
        self.screen_height = height;
        unsafe { self.gl.viewport(0, 0, width as i32, height as i32); }
        Ok(())
    }

    fn draw_frame(&mut self, canvas: &UiCanvas) -> Result<(), Box<dyn std::error::Error>> {
        unsafe {
            self.gl.clear_color(0.05, 0.05, 0.06, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);

            self.sync_images(&canvas.images);

            let mut primitives = Vec::with_capacity(canvas.primitives.len() + 100);
            let scale = canvas.scale_factor;
            for prim in &canvas.primitives {
                let mut p = *prim;
                p.rect.x *= scale; p.rect.y *= scale; p.rect.z *= scale; p.rect.w *= scale;
                p.border_radius *= scale; p.border_thickness *= scale; p.shadow_blur *= scale;
                p.shadow_offset.x *= scale; p.shadow_offset.y *= scale;
                if p.primitive_type == 2 {
                    match self.image_atlas.uv(p.texture_index as u32) {
                        // Map the requested sub-rectangle of the image into
                        // the full image's slot in the atlas.
                        Some(uv) => {
                            p.uv_rect = Vec4::new(
                                uv.x + p.uv_rect.x * (uv.z - uv.x),
                                uv.y + p.uv_rect.y * (uv.w - uv.y),
                                uv.x + p.uv_rect.z * (uv.z - uv.x),
                                uv.y + p.uv_rect.w * (uv.w - uv.y),
                            )
                        }
                        None => continue,
                    }
                }
                primitives.push(p);
            }

            let atlas_font_size: f32 = text::ATLAS_FONT_SIZE;
            for text_cmd in &canvas.texts {
                let mut cursor_x = text_cmd.position.x;
                for span in &text_cmd.spans {
                    for c in span.text.chars() {
                        let display_c = if self.glyphs.slot(c, text_cmd.font_type).is_some() { c } else { '?' };
                        let Some(slot) = self.glyphs.slot(display_c, text_cmd.font_type) else { continue };
                        let key_atlas = (display_c as u32, atlas_font_size.to_bits() as u64, text_cmd.font_type);
                        let metrics_atlas = match self.metrics_cache.get(&key_atlas) {
                            Some(metrics) => *metrics,
                            None => {
                                let metrics = self.font_for(display_c, text_cmd.font_type).metrics(display_c, atlas_font_size);
                                self.metrics_cache.insert(key_atlas, metrics);
                                metrics
                            }
                        };
                        let glyph_scale = text_cmd.size / atlas_font_size;
                        if display_c == ' ' || display_c == '\t' {
                            cursor_x += metrics_atlas.advance_width * glyph_scale * (if display_c == '\t' { 4.0 } else { 1.0 });
                            continue;
                        }

                        // Scale the 32px atlas glyph uniformly: per-glyph hinted metrics
                        // differ in aspect and made text look like a font collage.
                        let quad_w = metrics_atlas.width as f32 * glyph_scale;
                        let quad_h = metrics_atlas.height as f32 * glyph_scale;
                        // Keep subpixel positions: rounding every glyph to whole
                        // pixels independently made letter spacing uneven.
                        let mut rect_y = (text_cmd.position.y - (metrics_atlas.bounds.ymin as f32 + metrics_atlas.height as f32) * glyph_scale) * scale;
                        let mut rect_x = (cursor_x + metrics_atlas.bounds.xmin as f32 * glyph_scale) * scale;

                        let (start_x, start_y) = self.glyphs.cell_origin(slot);
                        let cell_size = text::CELL_SIZE as f32;
                        let atlas_size = self.font_atlas_size;
                        let start_y_offset = text::BASELINE_Y - (metrics_atlas.bounds.ymin as f32 + metrics_atlas.height as f32);
                        let x_offset = (cell_size - metrics_atlas.width as f32) / 2.0;
                        let glyph_tex_x = start_x + x_offset;
                        let glyph_tex_y = start_y + start_y_offset;

                        let mut u_min = glyph_tex_x / atlas_size;
                        let mut v_min = glyph_tex_y / atlas_size;
                        let mut u_max = (glyph_tex_x + metrics_atlas.width as f32) / atlas_size;
                        let mut v_max = (glyph_tex_y + metrics_atlas.height as f32) / atlas_size;

                        if text_cmd.disturbed {
                            let rand = (cursor_x * 13.0 + text_cmd.position.y * 7.0).fract();
                            u_min += rand * 0.05; v_min -= rand * 0.05; u_max += rand * 0.02; v_max -= rand * 0.02;
                            rect_x += (rand * 4.0 - 2.0) * scale; rect_y += (rand * 4.0 - 2.0) * scale;
                        }

                        primitives.push(UiPrimitive {
                            rect: Vec4::new(rect_x, rect_y, quad_w * scale, quad_h * scale),
                            uv_rect: Vec4::new(u_min, v_min, u_max, v_max),
                            color: span.color,
                            border_color: Vec4::ZERO,
                            border_radius: 0.0,
                            border_thickness: 0.0,
                            shadow_blur: 0.0,
                            layer: text_cmd.layer,
                            shadow_offset: Vec2::ZERO,
                            primitive_type: 1,
                            texture_index: 0,
                        });
                        cursor_x += metrics_atlas.advance_width * glyph_scale;
                    }
                }
            }

            crate::backend::sort_primitives_by_layer(&mut primitives);
            let primitive_count = primitives.len();
            if primitive_count > 0 {
                self.gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.ubo_primitives));
                self.gl.buffer_sub_data_u8_slice(glow::UNIFORM_BUFFER, 0, bytemuck::cast_slice(&primitives));

                let screen_size = [self.screen_width as f32, self.screen_height as f32];
                self.gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.ubo_uniforms));
                self.gl.buffer_sub_data_u8_slice(glow::UNIFORM_BUFFER, 0, bytemuck::cast_slice(&screen_size));

                self.gl.use_program(Some(self.program));
                self.gl.bind_vertex_array(Some(self.vao));

                self.gl.active_texture(glow::TEXTURE0);
                self.gl.bind_texture(glow::TEXTURE_2D, Some(self.font_texture));
                self.gl.uniform_1_i32(self.gl.get_uniform_location(self.program, "font_texture").as_ref(), 0);

                self.gl.active_texture(glow::TEXTURE1);
                self.gl.bind_texture(glow::TEXTURE_2D, Some(self.ui_texture));
                self.gl.uniform_1_i32(self.gl.get_uniform_location(self.program, "image_texture").as_ref(), 1);

                self.gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, primitive_count as i32);
            }
            self.gl_surface.swap_buffers(&self._gl_context).unwrap();
        }
        Ok(())
    }

    fn get_screen_size(&self) -> Vec2 { Vec2::new(self.screen_width as f32, self.screen_height as f32) }

    fn create_measurer(&self) -> TextMeasurer {
        let mut measurer = TextMeasurer::new(7.5, 9.6);
        // Every glyph in the atlas, including fallback scripts and UI icons.
        for (codepoint, font, metrics) in self.glyphs.metrics_iter() {
            if let Some(c) = char::from_u32(codepoint) {
                measurer.insert(c, font, metrics.advance);
                measurer.insert_bounds(c, font, metrics.ymin, metrics.height);
            }
        }
        measurer
    }
}

impl OpenGLBackend {

    /// Font that supplied a glyph: the primary font, or the fallback it came
    /// from. Metrics must come from the same font that was rasterized.
    fn font_for(&self, c: char, font_type: FontType) -> &fontdue::Font {
        let primary = match font_type {
            FontType::SansSerif => &self.sans_font,
            FontType::Monospace => &self.mono_font,
        };
        match self.glyphs.source(c, font_type) {
            0 => primary,
            index => self.fallback_fonts.get(index as usize - 1).unwrap_or(primary),
        }
    }
}
