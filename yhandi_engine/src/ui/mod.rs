use glam::{Vec2, Vec4};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontType {
    SansSerif = 0,
    Monospace = 1,
}

/// RGBA pixels uploaded by the application. `id` must identify the content
/// (hash the URL or the pixels): the backend caches textures by id and never
/// re-uploads the same id.
#[derive(Clone)]
pub struct UiImage {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    /// Bumped when the pixels change (video frames); backends re-upload a
    /// slot when the generation is newer than what they sent to the GPU.
    pub generation: u64,
}

#[derive(Clone)]
pub struct TextMeasurer {
    /// Per-character advance widths at [`crate::text::ATLAS_FONT_SIZE`].
    advances: HashMap<(char, FontType), f32>,
    /// Per-character ink bounds (ymin, height) at the atlas font size.
    bounds: HashMap<(char, FontType), (f32, f32)>,
    sans_avg_width: f32,
    mono_avg_width: f32,
}

impl TextMeasurer {
    pub fn new(sans_avg_width: f32, mono_avg_width: f32) -> Self {
        Self {
            advances: HashMap::with_capacity(256),
            bounds: HashMap::with_capacity(256),
            sans_avg_width,
            mono_avg_width,
        }
    }

    /// Record one glyph's advance width at the 32px atlas size.
    pub fn insert(&mut self, c: char, font: FontType, advance_at_32: f32) {
        self.advances.insert((c, font), advance_at_32);
    }

    pub fn insert_bounds(&mut self, c: char, font: FontType, ymin_at_32: f32, height_at_32: f32) {
        self.bounds.insert((c, font), (ymin_at_32, height_at_32));
    }

    /// Ink bounds of a glyph at the atlas font size: (ymin, height).
    pub fn bounds(&self, c: char, font: FontType) -> Option<(f32, f32)> {
        self.bounds.get(&(c, font)).copied()
    }

    pub fn measure(&self, text: &str, size: f32, font: FontType) -> f32 {
        let scale = size / 32.0;
        let avg = match font {
            FontType::SansSerif => self.sans_avg_width,
            FontType::Monospace => self.mono_avg_width,
        };
        text.chars()
            .map(|c| self.advances.get(&(c, font)).copied().unwrap_or(avg) * scale)
            .sum()
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct UiPrimitive {
    pub rect: Vec4,
    pub uv_rect: Vec4,
    pub color: Vec4,
    pub border_color: Vec4,
    pub border_radius: f32,
    pub border_thickness: f32,
    pub shadow_blur: f32,
    /// Draw order: lower layers are drawn first. Backends stable-sort by
    /// this so an overlay's shapes can cover text from a lower layer even
    /// though all text quad is emitted after all shapes.
    pub layer: f32,
    pub shadow_offset: Vec2,
    pub primitive_type: u32,
    pub texture_index: i32,
}

#[derive(Clone)]
pub struct UiTextSpan {
    pub text: String,
    pub color: Vec4,
}

pub struct UiTextCommand {
    pub spans: Vec<UiTextSpan>,
    pub position: Vec2,
    pub size: f32,
    pub font_type: FontType,
    pub disturbed: bool,
    pub layer: f32,
}

struct LayoutContext {
    is_vertical: bool,
    cursor_x: f32,
    cursor_y: f32,
    start_x: f32,
    start_y: f32,
    max_extent_x: f32,
    max_extent_y: f32,
    _padding: f32,
    gap: f32,
}

pub struct UiCanvas {
    pub primitives: Vec<UiPrimitive>,
    pub texts: Vec<UiTextCommand>,
    /// Pending image uploads for this frame. Backends upload new ids only.
    pub images: Vec<UiImage>,
    pub screen_size: Vec2,
    pub scale_factor: f32,
    layout_stack: Vec<LayoutContext>,
    measurer: TextMeasurer,
}

impl UiCanvas {
    pub fn new(screen_size: Vec2, scale_factor: f32, measurer: TextMeasurer) -> Self {
        Self {
            primitives: Vec::with_capacity(4096),
            texts: Vec::with_capacity(1024),
            images: Vec::new(),
            screen_size,
            scale_factor,
            layout_stack: vec![LayoutContext {
                is_vertical: true,
                cursor_x: 0.0,
                cursor_y: 0.0,
                start_x: 0.0,
                start_y: 0.0,
                max_extent_x: 0.0,
                max_extent_y: 0.0,
                _padding: 0.0,
                gap: 0.0,
            }],
            measurer,
        }
    }

    pub fn clear(&mut self) {
        self.primitives.clear();
        self.texts.clear();
        self.images.clear();
        self.layout_stack.clear();
        self.layout_stack.push(LayoutContext {
            is_vertical: true,
            cursor_x: 0.0,
            cursor_y: 0.0,
            start_x: 0.0,
            start_y: 0.0,
            max_extent_x: 0.0,
            max_extent_y: 0.0,
            _padding: 0.0,
            gap: 0.0,
        });
    }

    pub fn measurer(&self) -> &TextMeasurer {
        &self.measurer
    }

    pub fn vertical(&mut self, padding: f32, gap: f32, f: impl FnOnce(&mut Self)) {
        let (cx, cy) = {
            let ctx = self.layout_stack.last().unwrap();
            (ctx.cursor_x, ctx.cursor_y)
        };
        self.layout_stack.push(LayoutContext {
            is_vertical: true,
            cursor_x: cx + padding,
            cursor_y: cy + padding,
            start_x: cx + padding,
            start_y: cy + padding,
            max_extent_x: 0.0,
            max_extent_y: 0.0,
            _padding: padding,
            gap,
        });
        f(self);
        let finished = self.layout_stack.pop().unwrap();
        let total_h = (finished.cursor_y - finished.start_y) + finished._padding;
        let total_w = (finished.max_extent_x - finished.start_x) + finished._padding;
        if let Some(parent) = self.layout_stack.last_mut() {
            if parent.is_vertical {
                parent.cursor_y += total_h + parent.gap;
            } else {
                parent.cursor_x += total_w + parent.gap;
            }
            parent.max_extent_x = parent.max_extent_x.max(parent.cursor_x);
            parent.max_extent_y = parent.max_extent_y.max(parent.cursor_y);
        }
    }

    pub fn horizontal(&mut self, padding: f32, gap: f32, f: impl FnOnce(&mut Self)) {
        let (cx, cy) = {
            let ctx = self.layout_stack.last().unwrap();
            (ctx.cursor_x, ctx.cursor_y)
        };
        self.layout_stack.push(LayoutContext {
            is_vertical: false,
            cursor_x: cx + padding,
            cursor_y: cy + padding,
            start_x: cx + padding,
            start_y: cy + padding,
            max_extent_x: 0.0,
            max_extent_y: 0.0,
            _padding: padding,
            gap,
        });
        f(self);
        let finished = self.layout_stack.pop().unwrap();
        let total_w = (finished.cursor_x - finished.start_x) + finished._padding;
        let total_h = (finished.max_extent_y - finished.start_y) + finished._padding;
        if let Some(parent) = self.layout_stack.last_mut() {
            if parent.is_vertical {
                parent.cursor_y += total_h + parent.gap;
            } else {
                parent.cursor_x += total_w + parent.gap;
            }
            parent.max_extent_x = parent.max_extent_x.max(parent.cursor_x);
            parent.max_extent_y = parent.max_extent_y.max(parent.cursor_y);
        }
    }

    fn allocate(&mut self, w: f32, h: f32) -> (f32, f32) {
        let ctx = self.layout_stack.last_mut().unwrap();
        let x = ctx.cursor_x;
        let y = ctx.cursor_y;
        if ctx.is_vertical {
            ctx.cursor_y += h + ctx.gap;
            ctx.max_extent_x = ctx.max_extent_x.max(x + w);
            ctx.max_extent_y = ctx.cursor_y;
        } else {
            ctx.cursor_x += w + ctx.gap;
            ctx.max_extent_x = ctx.cursor_x;
            ctx.max_extent_y = ctx.max_extent_y.max(y + h);
        }
        (x, y)
    }

    pub fn rect(&mut self, width: f32, height: f32) -> UiRectBuilder<'_> {
        let (x, y) = self.allocate(width, height);
        UiRectBuilder {
            canvas: self,
            primitive: UiPrimitive {
                rect: Vec4::new(x, y, width, height),
                uv_rect: Vec4::new(0.0, 0.0, 1.0, 1.0),
                color: Vec4::new(1.0, 1.0, 1.0, 1.0),
                border_color: Vec4::ZERO,
                border_radius: 0.0,
                border_thickness: 0.0,
                shadow_blur: 0.0,
                layer: 0.0,
                shadow_offset: Vec2::ZERO,
                primitive_type: 0,
                texture_index: -1,
            },
        }
    }

    /// Queue RGBA pixels for upload. Cheap to call repeatedly: backends skip
    /// ids they already uploaded.
    pub fn upload_image(&mut self, id: u32, width: u32, height: u32, rgba: impl Into<Arc<[u8]>>) {
        self.images.push(UiImage { id, width, height, rgba: rgba.into(), generation: 0 });
    }

    /// Queue pixels for an already known image id, replacing its content in
    /// the atlas. `generation` must increase whenever the pixels change.
    pub fn upload_image_frame(
        &mut self,
        id: u32,
        width: u32,
        height: u32,
        rgba: impl Into<Arc<[u8]>>,
        generation: u64,
    ) {
        self.images.push(UiImage { id, width, height, rgba: rgba.into(), generation });
    }

    /// Draw an image previously queued with [`UiCanvas::upload_image`].
    pub fn image(&mut self, id: u32, width: f32, height: f32) -> UiRectBuilder<'_> {
        let (x, y) = self.allocate(width, height);
        UiRectBuilder {
            canvas: self,
            primitive: UiPrimitive {
                rect: Vec4::new(x, y, width, height),
                uv_rect: Vec4::new(0.0, 0.0, 1.0, 1.0),
                color: Vec4::ONE,
                border_color: Vec4::ZERO,
                border_radius: 0.0,
                border_thickness: 0.0,
                shadow_blur: 0.0,
                layer: 0.0,
                shadow_offset: Vec2::ZERO,
                primitive_type: 2,
                texture_index: id as i32,
            },
        }
    }

    pub fn text(&mut self, content: &str, font_size: f32) -> UiTextBuilder<'_> {
        let width = self.measurer.measure(content, font_size, FontType::SansSerif);
        let height = font_size;
        let (x, y) = self.allocate(width, height);
        UiTextBuilder {
            canvas: self,
            spans: vec![UiTextSpan {
                text: content.to_string(),
                color: Vec4::new(1.0, 1.0, 1.0, 1.0),
            }],
            position: Vec2::new(x, y + font_size * 0.8),
            font_size,
            font_type: FontType::SansSerif,
            disturbed: false,
        }
    }

    pub fn text_spans(&mut self, spans: Vec<UiTextSpan>, font_size: f32) -> UiTextBuilder<'_> {        let total_width: f32 = spans.iter()
            .map(|s| self.measurer.measure(&s.text, font_size, FontType::SansSerif))
            .sum();
        let height = font_size;
        let (x, y) = self.allocate(total_width, height);
        UiTextBuilder {
            canvas: self,
            spans,
            position: Vec2::new(x, y + font_size * 0.8),
            font_size,
            font_type: FontType::SansSerif,
            disturbed: false,
        }
    }

    pub fn spacer(&mut self, size: f32) {
        self.allocate(size, size);
    }
}

pub struct UiRectBuilder<'a> {
    canvas: &'a mut UiCanvas,
    primitive: UiPrimitive,
}

impl<'a> UiRectBuilder<'a> {
    pub fn color(mut self, r: f32, g: f32, b: f32, a: f32) -> Self {
        self.primitive.color = Vec4::new(r, g, b, a);
        self
    }

    pub fn radius(mut self, r: f32) -> Self {
        self.primitive.border_radius = r;
        self
    }

    pub fn border(mut self, thickness: f32, r: f32, g: f32, b: f32, a: f32) -> Self {
        self.primitive.border_thickness = thickness;
        self.primitive.border_color = Vec4::new(r, g, b, a);
        self
    }

    pub fn shadow(mut self, blur: f32, dx: f32, dy: f32) -> Self {
        self.primitive.shadow_blur = blur;
        self.primitive.shadow_offset = Vec2::new(dx, dy);
        self
    }

    pub fn draw(self) {
        self.canvas.primitives.push(self.primitive);
    }
}

pub struct UiTextBuilder<'a> {
    canvas: &'a mut UiCanvas,
    spans: Vec<UiTextSpan>,
    position: Vec2,
    font_size: f32,
    font_type: FontType,
    disturbed: bool,
}

impl<'a> UiTextBuilder<'a> {
    pub fn font(mut self, font_type: FontType) -> Self {
        self.font_type = font_type;
        self
    }

    pub fn color(mut self, r: f32, g: f32, b: f32, a: f32) -> Self {
        if self.spans.len() == 1 {
            self.spans[0].color = Vec4::new(r, g, b, a);
        }
        self
    }

    pub fn disturbed(mut self) -> Self {
        self.disturbed = true;
        self
    }

    pub fn draw(self) {
        self.canvas.texts.push(UiTextCommand {
            spans: self.spans,
            position: self.position,
            size: self.font_size,
            font_type: self.font_type,
            disturbed: self.disturbed,
            layer: 0.0,
        });
    }
}
