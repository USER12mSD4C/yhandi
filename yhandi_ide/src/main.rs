#![allow(deprecated)]

use winit::{
    event::{ElementState, Event, MouseScrollDelta, WindowEvent},
    event_loop::ControlFlow,
    keyboard::{Key, ModifiersState, NamedKey},
};
use std::time::Instant;
use yhandi_engine::backend::RenderBackend;
use yhandi_engine::ui::{FontType, UiCanvas};
use yhandi_ide::editor::TextEditor;
use yhandi_ide::terminal::TerminalState;

#[derive(PartialEq)]
enum Focus {
    Editor,
    Terminal,
}

fn ensure_nixos_env() {
    // Если мы уже в re-exec, выходим
    if std::env::var("YHANDI_REEXECUTED").is_ok() {
        return;
    }

    let current_ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
    let nix_expr = r#"with import <nixpkgs> {}; lib.makeLibraryPath [ pkgs.wayland pkgs.libX11 pkgs.vulkan-loader pkgs.libGL pkgs.libxkbcommon pkgs.libXcursor pkgs.libXrandr pkgs.libXi ]"#;
    
    let output = std::process::Command::new("nix")
        .args(["eval", "--impure", "--expr", nix_expr])
        .output();

    let mut new_ld = current_ld.clone();
    let mut need_reexec = false;

    if let Ok(output) = output {
        if output.status.success() {
            let nix_ld_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !nix_ld_path.is_empty() && !current_ld.contains(&nix_ld_path) {
                new_ld = nix_ld_path;
                if !current_ld.is_empty() {
                    new_ld.push(':');
                    new_ld.push_str(&current_ld);
                }
                need_reexec = true;
            }
        }
    }

    if !need_reexec {
        let nix_paths = [
            "/run/current-system/sw/lib",
            "/run/opengl-driver/lib",
            "/nix/var/nix/profiles/default/lib",
        ];
        for path in &nix_paths {
            if std::path::Path::new(path).exists() && !current_ld.contains(path) {
                need_reexec = true;
                if !new_ld.is_empty() { new_ld.push(':'); }
                new_ld.push_str(path);
            }
        }
    }

    if need_reexec {
        eprintln!("[yhandi] Detected NixOS. Re-executing with dynamic LD_LIBRARY_PATH and X11 (Xwayland) backend...");
        let exe = std::env::current_exe().expect("Failed to get current exe path");
        let mut cmd = std::process::Command::new(&exe);
        cmd.env("LD_LIBRARY_PATH", &new_ld);
        cmd.env("YHANDI_REEXECUTED", "1");
        // Принудительно используем X11. На NixOS это автоматически использует Xwayland, 
        // что на 100% надежно обходит баги dlopen в winit для Wayland.
        cmd.env("WINIT_UNIX_BACKEND", "x11");
        cmd.env_remove("WAYLAND_DISPLAY");
        for arg in std::env::args().skip(1) {
            cmd.arg(arg);
        }
        let status = cmd.status().expect("Failed to re-exec");
        std::process::exit(status.code().unwrap_or(1));
    }
}

fn main() {
    ensure_nixos_env();
    env_logger::init();
    let event_loop = winit::event_loop::EventLoop::new().unwrap();

    let (mut backend, window) = yhandi_engine::backend::vulkan::VulkanBackend::new(&event_loop, "yhandi-ide").unwrap();
    let measurer = backend.create_measurer();

    let mut mouse_position: Option<glam::Vec2> = None;
    let mut mouse_clicked = false;
    let mut is_dragging = false;
    let mut current_modifiers = ModifiersState::empty();
    let mut open_menu: Option<usize> = None;
    let start_time = Instant::now();
    let mut focus = Focus::Editor;
    let mut terminal = TerminalState::new();
    let editor = TextEditor::new("untitled", "");
    let mut editors = vec![editor];
    let mut active_editor = 0;

    event_loop.set_control_flow(ControlFlow::Poll);
    event_loop
        .run(move |event, elwt| match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => elwt.exit(),
                WindowEvent::Resized(size) => {
                    if size.width > 0 && size.height > 0 {
                        backend.resize(size.width, size.height).unwrap();
                    }
                }
                WindowEvent::ModifiersChanged(new_mods) => {
                    current_modifiers = new_mods.state();
                }
                WindowEvent::CursorMoved { position, .. } => {
                    let scale = window.scale_factor() as f32;
                    let pos = glam::Vec2::new(position.x as f32 / scale, position.y as f32 / scale);
                    mouse_position = Some(pos);
                    if is_dragging && focus == Focus::Editor {
                        let screen_size = backend.get_screen_size() / scale;
                        editors[active_editor].handle_mouse_drag(
                            pos,
                            300.0,
                            65.0,
                            screen_size.x - 300.0,
                            screen_size.y - 285.0,
                            &measurer,
                        );
                    } else if is_dragging && focus == Focus::Terminal {
                        let screen_size = backend.get_screen_size() / scale;
                        let term_char_width = measurer.measure("A", 14.0, FontType::Monospace);
                        terminal.handle_mouse_drag(
                            pos,
                            300.0,
                            screen_size.y - 220.0,
                            screen_size.x - 300.0,
                            220.0,
                            term_char_width,
                        );
                    }
                }
                WindowEvent::CursorLeft { .. } => mouse_position = None,
                WindowEvent::MouseInput {
                    state,
                    button: winit::event::MouseButton::Left,
                    ..
                } => {
                    let pressed = state == ElementState::Pressed;
                    let prev_clicked = mouse_clicked;
                    mouse_clicked = pressed;
                    is_dragging = pressed;
                    if !pressed { is_dragging = false; }
                    if mouse_clicked && !prev_clicked {
                        let scale = window.scale_factor() as f32;
                        let screen_size = backend.get_screen_size() / scale;
                        if let Some(pos) = mouse_position {
                            if pos.y < 35.0 {
                                focus = Focus::Editor;
                                let menus = ["File", "Edit", "Selection", "View", "Terminal"];
                                let mut mx = 15.0;
                                for (i, _m) in menus.iter().enumerate() {
                                    let text_w = _m.len() as f32 * 8.0 + 20.0;
                                    if pos.x >= mx && pos.x < mx + text_w {
                                        open_menu = if open_menu == Some(i) { None } else { Some(i) };
                                        break;
                                    }
                                    mx += text_w;
                                }
                            } else if open_menu.is_some() {
                                let menus = ["File", "Edit", "Selection", "View", "Terminal"];
                                let idx = open_menu.unwrap();
                                let m = menus[idx];
                                let items: Vec<&str> = match m {
                                    "File" => vec!["Open File", "Open Folder", "Save"],
                                    "Edit" => vec!["Undo", "Redo", "Cut", "Copy", "Paste"],
                                    "Selection" => vec!["Select All", "Expand Selection"],
                                    "View" => vec!["Toggle Sidebar", "Toggle Terminal"],
                                    "Terminal" => vec!["New Terminal", "Split Terminal"],
                                    _ => vec![],
                                };
                                let mut mx = 15.0;
                                for (i, _m) in menus.iter().enumerate() {
                                    let text_w = _m.len() as f32 * 8.0 + 20.0;
                                    if i == idx { break; }
                                    mx += text_w;
                                }
                                let mut clicked_item = false;
                                for (j, item) in items.iter().enumerate() {
                                    let item_y = 35.0 + j as f32 * 25.0;
                                    let item_h = 25.0;
                                    let item_w = 150.0;
                                    if pos.x >= mx && pos.x < mx + item_w && pos.y >= item_y && pos.y < item_y + item_h {
                                        clicked_item = true;
                                        match item {
                                            &"Open File" => {
                                                if let Some(file_path) = rfd::FileDialog::new().pick_file() {
                                                    if let Ok(content) = std::fs::read_to_string(&file_path) {
                                                        editors.push(TextEditor::new(&file_path.to_string_lossy(), &content));
                                                        active_editor = editors.len() - 1;
                                                    }
                                                }
                                            }
                                            &"Open Folder" => {
                                                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                                    editors.clear();
                                                    if let Ok(entries) = std::fs::read_dir(&dir) {
                                                        for entry in entries.flatten() {
                                                            if let Ok(file_type) = entry.file_type() {
                                                                if file_type.is_file() {
                                                                    let path = entry.path();
                                                                    if let Ok(content) = std::fs::read_to_string(&path) {
                                                                        editors.push(TextEditor::new(&path.to_string_lossy(), &content));
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                    if editors.is_empty() { editors.push(TextEditor::new("untitled", "")); }
                                                    active_editor = 0;
                                                }
                                            }
                                            &"Save" => {
                                                let _ = std::fs::write(&editors[active_editor].file_path, editors[active_editor].get_text());
                                            }
                                            _ => {}
                                        }
                                        open_menu = None;
                                        break;
                                    }
                                }
                                if !clicked_item { open_menu = None; }
                            } else if pos.y >= 35.0 && pos.y < 65.0 && pos.x >= 300.0 {
                                focus = Focus::Editor;
                                let mut tab_x = 300.0;
                                for (i, _ed) in editors.iter().enumerate() {
                                    let tab_w = 150.0;
                                    if pos.x >= tab_x && pos.x < tab_x + tab_w {
                                        let close_x = tab_x + tab_w - 25.0;
                                        if pos.x >= close_x && pos.x < tab_x + tab_w {
                                            if editors.len() > 1 {
                                                editors.remove(i);
                                                if active_editor >= editors.len() { active_editor = editors.len() - 1; }
                                            } else {
                                                editors[0] = TextEditor::new("untitled", "");
                                                active_editor = 0;
                                            }
                                        } else {
                                            active_editor = i;
                                        }
                                        break;
                                    }
                                    tab_x += tab_w;
                                }
                            } else if pos.y > screen_size.y - 220.0 {
                                focus = Focus::Terminal;
                                let term_char_width = measurer.measure("A", 14.0, FontType::Monospace);
                                terminal.handle_mouse_down(pos, 300.0, screen_size.y - 220.0, screen_size.x - 300.0, 220.0, term_char_width, current_modifiers.shift_key());
                            } else {
                                focus = Focus::Editor;
                                editors[active_editor].handle_mouse_down(pos, 300.0, 65.0, screen_size.x - 300.0, screen_size.y - 285.0, &measurer, current_modifiers.shift_key());
                            }
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let scale = window.scale_factor() as f32;
                    let scroll_amount = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y * 40.0,
                        MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / scale,
                    };
                    if focus == Focus::Editor {
                        let screen_size = backend.get_screen_size() / scale;
                        editors[active_editor].handle_scroll(scroll_amount, screen_size.y - 285.0);
                    }
                }
                WindowEvent::KeyboardInput { event: key_event, .. } => {
                    if key_event.state == ElementState::Pressed {
                        let ctrl = current_modifiers.control_key();
                        let shift = current_modifiers.shift_key();
                        let key = &key_event.logical_key;
                        if focus == Focus::Terminal {
                            let mut handled = false;
                            if ctrl && shift {
                                if let Key::Character(c) = key { if c == "c" { terminal.copy_selection(); handled = true; } }
                            } else if ctrl && !shift {
                                if let Key::Character(c) = key {
                                    if c == "c" { let _ = terminal.tx_in.send("\x03".to_string()); handled = true; }
                                    else if c == "s" { let _ = std::fs::write(&editors[active_editor].file_path, editors[active_editor].get_text()); handled = true; }
                                }
                            }
                            if !handled {
                                let chars_to_send = match key {
                                    Key::Named(NamedKey::Backspace) => "\x08".to_string(),
                                    Key::Named(NamedKey::Enter) => "\r".to_string(),
                                    Key::Named(NamedKey::Space) => " ".to_string(),
                                    Key::Named(NamedKey::Tab) => "\t".to_string(),
                                    Key::Named(NamedKey::ArrowLeft) => "\x1B[D".to_string(),
                                    Key::Named(NamedKey::ArrowRight) => "\x1B[C".to_string(),
                                    Key::Named(NamedKey::ArrowUp) => "\x1B[A".to_string(),
                                    Key::Named(NamedKey::ArrowDown) => "\x1B[B".to_string(),
                                    Key::Character(c) => {
                                        if c.chars().count() == 1 {
                                            let ch = c.chars().next().unwrap();
                                            if !ch.is_control() { ch.to_string() } else { String::new() }
                                        } else { String::new() }
                                    }
                                    _ => String::new(),
                                };
                                if !chars_to_send.is_empty() { let _ = terminal.tx_in.send(chars_to_send); }
                            }
                        } else {
                            editors[active_editor].handle_key(key, &current_modifiers);
                            if ctrl && shift {
                                if let Key::Character(c) = key {
                                    if c == "S" || c == "s" { let _ = std::fs::write(&editors[active_editor].file_path, editors[active_editor].get_text()); }
                                }
                            }
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    let scale = window.scale_factor() as f32;
                    let screen_size = backend.get_screen_size() / scale;
                    let mut canvas = UiCanvas::new(screen_size, scale, measurer.clone());

                    canvas.vertical(0.0, 0.0, |ui| {
                        ui.rect(screen_size.x, 35.0).color(0.15, 0.15, 0.17, 1.0).draw();
                        ui.rect(screen_size.x, screen_size.y - 35.0).color(0.05, 0.05, 0.06, 1.0).draw();
                    });

                    canvas.horizontal(0.0, 0.0, |ui| {
                        ui.vertical(0.0, 0.0, |ui| {
                            ui.rect(300.0, screen_size.y).color(0.08, 0.08, 0.09, 1.0).shadow(15.0, 5.0, 0.0).draw();
                        });
                        ui.vertical(0.0, 0.0, |ui| {
                            ui.rect(screen_size.x - 300.0, 30.0).color(0.15, 0.15, 0.17, 1.0).draw();
                            ui.rect(screen_size.x - 300.0, screen_size.y - 285.0).color(0.05, 0.05, 0.06, 1.0).draw();
                            ui.rect(screen_size.x - 300.0, 220.0).color(0.03, 0.03, 0.04, 1.0).draw();
                        });
                    });

                    let menus = ["File", "Edit", "Selection", "View", "Terminal"];
                    let mut mx = 15.0;
                    for (i, m) in menus.iter().enumerate() {
                        let text_w = m.len() as f32 * 8.0 + 20.0;
                        let is_hover = mouse_position.map_or(false, |p| p.x >= mx && p.x < mx + text_w && p.y >= 0.0 && p.y < 35.0);
                        if is_hover || open_menu == Some(i) { canvas.rect(text_w, 35.0).color(0.2, 0.2, 0.22, 1.0).draw(); }
                        canvas.text(m, 14.0).font(FontType::SansSerif).color(0.9, 0.9, 0.9, 1.0).draw();
                        mx += text_w;
                    }

                    if let Some(idx) = open_menu {
                        let m = menus[idx];
                        let items: Vec<&str> = match m {
                            "File" => vec!["Open File", "Open Folder", "Save"],
                            "Edit" => vec!["Undo", "Redo", "Cut", "Copy", "Paste"],
                            "Selection" => vec!["Select All", "Expand Selection"],
                            "View" => vec!["Toggle Sidebar", "Toggle Terminal"],
                            "Terminal" => vec!["New Terminal", "Split Terminal"],
                            _ => vec![],
                        };
                        let mut mx = 15.0;
                        for (i, _m) in menus.iter().enumerate() {
                            let text_w = _m.len() as f32 * 8.0 + 20.0;
                            if i == idx { break; }
                            mx += text_w;
                        }
                        let item_w = 150.0;
                        let menu_h = items.len() as f32 * 25.0;
                        canvas.rect(item_w, menu_h).color(0.15, 0.15, 0.17, 1.0).border(1.0, 0.3, 0.3, 0.32, 1.0).draw();
                        for (j, item) in items.iter().enumerate() {
                            let item_h = 25.0;
                            let is_hover = mouse_position.map_or(false, |p| {
                                let item_y = 35.0 + j as f32 * 25.0;
                                p.x >= mx && p.x < mx + item_w && p.y >= item_y && p.y < item_y + item_h
                            });
                            if is_hover { canvas.rect(item_w, item_h).color(0.2, 0.6, 1.0, 1.0).draw(); }
                            canvas.text(item, 14.0).font(FontType::SansSerif).color(0.9, 0.9, 0.9, 1.0).draw();
                        }
                    }

                    canvas.text("EXPLORER", 12.0).font(FontType::SansSerif).color(0.5, 0.5, 0.5, 1.0).draw();

                    let mut fy = 75.0;
                    for (i, ed) in editors.iter().enumerate() {
                        let item_h = 24.0;
                        let mut bg_color = glam::Vec4::new(0.08, 0.08, 0.09, 1.0);
                        if let Some(pos) = mouse_position {
                            if open_menu.is_none() && pos.x >= 0.0 && pos.x <= 300.0 && pos.y >= fy && pos.y < fy + item_h {
                                bg_color = glam::Vec4::new(0.2, 0.2, 0.22, 1.0);
                                if mouse_clicked { active_editor = i; mouse_clicked = false; }
                            }
                        }
                        if i == active_editor { bg_color = glam::Vec4::new(0.2, 0.6, 1.0, 1.0); }
                        if bg_color != glam::Vec4::new(0.08, 0.08, 0.09, 1.0) { canvas.rect(300.0, item_h).color(bg_color.x, bg_color.y, bg_color.z, bg_color.w).draw(); }
                        canvas.text(&format!("  {}", ed.file_name), 14.0).font(FontType::Monospace).color(0.9, 0.9, 0.9, 1.0).draw();
                        fy += item_h;
                    }

                    let mut tab_x = 300.0;
                    for (i, ed) in editors.iter().enumerate() {
                        let tab_w = 150.0;
                        let is_active = i == active_editor;
                        let is_hover = mouse_position.map_or(false, |p| p.x >= tab_x && p.x < tab_x + tab_w && p.y >= 35.0 && p.y < 65.0);
                        let bg = if is_active { glam::Vec4::new(0.05, 0.05, 0.06, 1.0) } else if is_hover { glam::Vec4::new(0.2, 0.2, 0.22, 1.0) } else { glam::Vec4::new(0.15, 0.15, 0.17, 1.0) };
                        canvas.rect(tab_w, 30.0).color(bg.x, bg.y, bg.z, bg.w).draw();
                        let text_color = if is_active { glam::Vec4::new(0.9, 0.9, 0.9, 1.0) } else { glam::Vec4::new(0.5, 0.5, 0.5, 1.0) };
                        canvas.text(&ed.file_name, 14.0).font(FontType::SansSerif).color(text_color.x, text_color.y, text_color.z, text_color.w).draw();
                        let close_color = if is_active { glam::Vec4::new(0.9, 0.9, 0.9, 1.0) } else { glam::Vec4::new(0.5, 0.5, 0.5, 1.0) };
                        canvas.text("x", 14.0).font(FontType::SansSerif).color(close_color.x, close_color.y, close_color.z, close_color.w).draw();
                        tab_x += tab_w;
                    }

                    let time_sec = start_time.elapsed().as_secs_f32();
                    editors[active_editor].draw(&mut canvas, 300.0, 65.0, screen_size.x - 300.0, screen_size.y - 285.0, &measurer, focus == Focus::Editor, time_sec);

                    let term_char_width = measurer.measure("A", 14.0, FontType::Monospace);
                    terminal.draw(&mut canvas, 300.0, screen_size.y - 220.0, screen_size.x - 300.0, 220.0, term_char_width, focus == Focus::Terminal);

                    backend.draw_frame(&canvas).unwrap();
                }
                _ => {}
            },
            Event::AboutToWait => window.request_redraw(),
            _ => {}
        })
        .unwrap();
}
