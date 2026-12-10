use yhandi_engine::ui::{FontType, TextMeasurer, UiCanvas, UiTextSpan};
use glam::{Vec2, Vec4};
use winit::keyboard::{Key, ModifiersState, NamedKey};

pub struct TextEditor {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub select_start: Option<(usize, usize)>,
    pub select_end: Option<(usize, usize)>,
    pub scroll_y: f32,
    pub file_name: String,
    pub file_path: String,
}

impl TextEditor {
    pub fn new(file_path: &str, content: &str) -> Self {
        let file_name = std::path::Path::new(file_path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let lines = if content.is_empty() {
            vec![String::new()]
        } else {
            content.lines().map(|s| s.to_string()).collect()
        };
        Self {
            lines,
            cursor_row: 0,
            cursor_col: 0,
            select_start: None,
            select_end: None,
            scroll_y: 0.0,
            file_name,
            file_path: file_path.to_string(),
        }
    }

    pub fn get_text(&self) -> String {
        self.lines.join("\n")
    }

    fn clear_selection(&mut self) {
        self.select_start = None;
        self.select_end = None;
    }

    fn start_selection_if_none(&mut self) {
        if self.select_start.is_none() {
            self.select_start = Some((self.cursor_row, self.cursor_col));
            self.select_end = Some((self.cursor_row, self.cursor_col));
        }
    }

    fn get_selection_bounds(&self) -> Option<((usize, usize), (usize, usize))> {
        let (rs, cs) = self.select_start?;
        let (re, ce) = self.select_end?;
        if (rs, cs) > (re, ce) {
            Some(((re, ce), (rs, cs)))
        } else {
            Some(((rs, cs), (re, ce)))
        }
    }

    fn delete_selection(&mut self) {
        if let Some(((rs, cs), (re, ce))) = self.get_selection_bounds() {
            if rs == re {
                let line = &mut self.lines[rs];
                let start_byte = char_to_byte_idx(line, cs);
                let end_byte = char_to_byte_idx(line, ce);
                line.replace_range(start_byte..end_byte, "");
            } else {
                let first_line = self.lines[rs].clone();
                let last_line = self.lines[re].clone();
                let start_byte = char_to_byte_idx(&first_line, cs);
                let end_byte = char_to_byte_idx(&last_line, ce);
                let mut new_line = first_line[..start_byte].to_string();
                new_line.push_str(&last_line[end_byte..]);
                self.lines.drain(rs + 1..=re);
                self.lines[rs] = new_line;
            }
            self.cursor_row = rs;
            self.cursor_col = cs;
        }
        self.clear_selection();
    }

    fn insert_char(&mut self, c: char) {
        self.delete_selection();
        let line = &mut self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        line.insert(byte_idx, c);
        self.cursor_col += 1;
    }

    pub fn handle_key(&mut self, key: &Key, mods: &ModifiersState) -> bool {
        let mut handled = true;
        let shift = mods.shift_key();
        let ctrl = mods.control_key();
        match key {
            Key::Character(c) => {
                if ctrl && (c == "c" || c == "C") {
                    self.copy_selection();
                } else if ctrl && (c == "v" || c == "V") {
                    self.paste_clipboard();
                } else if ctrl && (c == "a" || c == "A") {
                    self.select_all();
                } else if !ctrl && c.chars().count() == 1 {
                    let ch = c.chars().next().unwrap();
                    if !ch.is_control() {
                        self.insert_char(ch);
                    }
                } else {
                    handled = false;
                }
            }
            Key::Named(NamedKey::Space) => {
                self.insert_char(' ');
            }
            Key::Named(NamedKey::Backspace) => {
                if self.select_start.is_none() {
                    if self.cursor_col > 0 {
                        let line = &mut self.lines[self.cursor_row];
                        let byte_idx = char_to_byte_idx(line, self.cursor_col - 1);
                        line.remove(byte_idx);
                        self.cursor_col -= 1;
                    } else if self.cursor_row > 0 {
                        let line = self.lines.remove(self.cursor_row);
                        self.cursor_row -= 1;
                        self.cursor_col = self.lines[self.cursor_row].chars().count();
                        self.lines[self.cursor_row].push_str(&line);
                    }
                } else {
                    self.delete_selection();
                }
            }
            Key::Named(NamedKey::Delete) => {
                if self.select_start.is_none() {
                    if self.cursor_col < self.lines[self.cursor_row].chars().count() {
                        let line = &mut self.lines[self.cursor_row];
                        let byte_idx = char_to_byte_idx(line, self.cursor_col);
                        line.remove(byte_idx);
                    } else if self.cursor_row < self.lines.len() - 1 {
                        let line = self.lines.remove(self.cursor_row + 1);
                        self.lines[self.cursor_row].push_str(&line);
                    }
                } else {
                    self.delete_selection();
                }
            }
            Key::Named(NamedKey::Enter) => {
                self.delete_selection();
                let line = &mut self.lines[self.cursor_row];
                let byte_idx = char_to_byte_idx(line, self.cursor_col);
                let remainder = line.split_off(byte_idx);
                self.cursor_row += 1;
                self.cursor_col = 0;
                self.lines.insert(self.cursor_row, remainder);
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if !shift {
                    self.clear_selection();
                } else {
                    self.start_selection_if_none();
                }
                if self.cursor_col > 0 {
                    self.cursor_col -= 1;
                } else if self.cursor_row > 0 {
                    self.cursor_row -= 1;
                    self.cursor_col = self.lines[self.cursor_row].chars().count();
                }
                if shift {
                    self.select_end = Some((self.cursor_row, self.cursor_col));
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if !shift {
                    self.clear_selection();
                } else {
                    self.start_selection_if_none();
                }
                if self.cursor_col < self.lines[self.cursor_row].chars().count() {
                    self.cursor_col += 1;
                } else if self.cursor_row < self.lines.len() - 1 {
                    self.cursor_row += 1;
                    self.cursor_col = 0;
                }
                if shift {
                    self.select_end = Some((self.cursor_row, self.cursor_col));
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if !shift {
                    self.clear_selection();
                } else {
                    self.start_selection_if_none();
                }
                if self.cursor_row > 0 {
                    self.cursor_row -= 1;
                    self.cursor_col = self.cursor_col.min(self.lines[self.cursor_row].chars().count());
                }
                if shift {
                    self.select_end = Some((self.cursor_row, self.cursor_col));
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if !shift {
                    self.clear_selection();
                } else {
                    self.start_selection_if_none();
                }
                if self.cursor_row < self.lines.len() - 1 {
                    self.cursor_row += 1;
                    self.cursor_col = self.cursor_col.min(self.lines[self.cursor_row].chars().count());
                }
                if shift {
                    self.select_end = Some((self.cursor_row, self.cursor_col));
                }
            }
            _ => handled = false,
        }
        handled
    }

    fn copy_selection(&mut self) {
        if let Some(((rs, cs), (re, ce))) = self.get_selection_bounds() {
            let text = if rs == re {
                let line = &self.lines[rs];
                let start_byte = char_to_byte_idx(line, cs);
                let end_byte = char_to_byte_idx(line, ce);
                line[start_byte..end_byte].to_string()
            } else {
                let mut text = String::new();
                let first_line = &self.lines[rs];
                let start_byte = char_to_byte_idx(first_line, cs);
                text.push_str(&first_line[start_byte..]);
                text.push('\n');
                for i in (rs + 1)..re {
                    text.push_str(&self.lines[i]);
                    text.push('\n');
                }
                let last_line = &self.lines[re];
                let end_byte = char_to_byte_idx(last_line, ce);
                text.push_str(&last_line[..end_byte]);
                text
            };
            if let Ok(mut clipboard) = arboard::Clipboard::new() {
                let _ = clipboard.set_text(text);
            }
        }
    }

    fn paste_clipboard(&mut self) {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            if let Ok(text) = clipboard.get_text() {
                self.delete_selection();
                let mut lines_to_add: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
                let paste_col = self.cursor_col;
                let paste_row = self.cursor_row;
                if lines_to_add.len() == 1 {
                    let line = &mut self.lines[paste_row];
                    let byte_idx = char_to_byte_idx(line, paste_col);
                    line.insert_str(byte_idx, &lines_to_add[0]);
                    self.cursor_col += lines_to_add[0].chars().count();
                } else {
                    let first_part = lines_to_add.remove(0);
                    let last_part = lines_to_add.pop().unwrap();
                    let current_line = &mut self.lines[paste_row];
                    let byte_idx = char_to_byte_idx(current_line, paste_col);
                    let remainder = current_line.split_off(byte_idx);
                    current_line.push_str(&first_part);
                    lines_to_add.push(last_part.clone());
                    let mut new_lines = Vec::new();
                    new_lines.push(remainder.clone());
                    for l in &lines_to_add {
                        let mut full_line = l.clone();
                        if l == &last_part {
                            full_line.push_str(&remainder);
                        }
                        new_lines.push(full_line);
                    }
                    self.cursor_row += lines_to_add.len();
                    self.cursor_col = last_part.chars().count();
                }
            }
        }
    }

    fn select_all(&mut self) {
        self.select_start = Some((0, 0));
        let last_row = self.lines.len() - 1;
        let last_col = self.lines[last_row].chars().count();
        self.select_end = Some((last_row, last_col));
        self.cursor_row = last_row;
        self.cursor_col = last_col;
    }

    pub fn handle_mouse_down(
        &mut self,
        pos: Vec2,
        x: f32,
        y: f32,
        _w: f32,
        _h: f32,
        measurer: &TextMeasurer,
        shift: bool,
    ) {
        let line_h = 22.0;
        let top_offset = y + 20.0;
        if pos.x >= x {
            if !shift {
                self.clear_selection();
            }
            let row = ((pos.y - top_offset + self.scroll_y) / line_h).floor() as i32;
            if row >= 0 && (row as usize) < self.lines.len() {
                self.cursor_row = row as usize;
                let mut col = 0;
                let mut current_w = 0.0;
                let target_x = pos.x - x - 40.0;
                for c in self.lines[self.cursor_row].chars() {
                    let w_char = measurer.measure(&c.to_string(), 15.0, FontType::Monospace);
                    if current_w + w_char / 2.0 > target_x {
                        break;
                    }
                    current_w += w_char;
                    col += 1;
                }
                self.cursor_col = col;
            }
            if shift {
                self.select_end = Some((self.cursor_row, self.cursor_col));
            } else {
                self.select_start = Some((self.cursor_row, self.cursor_col));
                self.select_end = Some((self.cursor_row, self.cursor_col));
            }
        }
    }

    pub fn handle_mouse_drag(
        &mut self,
        pos: Vec2,
        x: f32,
        y: f32,
        _w: f32,
        _h: f32,
        measurer: &TextMeasurer,
    ) {
        let line_h = 22.0;
        let top_offset = y + 20.0;
        if pos.x >= x && pos.y >= top_offset {
            let row = ((pos.y - top_offset + self.scroll_y) / line_h).floor() as i32;
            if row >= 0 && (row as usize) < self.lines.len() {
                self.cursor_row = row as usize;
                let mut col = 0;
                let mut current_w = 0.0;
                let target_x = pos.x - x - 40.0;
                for c in self.lines[self.cursor_row].chars() {
                    let w_char = measurer.measure(&c.to_string(), 15.0, FontType::Monospace);
                    if current_w + w_char / 2.0 > target_x {
                        break;
                    }
                    current_w += w_char;
                    col += 1;
                }
                self.cursor_col = col;
                self.select_end = Some((self.cursor_row, self.cursor_col));
            }
        }
    }

    pub fn handle_scroll(&mut self, delta: f32, h: f32) {
        self.scroll_y = (self.scroll_y - delta).max(0.0);
        let max_scroll = (self.lines.len() as f32 * 22.0 - h + 40.0).max(0.0);
        self.scroll_y = self.scroll_y.min(max_scroll);
    }

    fn highlight_line(line: &str) -> Vec<UiTextSpan> {
        let mut spans = Vec::new();
        let mut current_word = String::new();
        let mut in_string = false;
        let mut in_comment = false;
        let c_text = Vec4::new(0.9, 0.9, 0.9, 1.0);
        let kw = Vec4::new(0.4, 0.7, 1.0, 1.0);
        let ty = Vec4::new(0.4, 0.9, 0.8, 1.0);
        let str_c = Vec4::new(0.9, 0.6, 0.5, 1.0);
        let com = Vec4::new(0.5, 0.6, 0.5, 1.0);
        let num = Vec4::new(0.8, 0.9, 0.7, 1.0);
        let keywords = [
            "fn", "let", "mut", "pub", "use", "match", "struct", "enum", "impl", "trait", "for",
            "while", "loop", "if", "else", "return", "move", "self", "Self", "super", "crate",
        ];
        let types = [
            "String", "Vec", "Option", "Result", "i32", "f32", "u32", "usize", "bool",
        ];
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_comment {
                current_word.push(c);
                continue;
            }
            if in_string {
                current_word.push(c);
                if c == '"' {
                    spans.push(UiTextSpan { text: current_word.clone(), color: str_c });
                    current_word.clear();
                    in_string = false;
                }
                continue;
            }
            if c == '/' && chars.peek() == Some(&'/') {
                if !current_word.is_empty() {
                    let color = if keywords.contains(&current_word.as_str()) {
                        kw
                    } else if types.contains(&current_word.as_str()) {
                        ty
                    } else if current_word.chars().all(|ch| ch.is_numeric()) {
                        num
                    } else {
                        c_text
                    };
                    spans.push(UiTextSpan { text: current_word.clone(), color });
                    current_word.clear();
                }
                in_comment = true;
                current_word.push('/');
                continue;
            }
            if c == '"' {
                if !current_word.is_empty() {
                    let color = if keywords.contains(&current_word.as_str()) {
                        kw
                    } else if types.contains(&current_word.as_str()) {
                        ty
                    } else if current_word.chars().all(|ch| ch.is_numeric()) {
                        num
                    } else {
                        c_text
                    };
                    spans.push(UiTextSpan { text: current_word.clone(), color });
                    current_word.clear();
                }
                in_string = true;
                current_word.push('"');
                continue;
            }
            if c.is_alphanumeric() || c == '_' {
                current_word.push(c);
            } else {
                if !current_word.is_empty() {
                    let color = if keywords.contains(&current_word.as_str()) {
                        kw
                    } else if types.contains(&current_word.as_str()) {
                        ty
                    } else if current_word.chars().all(|ch| ch.is_numeric()) {
                        num
                    } else {
                        c_text
                    };
                    spans.push(UiTextSpan { text: current_word.clone(), color });
                    current_word.clear();
                }
                spans.push(UiTextSpan { text: c.to_string(), color: c_text });
            }
        }
        if !current_word.is_empty() {
            if in_comment {
                spans.push(UiTextSpan { text: current_word, color: com });
            } else if in_string {
                spans.push(UiTextSpan { text: current_word, color: str_c });
            } else {
                let color = if keywords.contains(&current_word.as_str()) {
                    kw
                } else if types.contains(&current_word.as_str()) {
                    ty
                } else if current_word.chars().all(|ch| ch.is_numeric()) {
                    num
                } else {
                    c_text
                };
                spans.push(UiTextSpan { text: current_word, color });
            }
        }
        spans
    }

    pub fn draw(
        &mut self,
        canvas: &mut UiCanvas,
        x: f32,
        y: f32,
        _w: f32,
        h: f32,
        measurer: &TextMeasurer,
        is_focused: bool,
        time: f32,
    ) {
        let line_h = 22.0;
        let editor_x = x + 40.0;
        let top_offset = y + 20.0;
        let visible_start = (self.scroll_y / line_h).floor() as usize;
        let visible_end = ((self.scroll_y + h) / line_h).ceil() as usize;
        let sel = self.get_selection_bounds();
        for i in visible_start..visible_end.min(self.lines.len()) {
            let ey = top_offset + (i as f32 * line_h) - self.scroll_y;
            if ey >= y + h {
                break;
            }
            if let Some(((rs, cs), (re, ce))) = sel {
                let mut is_sel = false;
                if i > rs && i < re {
                    is_sel = true;
                } else if i == rs && i == re && cs < ce {
                    is_sel = true;
                } else if i == rs && i < re && self.lines[i].chars().count() > cs {
                    is_sel = true;
                } else if i == re && i > rs && ce > 0 {
                    is_sel = true;
                }
                if is_sel {
                    let mut sel_x = editor_x;
                    let sel_w;
                    let line_len = self.lines[i].chars().count();
                    if i == rs {
                        let prefix: String = self.lines[i].chars().take(cs).collect();
                        sel_x += measurer.measure(&prefix, 15.0, FontType::Monospace);
                    }
                    if i == re {
                        let prefix: String = self.lines[i].chars().take(ce).collect();
                        let end_x = measurer.measure(&prefix, 15.0, FontType::Monospace);
                        sel_w = end_x - (sel_x - editor_x);
                    } else {
                        let prefix: String = self.lines[i].chars().take(line_len).collect();
                        let end_x = measurer.measure(&prefix, 15.0, FontType::Monospace);
                        sel_w = end_x - (sel_x - editor_x);
                    }
                    if sel_w > 0.0 {
                        canvas.rect(sel_w, line_h)
                            .color(0.15, 0.4, 0.7, 0.4)
                            .draw();
                    }
                }
            }
            canvas.text(&(i + 1).to_string(), 14.0)
                .font(FontType::Monospace)
                .color(0.5, 0.5, 0.5, 1.0)
                .draw();
            let spans = Self::highlight_line(&self.lines[i]);
            canvas.text_spans(spans, 15.0)
                .font(FontType::Monospace)
                .draw();
        }
        if is_focused && (time * 2.0).sin() > 0.0 {
            let line = &self.lines[self.cursor_row];
            let prefix: String = line.chars().take(self.cursor_col).collect();
            let _cursor_offset = measurer.measure(&prefix, 15.0, FontType::Monospace);
            let cursor_y = top_offset + (self.cursor_row as f32 * line_h) - self.scroll_y + 2.0;
            if cursor_y > y && cursor_y < y + h {
                canvas.rect(3.0, 18.0)
                    .color(1.0, 1.0, 1.0, 1.0)
                    .draw();
            }
        }
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}
