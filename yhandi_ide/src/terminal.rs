use yhandi_engine::ui::{FontType, UiCanvas, UiTextSpan};
use glam::Vec4;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::Read;
use std::sync::mpsc;
use std::thread;

#[derive(PartialEq)]
enum AnsiState {
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

pub struct TerminalState {
    pub lines: Vec<Vec<UiTextSpan>>,
    pub tx_in: mpsc::Sender<String>,
    rx_out: mpsc::Receiver<String>,
    current_color: Vec4,
    current_line: Vec<UiTextSpan>,
    ansi_state: AnsiState,
    ansi_params: Vec<u32>,
    ansi_current_param: u32,
    pub select_start: Option<(usize, usize)>,
    pub select_end: Option<(usize, usize)>,
    _master: Option<Box<dyn MasterPty + Send>>,
    _child: Option<Box<dyn Child + Send + Sync>>,
}

impl TerminalState {
    pub fn new() -> Self {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("bash");
        cmd.arg("-i");
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let (tx_out, rx_out) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let s = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx_out.send(s);
            }
        });
        let (tx_in, rx_in) = mpsc::channel::<String>();
        thread::spawn(move || {
            let mut writer = writer;
            while let Ok(cmd) = rx_in.recv() {
                let _ = std::io::Write::write_all(&mut writer, cmd.as_bytes());
                let _ = std::io::Write::flush(&mut writer);
            }
        });
        Self {
            lines: Vec::new(),
            tx_in,
            rx_out,
            current_color: Vec4::new(0.9, 0.9, 0.9, 1.0),
            current_line: Vec::new(),
            ansi_state: AnsiState::Normal,
            ansi_params: Vec::new(),
            ansi_current_param: 0,
            select_start: None,
            select_end: None,
            _master: Some(pair.master),
            _child: Some(child),
        }
    }

    pub fn update(&mut self) {
        while let Ok(s) = self.rx_out.try_recv() {
            for c in s.chars() {
                self.process_char(c);
            }
        }
    }

    fn process_char(&mut self, c: char) {
        match self.ansi_state {
            AnsiState::Normal => {
                if c == '\x1B' {
                    self.ansi_state = AnsiState::Esc;
                } else if c == '\n' {
                    let line = std::mem::take(&mut self.current_line);
                    self.lines.push(line);
                } else if c == '\r' {
                    self.current_line.clear();
                } else if c == '\x08' {
                    if let Some(last_span) = self.current_line.last_mut() {
                        last_span.text.pop();
                        if last_span.text.is_empty() {
                            self.current_line.pop();
                        }
                    }
                } else if !c.is_control() {
                    self.append_char(c);
                }
            }
            AnsiState::Esc => match c {
                '[' => {
                    self.ansi_state = AnsiState::Csi;
                    self.ansi_params.clear();
                    self.ansi_current_param = 0;
                }
                ']' => {
                    self.ansi_state = AnsiState::Osc;
                }
                _ => self.ansi_state = AnsiState::Normal,
            },
            AnsiState::Csi => {
                if c == '?' {
                } else if c.is_digit(10) {
                    self.ansi_current_param = self.ansi_current_param * 10 + c.to_digit(10).unwrap();
                } else if c == ';' {
                    self.ansi_params.push(self.ansi_current_param);
                    self.ansi_current_param = 0;
                } else {
                    match c {
                        'm' => {
                            self.ansi_params.push(self.ansi_current_param);
                            self.apply_ansi_sgr();
                        }
                        'J' => {
                            self.ansi_params.push(self.ansi_current_param);
                            let mode = self.ansi_params.get(0).copied().unwrap_or(0);
                            if mode == 2 || mode == 3 {
                                self.lines.clear();
                                self.current_line.clear();
                            }
                        }
                        'H' | 'K' => {
                            self.current_line.clear();
                        }
                        _ => {}
                    }
                    self.ansi_state = AnsiState::Normal;
                    self.ansi_params.clear();
                    self.ansi_current_param = 0;
                }
            }
            AnsiState::Osc => {
                if c == '\x07' {
                    self.ansi_state = AnsiState::Normal;
                } else if c == '\x1B' {
                    self.ansi_state = AnsiState::OscEsc;
                }
            }
            AnsiState::OscEsc => {
                if c == '\\' {
                    self.ansi_state = AnsiState::Normal;
                } else {
                    self.ansi_state = AnsiState::Osc;
                }
            }
        }
    }

    fn append_char(&mut self, c: char) {
        if let Some(last_span) = self.current_line.last_mut() {
            if last_span.color == self.current_color {
                last_span.text.push(c);
                return;
            }
        }
        self.current_line.push(UiTextSpan {
            text: c.to_string(),
            color: self.current_color,
        });
    }

    fn apply_ansi_sgr(&mut self) {
        if self.ansi_params.is_empty() {
            self.current_color = Vec4::new(0.9, 0.9, 0.9, 1.0);
            return;
        }
        for &param in &self.ansi_params {
            match param {
                0 => self.current_color = Vec4::new(0.9, 0.9, 0.9, 1.0),
                30 => self.current_color = Vec4::new(0.1, 0.1, 0.1, 1.0),
                31 => self.current_color = Vec4::new(0.9, 0.3, 0.3, 1.0),
                32 => self.current_color = Vec4::new(0.3, 0.9, 0.3, 1.0),
                33 => self.current_color = Vec4::new(0.9, 0.9, 0.3, 1.0),
                34 => self.current_color = Vec4::new(0.3, 0.6, 0.9, 1.0),
                35 => self.current_color = Vec4::new(0.9, 0.3, 0.9, 1.0),
                36 => self.current_color = Vec4::new(0.3, 0.9, 0.9, 1.0),
                37 => self.current_color = Vec4::new(0.9, 0.9, 0.9, 1.0),
                90 => self.current_color = Vec4::new(0.5, 0.5, 0.5, 1.0),
                91 => self.current_color = Vec4::new(1.0, 0.4, 0.4, 1.0),
                92 => self.current_color = Vec4::new(0.4, 1.0, 0.4, 1.0),
                93 => self.current_color = Vec4::new(1.0, 1.0, 0.4, 1.0),
                94 => self.current_color = Vec4::new(0.4, 0.6, 1.0, 1.0),
                95 => self.current_color = Vec4::new(1.0, 0.4, 1.0, 1.0),
                96 => self.current_color = Vec4::new(0.4, 1.0, 1.0, 1.0),
                97 => self.current_color = Vec4::new(1.0, 1.0, 1.0, 1.0),
                _ => {}
            }
        }
    }

    pub fn get_selection_bounds(&self) -> Option<((usize, usize), (usize, usize))> {
        let rs = self.select_start?;
        let re = self.select_end?;
        if rs > re {
            Some((re, rs))
        } else {
            Some((rs, re))
        }
    }

    pub fn handle_mouse_down(
        &mut self,
        pos: glam::Vec2,
        x: f32,
        y: f32,
        _w: f32,
        h: f32,
        char_width: f32,
        shift: bool,
    ) {
        let line_height = 20.0;
        let top_offset = y + 20.0;
        let total_lines = self.lines.len() + 1;
        let max_lines = ((h - 10.0) / line_height) as usize;
        let start_idx = if total_lines > max_lines {
            total_lines - max_lines
        } else {
            0
        };
        let rel_y = pos.y - top_offset;
        if rel_y >= 0.0 {
            let row = start_idx + (rel_y / line_height) as usize;
            let col = ((pos.x - (x + 10.0)) / char_width).max(0.0) as usize;
            if row < self.lines.len() {
                let max_col = self.lines[row].iter().map(|s| s.text.chars().count()).sum();
                let col = col.min(max_col);
                if !shift {
                    self.select_start = Some((row, col));
                }
                self.select_end = Some((row, col));
            }
        }
    }

    pub fn handle_mouse_drag(
        &mut self,
        pos: glam::Vec2,
        x: f32,
        y: f32,
        _w: f32,
        h: f32,
        char_width: f32,
    ) {
        let line_height = 20.0;
        let top_offset = y + 20.0;
        let total_lines = self.lines.len() + 1;
        let max_lines = ((h - 10.0) / line_height) as usize;
        let start_idx = if total_lines > max_lines {
            total_lines - max_lines
        } else {
            0
        };
        let rel_y = pos.y - top_offset;
        if rel_y >= 0.0 {
            let row = start_idx + (rel_y / line_height) as usize;
            let col = ((pos.x - (x + 10.0)) / char_width).max(0.0) as usize;
            if row < self.lines.len() {
                let max_col = self.lines[row].iter().map(|s| s.text.chars().count()).sum();
                let col = col.min(max_col);
                self.select_end = Some((row, col));
            }
        }
    }

    pub fn copy_selection(&self) {
        if let Some(((rs, cs), (re, ce))) = self.get_selection_bounds() {
            let mut text = String::new();
            if rs == re {
                let mut count = 0;
                for span in &self.lines[rs] {
                    let len = span.text.chars().count();
                    if count + len > cs && count < ce {
                        let start = cs.saturating_sub(count);
                        let end = (ce - count).min(len);
                        let chars: Vec<char> = span.text.chars().collect();
                        text.push_str(&chars[start..end].iter().collect::<String>());
                    }
                    count += len;
                }
            } else {
                let mut count = 0;
                for span in &self.lines[rs] {
                    let len = span.text.chars().count();
                    if count + len > cs {
                        let start = cs.saturating_sub(count);
                        let chars: Vec<char> = span.text.chars().collect();
                        text.push_str(&chars[start..].iter().collect::<String>());
                    }
                    count += len;
                }
                text.push('\n');
                for i in (rs + 1)..re {
                    for span in &self.lines[i] {
                        text.push_str(&span.text);
                    }
                    text.push('\n');
                }
                count = 0;
                for span in &self.lines[re] {
                    let len = span.text.chars().count();
                    if count < ce {
                        let end = (ce - count).min(len);
                        let chars: Vec<char> = span.text.chars().collect();
                        text.push_str(&chars[..end].iter().collect::<String>());
                    }
                    count += len;
                }
            }
            if let Ok(mut clipboard) = arboard::Clipboard::new() {
                let _ = clipboard.set_text(text);
            }
        }
    }

    pub fn draw(
        &mut self,
        canvas: &mut UiCanvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        char_width: f32,
        is_focused: bool,
    ) {
        self.update();
        canvas.rect(w, h).color(0.03, 0.03, 0.04, 1.0).draw();
        let line_height = 20.0;
        let max_lines = ((h - 10.0) / line_height) as usize;
        let total_lines = self.lines.len() + 1;
        let start_idx = if total_lines > max_lines {
            total_lines - max_lines
        } else {
            0
        };
        let mut current_y = y + 20.0;
        let sel = self.get_selection_bounds();
        if self.lines.is_empty() && self.current_line.is_empty() {
            canvas.text("Terminal starting...", 14.0)
                .font(FontType::Monospace)
                .color(0.5, 0.5, 0.5, 1.0)
                .draw();
        }
        for i in start_idx..self.lines.len() {
            let line = &self.lines[i];
            let _ey = current_y - 16.0;
            if let Some(((rs, cs), (re, ce))) = sel {
                if i >= rs && i <= re {
                    let mut sel_x_start = x + 10.0;
                    let mut sel_x_end = x + 10.0;
                    let mut char_count = 0;
                    let line_total_chars: usize = line.iter().map(|s| s.text.chars().count()).sum();
                    for span in line {
                        let span_len = span.text.chars().count();
                        let span_start = char_count;
                        let span_end = char_count + span_len;
                        if i == rs && span_end > cs {
                            let offset = cs.saturating_sub(span_start);
                            sel_x_start = x + 10.0 + (span_start + offset) as f32 * char_width;
                        }
                        if i == re && span_start < ce {
                            let offset = ce.saturating_sub(span_start);
                            sel_x_end = x + 10.0 + (span_start + offset) as f32 * char_width;
                        } else if i > rs && i < re {
                            sel_x_end = x + 10.0 + line_total_chars as f32 * char_width;
                        }
                        char_count += span_len;
                    }
                    if i > rs && i < re {
                        sel_x_start = x + 10.0;
                        sel_x_end = x + 10.0 + line_total_chars as f32 * char_width;
                    }
                    if i == rs && i < re {
                        sel_x_end = x + 10.0 + line_total_chars as f32 * char_width;
                    }
                    if sel_x_end > sel_x_start {
                        canvas.rect(sel_x_end - sel_x_start, line_height)
                            .color(0.15, 0.4, 0.7, 0.4)
                            .draw();
                    }
                }
            }
            if !line.is_empty() {
                canvas.text_spans(line.clone(), 14.0)
                    .font(FontType::Monospace)
                    .draw();
            }
            current_y += line_height;
        }
        if start_idx <= self.lines.len() {
            let current_line_render = self.current_line.clone();
            if !current_line_render.is_empty() {
                canvas.text_spans(current_line_render, 14.0)
                    .font(FontType::Monospace)
                    .draw();
            }
        }
        if is_focused {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs_f32();
            if (time * 2.0).sin() > 0.0 {
                let char_count: usize = self.current_line.iter().map(|s| s.text.chars().count()).sum();
                let _cursor_x = x + 10.0 + (char_count as f32 * char_width);
                canvas.rect(3.0, 16.0).color(1.0, 1.0, 1.0, 1.0).draw();
            }
        }
    }
}
