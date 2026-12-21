//! Hex editor for the memory buffer: virtual scrolling, byte cursor,
//! shift-selection, typing hex digits to edit.

use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

#[derive(Default)]
pub struct HexView {
    pub cursor: usize,
    pub anchor: Option<usize>,
    low_nibble: bool,
    pub scroll_to: Option<usize>,
    pub focused: bool,
}

/// Bytes to pick out in the editor.
pub struct Marks<'a> {
    /// Noted areas with their colours. Few, in any order.
    pub notes: &'a [(std::ops::Range<usize>, Color32)],
    /// Areas that differ from the dump being compared: in order, not overlapping.
    pub diffs: &'a [std::ops::Range<usize>],
    pub diff_color: Color32,
}

pub struct Theme {
    pub accent: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub addr: Color32,
    pub stripe: Color32,
}

impl HexView {
    /// Inclusive range of the selection (or the cursor alone).
    pub fn selection(&self) -> (usize, usize) {
        match self.anchor {
            Some(a) => (a.min(self.cursor), a.max(self.cursor)),
            None => (self.cursor, self.cursor),
        }
    }

    pub fn goto(&mut self, addr: usize) {
        self.cursor = addr;
        self.anchor = None;
        self.low_nibble = false;
        self.scroll_to = Some(addr);
    }

    /// Select the bytes from `start` to `end` inclusive and scroll to them.
    pub fn select(&mut self, start: usize, end: usize) {
        self.goto(start);
        self.anchor = Some(start);
        self.cursor = end.max(start);
    }

    /// Draw the editor. Returns true when the data changed.
    pub fn ui(&mut self, ui: &mut egui::Ui, data: &mut [u8], per_row: usize, theme: &Theme, marks: &Marks) -> bool {
        let mut changed = false;
        if data.is_empty() {
            return false;
        }
        self.cursor = self.cursor.min(data.len() - 1);
        let font = FontId::monospace(13.5);
        let cw = ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0'));
        let row_h = 20.0;
        let rows = data.len().div_ceil(per_row);
        let addr_digits = if data.len() > 0x100_0000 { 8 } else { 6 };

        // Keyboard handling when the editor owns the keyboard.
        if self.focused && ui.ctx().memory(|m| m.focused().is_none()) {
            let (moves, typed) = ui.input(|i| {
                let mut moves: Vec<(isize, bool)> = Vec::new();
                let shift = i.modifiers.shift;
                let page = (per_row * 16) as isize;
                for (k, d) in [
                    (Key::ArrowLeft, -1isize),
                    (Key::ArrowRight, 1),
                    (Key::ArrowUp, -(per_row as isize)),
                    (Key::ArrowDown, per_row as isize),
                    (Key::PageUp, -page),
                    (Key::PageDown, page),
                ] {
                    if i.key_pressed(k) {
                        moves.push((d, shift));
                    }
                }
                if i.key_pressed(Key::Home) {
                    moves.push((-((self.cursor % per_row) as isize), shift));
                }
                if i.key_pressed(Key::End) {
                    moves.push(((per_row - 1 - self.cursor % per_row) as isize, shift));
                }
                let typed: String = i
                    .events
                    .iter()
                    .filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None })
                    .collect();
                (moves, typed)
            });
            for (d, shift) in moves {
                if shift {
                    self.anchor.get_or_insert(self.cursor);
                } else {
                    self.anchor = None;
                }
                self.cursor = (self.cursor as isize + d).clamp(0, data.len() as isize - 1) as usize;
                self.low_nibble = false;
                self.scroll_to = Some(self.cursor);
            }
            for ch in typed.chars() {
                if let Some(v) = ch.to_digit(16) {
                    let b = &mut data[self.cursor];
                    if self.low_nibble {
                        *b = (*b & 0xF0) | v as u8;
                        self.low_nibble = false;
                        if self.cursor + 1 < data.len() {
                            self.cursor += 1;
                        }
                    } else {
                        *b = (*b & 0x0F) | ((v as u8) << 4);
                        self.low_nibble = true;
                    }
                    self.anchor = None;
                    self.scroll_to = Some(self.cursor);
                    changed = true;
                }
            }
        }

        let hex_x = (addr_digits as f32 + 2.0) * cw;
        let byte_w = cw * 3.0;
        let group_gap = cw;
        let hex_w = per_row as f32 * byte_w + (per_row / 8) as f32 * group_gap;
        let ascii_x = hex_x + hex_w + cw * 2.0;
        let total_w = ascii_x + per_row as f32 * cw + cw;

        // Column header.
        let (hrect, _) = ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), row_h), Sense::hover());
        let p = ui.painter();
        p.text(Pos2::new(hrect.left() + cw * 0.5, hrect.center().y), Align2::LEFT_CENTER, "Offset", font.clone(), theme.dim);
        for c in 0..per_row {
            let x = hrect.left() + hex_x + c as f32 * byte_w + (c / 8) as f32 * group_gap;
            p.text(Pos2::new(x, hrect.center().y), Align2::LEFT_CENTER, format!("{c:02X}"), font.clone(), theme.dim);
        }
        p.text(Pos2::new(hrect.left() + ascii_x, hrect.center().y), Align2::LEFT_CENTER, "Text", font.clone(), theme.dim);
        ui.separator();

        let mut area = egui::ScrollArea::both().auto_shrink([false, false]).id_salt("hex_scroll");
        if let Some(target) = self.scroll_to.take() {
            let row = target / per_row;
            let state = egui::scroll_area::State::load(ui.ctx(), ui.make_persistent_id("hex_scroll"));
            let view_h = ui.available_height();
            let cur = state.map(|s| s.clamped_offset().y).unwrap_or(0.0);
            let row_top = row as f32 * (row_h + ui.spacing().item_spacing.y);
            if row_top < cur {
                area = area.vertical_scroll_offset(row_top);
            } else if row_top + row_h * 2.0 > cur + view_h {
                area = area.vertical_scroll_offset((row_top + row_h * 2.0 - view_h).max(0.0));
            }
        }
        let (sel_a, sel_b) = self.selection();
        let mut clicked: Option<(usize, bool)> = None;
        area.show_rows(ui, row_h, rows, |ui, range| {
            for row in range {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), row_h), Sense::click());
                let painter = ui.painter_at(rect);
                if row % 2 == 1 {
                    painter.rect_filled(rect, 0.0, theme.stripe);
                }
                let y = rect.center().y;
                let start = row * per_row;
                let row_end = start + per_row;
                let row_notes: Vec<&(std::ops::Range<usize>, Color32)> = marks.notes.iter().filter(|(r, _)| r.start < row_end && r.end > start).collect();
                let first_diff = marks.diffs.partition_point(|r| r.end <= start);
                let row_diffs = &marks.diffs[first_diff..first_diff + marks.diffs[first_diff..].partition_point(|r| r.start < row_end)];
                painter.text(Pos2::new(rect.left() + cw * 0.5, y), Align2::LEFT_CENTER, format!("{:0width$X}", start, width = addr_digits), font.clone(), theme.addr);
                for c in 0..per_row {
                    let i = start + c;
                    if i >= data.len() {
                        break;
                    }
                    let b = data[i];
                    let x = rect.left() + hex_x + c as f32 * byte_w + (c / 8) as f32 * group_gap;
                    let cell = Rect::from_min_size(Pos2::new(x - cw * 0.35, rect.top() + 1.0), Vec2::new(cw * 2.7, row_h - 2.0));
                    let ax = rect.left() + ascii_x + c as f32 * cw;
                    let acell = Rect::from_min_size(Pos2::new(ax, rect.top() + 1.0), Vec2::new(cw, row_h - 2.0));
                    if let Some((_, color)) = row_notes.iter().find(|(r, _)| r.contains(&i)) {
                        painter.rect_filled(cell, 0.0, color.gamma_multiply(0.30));
                        painter.rect_filled(acell, 0.0, color.gamma_multiply(0.30));
                    }
                    if row_diffs.iter().any(|r| r.contains(&i)) {
                        let under = |r: Rect| Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 2.0), r.max);
                        painter.rect_filled(under(cell), 0.0, marks.diff_color);
                        painter.rect_filled(under(acell), 0.0, marks.diff_color);
                    }
                    if i >= sel_a && i <= sel_b && self.anchor.is_some() {
                        painter.rect_filled(cell, 3.0, theme.accent.gamma_multiply(0.25));
                        painter.rect_filled(acell, 2.0, theme.accent.gamma_multiply(0.25));
                    }
                    if i == self.cursor {
                        painter.rect_filled(cell, 3.0, theme.accent.gamma_multiply(0.35));
                        painter.rect_stroke(cell, 3.0, Stroke::new(1.0, theme.accent), StrokeKind::Inside);
                        painter.rect_stroke(acell, 2.0, Stroke::new(1.0, theme.accent), StrokeKind::Inside);
                    }
                    let color = if b == 0xFF { theme.dim } else { theme.text };
                    painter.text(Pos2::new(x, y), Align2::LEFT_CENTER, format!("{b:02X}"), font.clone(), color);
                    let ch = if (0x20..0x7F).contains(&b) { b as char } else { '.' };
                    painter.text(Pos2::new(ax, y), Align2::LEFT_CENTER, ch.to_string(), font.clone(), if ch == '.' { theme.dim } else { theme.text });
                }
                if resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let rx = pos.x - rect.left();
                        let col = if rx >= ascii_x {
                            ((rx - ascii_x) / cw) as usize
                        } else {
                            let mut best = 0;
                            for c in 0..per_row {
                                let x = hex_x + c as f32 * byte_w + (c / 8) as f32 * group_gap;
                                if rx >= x - cw * 0.5 {
                                    best = c;
                                }
                            }
                            best
                        };
                        let shift = ui.input(|i| i.modifiers.shift);
                        clicked = Some(((start + col.min(per_row - 1)).min(data.len() - 1), shift));
                    }
                }
            }
        });
        if let Some((i, shift)) = clicked {
            if shift {
                self.anchor.get_or_insert(self.cursor);
            } else {
                self.anchor = None;
            }
            self.cursor = i;
            self.low_nibble = false;
            self.focused = true;
            ui.ctx().memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        changed
    }
}
