# yhandi

An immediate-mode UI engine for Rust. The application records a frame as a
flat list of primitives (rounded rectangles, borders, circles, images) and text
commands; the renderer batches them and draws with **Vulkan** or **OpenGL**.

## Crates

- `yhandi_engine` - canvas API, text layout, font atlas, image atlas, and the
  Vulkan/OpenGL backends.
- `yhandi_ide` - a small demo/editor built on the engine.

## Features

- Retained-free immediate mode: layout is plain rectangles, no widget tree.
- Real Unicode text: multi-font fallback atlas covering Latin, Greek,
  Cyrillic, Hebrew, Arabic, Devanagari, Thai, Armenian, Georgian, kana, CJK,
  Hangul, punctuation, symbols and icon fonts such as Material Symbols.
- Per-glyph advances and ink bounds exposed to the app for accurate layout.
- Packed RGBA image atlas with generation-tracked updates (video frames).
- Layered draw order for overlays on top of text.
- Vulkan and OpenGL backends over one `RenderBackend` trait.
- Headless-testable: `UiCanvas` records everything, so UI logic can be tested
  without a display.

## Build

Requirements: Rust, `glslc` (shaderc) for the shaders, Vulkan or OpenGL
drivers, and X11/Wayland.

```sh
cargo build --release
cargo test
```

## Used by

- [wcord](https://github.com/USER12mSD4C/wcord) - a native Discord client.
