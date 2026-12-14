pub mod vulkan;
pub mod opengl;

/// Edge of the RGBA atlas shared by every application image. Large enough
/// for a full-window image viewer (1536x1536x4 = 9 MiB).
pub const IMAGE_ATLAS_SIZE: u32 = 1536;

use crate::ui::{TextMeasurer, UiCanvas, UiPrimitive};
use glam::{Vec2, Vec4};
use std::collections::HashMap;

/// Packs application textures into one RGBA atlas so the shader only needs a
/// single image sampler. Entries are cached by id; ids must identify content
/// (hash the URL or pixels), because the same id is never re-uploaded.
pub struct ImageAtlas {
    size: u32,
    next_x: u32,
    next_y: u32,
    row_height: u32,
    entries: HashMap<u32, AtlasEntry>,
}

#[derive(Clone, Copy)]
struct AtlasEntry {
    uv: Vec4,
    x: u32,
    y: u32,
}

pub struct AtlasSlot {
    pub uv: Vec4,
    pub x: u32,
    pub y: u32,
    /// True when the caller must upload pixels for this slot.
    pub fresh: bool,
}

const IMAGE_PADDING: u32 = 1;

impl ImageAtlas {
    pub fn new(size: u32) -> Self {
        Self {
            size,
            next_x: 0,
            next_y: 0,
            row_height: 0,
            entries: HashMap::new(),
        }
    }

    pub fn uv(&self, id: u32) -> Option<Vec4> {
        self.entries.get(&id).map(|entry| entry.uv)
    }

    /// Reserve a slot for an image. Returns None if it can never fit.
    pub fn insert(&mut self, id: u32, width: u32, height: u32) -> Option<AtlasSlot> {
        if let Some(entry) = self.entries.get(&id) {
            return Some(AtlasSlot { uv: entry.uv, x: entry.x, y: entry.y, fresh: false });
        }
        if width == 0 || height == 0 || width + IMAGE_PADDING * 2 > self.size || height + IMAGE_PADDING * 2 > self.size {
            return None;
        }
        if let Some(slot) = self.try_allocate(id, width, height) {
            return Some(slot);
        }
        // Atlas full: forget everything and start over. Callers re-upload
        // visible images every frame, so this heals immediately.
        self.entries.clear();
        self.next_x = 0;
        self.next_y = 0;
        self.row_height = 0;
        self.try_allocate(id, width, height)
    }

    fn try_allocate(&mut self, id: u32, width: u32, height: u32) -> Option<AtlasSlot> {
        let w = width + IMAGE_PADDING * 2;
        let h = height + IMAGE_PADDING * 2;
        if self.next_x + w > self.size {
            self.next_x = 0;
            self.next_y += self.row_height;
            self.row_height = 0;
        }
        if self.next_y + h > self.size {
            return None;
        }
        let x = self.next_x + IMAGE_PADDING;
        let y = self.next_y + IMAGE_PADDING;
        self.next_x += w;
        self.row_height = self.row_height.max(h);
        let uv = Vec4::new(
            x as f32 / self.size as f32,
            y as f32 / self.size as f32,
            (x + width) as f32 / self.size as f32,
            (y + height) as f32 / self.size as f32,
        );
        self.entries.insert(id, AtlasEntry { uv, x, y });
        Some(AtlasSlot { uv, x, y, fresh: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_atlas_packs_and_dedupes() {
        let mut atlas = ImageAtlas::new(64);
        let a = atlas.insert(1, 16, 16).unwrap();
        assert!(a.fresh);
        let b = atlas.insert(1, 16, 16).unwrap();
        assert!(!b.fresh);
        assert_eq!(a.uv, b.uv);
        let c = atlas.insert(2, 16, 16).unwrap();
        assert!(c.fresh);
        assert_ne!(a.uv, c.uv);
    }

    #[test]
    fn image_atlas_rejects_oversized() {
        let mut atlas = ImageAtlas::new(64);
        assert!(atlas.insert(1, 200, 10).is_none());
        assert!(atlas.insert(2, 0, 10).is_none());
    }

    #[test]
    fn layers_restore_painters_order() {
        use bytemuck::Zeroable;
        let mut shape0 = UiPrimitive::zeroed();
        shape0.layer = 0.0;
        shape0.primitive_type = 0;
        let mut text0 = UiPrimitive::zeroed();
        text0.layer = 0.0;
        text0.primitive_type = 1;
        let mut overlay = UiPrimitive::zeroed();
        overlay.layer = 1.0;
        overlay.primitive_type = 0;
        let mut primitives = vec![shape0, overlay, text0];
        sort_primitives_by_layer(&mut primitives);
        let kinds: Vec<_> = primitives.iter().map(|p| (p.layer, p.primitive_type)).collect();
        assert_eq!(kinds, vec![(0.0, 0), (0.0, 1), (1.0, 0)]);
    }

    #[test]
    fn image_atlas_wraps_to_next_row() {
        let mut atlas = ImageAtlas::new(40);
        let a = atlas.insert(1, 30, 10).unwrap();
        let b = atlas.insert(2, 30, 10).unwrap();
        assert!(b.y > a.y);
    }
}

/// Restore painter's order across layers. Text quads are appended after all
/// shapes, so without this an overlay's shapes could never cover text drawn
/// earlier in the frame. The sort is stable: within one layer shapes stay
/// before text and both keep their submission order.
pub fn sort_primitives_by_layer(primitives: &mut [UiPrimitive]) {
    primitives.sort_by(|a, b| a.layer.partial_cmp(&b.layer).unwrap_or(std::cmp::Ordering::Equal));
}

pub trait RenderBackend {
    /// Create the backend and its window. `app_name` becomes the
    /// Wayland app-id (and X11 WM_CLASS), so compositors can identify
    /// and theme the window per application.
    fn new(event_loop: &winit::event_loop::EventLoop<()>, app_name: &str) -> Result<(Self, winit::window::Window), Box<dyn std::error::Error>> where Self: Sized;
    fn resize(&mut self, width: u32, height: u32) -> Result<(), Box<dyn std::error::Error>>;
    fn draw_frame(&mut self, canvas: &UiCanvas) -> Result<(), Box<dyn std::error::Error>>;
    fn get_screen_size(&self) -> Vec2;
    fn create_measurer(&self) -> TextMeasurer;
}
