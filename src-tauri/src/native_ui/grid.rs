use cpui::{Color, Font, Frame, IconName, Key, Rect, Shortcut, Sizing, Theme, Ui};

pub(super) const TAG_SOURCE_PREVIEW: u32 = 1;
pub(super) const TAG_MERGED_PREVIEW: u32 = 2;

const HEADER_H: f32 = 32.0;
const ROW_H: f32 = 30.0;
const NUMBERS_W: f32 = 46.0;
const PAD_X: f32 = 8.0;
const COL_MIN: f32 = 76.0;
const COL_MAX: f32 = 280.0;
const DEFAULT_COL_W: f32 = 116.0;
const BAR_THICK: f32 = 7.0;
const BAR_INSET: f32 = 3.0;
const BAR_MIN: f32 = 28.0;
const BAR_HIT: f32 = 14.0;

const NAV_KEYS: &[Key] = &[
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
];

#[derive(Default)]
pub(super) struct FastGridState {
    scroll_x: f32,
    scroll_y: f32,
    viewport: Rect,
    widths: Vec<f32>,
    edges: Vec<f32>,
    selected: Option<(usize, usize)>,
    drag_h: Option<f32>,
    drag_v: Option<f32>,
    revision: u64,
    last_theme_fg: Option<Color>,
    copied_cell: bool,
}

impl FastGridState {
    pub fn reset(&mut self) {
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.widths.clear();
        self.edges.clear();
        self.selected = None;
        self.drag_h = None;
        self.drag_v = None;
        self.copied_cell = false;
        self.bump();
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn content_width(&self, col_count: usize) -> f32 {
        self.edges
            .last()
            .copied()
            .unwrap_or(col_count as f32 * DEFAULT_COL_W)
    }

    fn col_edge(&self, col: usize) -> f32 {
        self.edges
            .get(col)
            .copied()
            .unwrap_or(col as f32 * DEFAULT_COL_W)
    }

    fn col_width(&self, col: usize) -> f32 {
        self.widths.get(col).copied().unwrap_or(DEFAULT_COL_W)
    }

    fn body_rect(&self, rect: Rect) -> Rect {
        Rect::new(
            rect.x + NUMBERS_W,
            rect.y + HEADER_H,
            (rect.w - NUMBERS_W).max(0.0),
            (rect.h - HEADER_H).max(0.0),
        )
    }

    fn max_scroll(&self, rect: Rect, col_count: usize, row_count: usize) -> (f32, f32) {
        let body = self.body_rect(rect);
        let max_x = (self.content_width(col_count) - body.w).max(0.0);
        let max_y = (row_count as f32 * ROW_H - body.h).max(0.0);
        (max_x, max_y)
    }

    fn h_thumb(&self, rect: Rect, col_count: usize, row_count: usize) -> Option<(f32, f32, f32)> {
        let body = self.body_rect(rect);
        let extent = self.content_width(col_count);
        let (_, max_y) = self.max_scroll(rect, col_count, row_count);
        let reserve_right = if max_y > 0.0 {
            BAR_THICK + BAR_INSET * 2.0
        } else {
            0.0
        };
        let track = body.w - BAR_INSET * 2.0 - reserve_right;
        if extent <= body.w || body.w <= 0.0 || track <= 0.0 {
            return None;
        }
        let len = (track * body.w / extent).max(BAR_MIN).min(track);
        let ratio = (self.scroll_x / (extent - body.w)).clamp(0.0, 1.0);
        let start = (track - len) * ratio;
        Some((body.x + BAR_INSET + start, len, track))
    }

    fn v_thumb(&self, rect: Rect, col_count: usize, row_count: usize) -> Option<(f32, f32, f32)> {
        let body = self.body_rect(rect);
        let extent = row_count as f32 * ROW_H;
        let (max_x, _) = self.max_scroll(rect, col_count, row_count);
        let reserve_bottom = if max_x > 0.0 {
            BAR_THICK + BAR_INSET * 2.0
        } else {
            0.0
        };
        let track = body.h - BAR_INSET * 2.0 - reserve_bottom;
        if extent <= body.h || body.h <= 0.0 || track <= 0.0 {
            return None;
        }
        let len = (track * body.h / extent).max(BAR_MIN).min(track);
        let ratio = (self.scroll_y / (extent - body.h)).clamp(0.0, 1.0);
        let start = (track - len) * ratio;
        Some((body.y + BAR_INSET + start, len, track))
    }

    fn ensure_cell_visible(&mut self, row: usize, col: usize, col_count: usize, row_count: usize) {
        let body = self.body_rect(self.viewport);
        if body.w <= 0.0 || body.h <= 0.0 {
            return;
        }
        let cell_left = self.col_edge(col);
        let cell_right = cell_left + self.col_width(col);
        if cell_left < self.scroll_x {
            self.scroll_x = cell_left;
        } else if cell_right > self.scroll_x + body.w {
            self.scroll_x = cell_right - body.w;
        }
        let cell_top = row as f32 * ROW_H;
        let cell_bottom = cell_top + ROW_H;
        if cell_top < self.scroll_y {
            self.scroll_y = cell_top;
        } else if cell_bottom > self.scroll_y + body.h {
            self.scroll_y = cell_bottom - body.h;
        }
        let (max_x, max_y) = self.max_scroll(self.viewport, col_count, row_count);
        self.scroll_x = self.scroll_x.clamp(0.0, max_x);
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
    }

    pub fn show(&mut self, ui: &mut Ui<'_>, tag: u32, headers: &[String], rows: &[Vec<String>]) {
        if headers.is_empty() {
            ui.text("没有可预览的字段").muted();
            return;
        }
        let col_count = headers.len();
        let row_count = rows.len();
        if self.widths.len() != col_count && !self.widths.is_empty() {
            self.reset();
        }
        if let Some((row, col)) = self.selected {
            if row >= row_count || col >= col_count {
                self.selected = None;
                self.bump();
            }
        }
        let fg = ui.theme().foreground;
        if self.last_theme_fg != Some(fg) {
            self.last_theme_fg = Some(fg);
            self.bump();
        }

        let mut copy_now = false;
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(format_args!("{row_count} 行样本 · {col_count} 列"))
                .text_sm()
                .muted();
            if let Some((row, col)) = self.selected {
                let header = &headers[col];
                let value = rows[row].get(col).map_or("", String::as_str);
                let preview_text = format!("第 {} 行 · {header}：{value}", row + 1);
                ui.text("·").text_sm().muted();
                ui.text(&preview_text)
                    .text_sm()
                    .w_fill()
                    .truncate()
                    .tooltip(value);
                if ui
                    .button(if self.copied_cell {
                        "已复制"
                    } else {
                        "复制单元格"
                    })
                    .icon(IconName::Copy)
                    .ghost()
                    .small()
                    .clicked()
                {
                    copy_now = true;
                }
            } else {
                ui.text("· 滚轮上下滚动，Shift+滚轮或拖动底部滚动条横向浏览，点击单元格查看全文")
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate();
            }
        });

        let response = ui
            .custom_area(tag, Sizing::FILL, Sizing::FILL)
            .opaque()
            .revision(self.revision)
            .keys(NAV_KEYS)
            .aria_label("数据预览表格")
            .response();
        ui.grab(&response);

        let rect = response.rect();
        if rect.w > 0.0 && rect.h > 0.0 && rect != self.viewport {
            self.viewport = rect;
            let (max_x, max_y) = self.max_scroll(rect, col_count, row_count);
            self.scroll_x = self.scroll_x.clamp(0.0, max_x);
            self.scroll_y = self.scroll_y.clamp(0.0, max_y);
            self.bump();
        }

        let mut dirty = false;
        let input = ui.input();
        let pointer = input.pointer;
        let pressed = input.pressed;
        let down = input.down;
        let released = input.released;
        let shift = input.shift;
        let wheel_y = input.scroll;
        let wheel_x = input.scroll_x;

        if rect.w > 0.0 && rect.h > 0.0 {
            let (max_x, max_y) = self.max_scroll(rect, col_count, row_count);
            let body = self.body_rect(rect);

            if response.hovered() && (wheel_x != 0.0 || wheel_y != 0.0) {
                let old = (self.scroll_x, self.scroll_y);
                let dx = wheel_x + if shift { wheel_y } else { 0.0 };
                let dy = if shift { 0.0 } else { wheel_y };
                self.scroll_x = (self.scroll_x + dx).clamp(0.0, max_x);
                self.scroll_y = (self.scroll_y + dy).clamp(0.0, max_y);
                dirty |=
                    (self.scroll_x - old.0).abs() > 0.01 || (self.scroll_y - old.1).abs() > 0.01;
            }

            if (released || !down) && (self.drag_h.is_some() || self.drag_v.is_some()) {
                self.drag_h = None;
                self.drag_v = None;
                dirty = true;
            }

            if let Some((px, py)) = pointer {
                if let Some(grab) = self.drag_h {
                    if down {
                        if let Some((_, len, track)) = self.h_thumb(rect, col_count, row_count) {
                            let span = (track - len).max(1.0);
                            let at = px - body.x - BAR_INSET - grab;
                            let next = (at / span).clamp(0.0, 1.0) * max_x;
                            if (next - self.scroll_x).abs() > 0.01 {
                                self.scroll_x = next;
                                dirty = true;
                            }
                        }
                    }
                } else if let Some(grab) = self.drag_v {
                    if down {
                        if let Some((_, len, track)) = self.v_thumb(rect, col_count, row_count) {
                            let span = (track - len).max(1.0);
                            let at = py - body.y - BAR_INSET - grab;
                            let next = (at / span).clamp(0.0, 1.0) * max_y;
                            if (next - self.scroll_y).abs() > 0.01 {
                                self.scroll_y = next;
                                dirty = true;
                            }
                        }
                    }
                } else if pressed && response.pressed() && contains(rect, px, py) {
                    let in_h_bar = max_x > 0.0
                        && py >= rect.y + rect.h - BAR_HIT
                        && py <= rect.y + rect.h
                        && px >= body.x
                        && px <= body.x + body.w;
                    let in_v_bar = max_y > 0.0
                        && px >= rect.x + rect.w - BAR_HIT
                        && px <= rect.x + rect.w
                        && py >= body.y
                        && py <= body.y + body.h;
                    if in_h_bar {
                        if let Some((thumb_x, len, track)) =
                            self.h_thumb(rect, col_count, row_count)
                        {
                            if px >= thumb_x && px <= thumb_x + len {
                                self.drag_h = Some(px - thumb_x);
                            } else {
                                let span = (track - len).max(1.0);
                                let at = (px - body.x - BAR_INSET - len * 0.5).clamp(0.0, span);
                                self.scroll_x = (at / span) * max_x;
                                self.drag_h = Some(len * 0.5);
                            }
                            dirty = true;
                        }
                    } else if in_v_bar {
                        if let Some((thumb_y, len, track)) =
                            self.v_thumb(rect, col_count, row_count)
                        {
                            if py >= thumb_y && py <= thumb_y + len {
                                self.drag_v = Some(py - thumb_y);
                            } else {
                                let span = (track - len).max(1.0);
                                let at = (py - body.y - BAR_INSET - len * 0.5).clamp(0.0, span);
                                self.scroll_y = (at / span) * max_y;
                                self.drag_v = Some(len * 0.5);
                            }
                            dirty = true;
                        }
                    } else if contains(body, px, py) && row_count > 0 {
                        let row = ((py - body.y + self.scroll_y) / ROW_H).floor() as usize;
                        let content_x = px - body.x + self.scroll_x;
                        let col = self.col_at(content_x, col_count);
                        if row < row_count {
                            if let Some(col) = col {
                                self.selected = Some((row, col));
                                self.copied_cell = false;
                                dirty = true;
                            }
                        }
                    }
                }
            }
        }

        if response.focused() && row_count > 0 {
            let mut next = self.selected;
            let current = self.selected.unwrap_or((0, 0));
            if ui.key_pressed_on(&response, Key::Up) {
                next = Some((current.0.saturating_sub(1), current.1));
            } else if ui.key_pressed_on(&response, Key::Down) {
                next = Some(((current.0 + 1).min(row_count - 1), current.1));
            } else if ui.key_pressed_on(&response, Key::Left) {
                next = Some((current.0, current.1.saturating_sub(1)));
            } else if ui.key_pressed_on(&response, Key::Right) {
                next = Some((current.0, (current.1 + 1).min(col_count - 1)));
            } else if ui.key_pressed_on(&response, Key::Home) {
                next = Some((current.0, 0));
            } else if ui.key_pressed_on(&response, Key::End) {
                next = Some((current.0, col_count - 1));
            } else if ui.key_pressed_on(&response, Key::PageUp) {
                next = Some((current.0.saturating_sub(8), current.1));
            } else if ui.key_pressed_on(&response, Key::PageDown) {
                next = Some(((current.0 + 8).min(row_count - 1), current.1));
            }
            if next != self.selected {
                self.selected = next;
                self.copied_cell = false;
                if let Some((row, col)) = next {
                    self.ensure_cell_visible(row, col, col_count, row_count);
                }
                dirty = true;
            }
            if ui.shortcut_pressed(Shortcut::command('c')) && self.selected.is_some() {
                copy_now = true;
            }
        }

        if copy_now {
            if let Some((row, col)) = self.selected {
                let value = rows[row].get(col).map_or("", String::as_str);
                ui.copy_text(value);
                self.copied_cell = true;
            }
        }

        if dirty {
            self.bump();
        }
    }

    fn col_at(&self, content_x: f32, col_count: usize) -> Option<usize> {
        if content_x < 0.0 || col_count == 0 {
            return None;
        }
        if self.edges.len() == col_count + 1 {
            if content_x >= *self.edges.last()? {
                return None;
            }
            let pos = self.edges.partition_point(|&edge| edge <= content_x);
            Some(pos.saturating_sub(1).min(col_count - 1))
        } else {
            let col = (content_x / DEFAULT_COL_W).floor() as usize;
            (col < col_count).then_some(col)
        }
    }

    fn ensure_measured(&mut self, frame: &mut Frame<'_>, headers: &[String], rows: &[Vec<String>]) {
        if self.widths.len() == headers.len() && self.edges.len() == headers.len() + 1 {
            return;
        }
        let header_font = Font::ui(13.0).bold();
        let cell_font = Font::ui(13.0);
        self.widths.clear();
        self.edges.clear();
        self.widths.reserve(headers.len());
        self.edges.reserve(headers.len() + 1);
        self.edges.push(0.0);

        let sample_rows = rows.len().min(30);
        for (col, header) in headers.iter().enumerate() {
            let mut width = frame.measure(header_font, first_line(header)) + PAD_X * 2.0 + 4.0;
            for row in &rows[..sample_rows] {
                if let Some(cell) = row.get(col) {
                    if !cell.is_empty() {
                        let sample = clamp_chars(first_line(cell), 40);
                        width = width.max(frame.measure(cell_font, sample) + PAD_X * 2.0);
                        if width >= COL_MAX {
                            break;
                        }
                    }
                }
            }
            let clamped = width.clamp(COL_MIN, COL_MAX).round();
            self.widths.push(clamped);
            let next_edge = self.edges.last().copied().unwrap_or(0.0) + clamped;
            self.edges.push(next_edge);
        }
    }

    pub fn paint(
        &mut self,
        frame: &mut Frame<'_>,
        rect: Rect,
        theme: Theme,
        headers: &[String],
        rows: &[Vec<String>],
    ) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        frame.surface(rect, theme.surface);
        if headers.is_empty() {
            return;
        }
        self.ensure_measured(frame, headers, rows);
        let col_count = headers.len();
        let row_count = rows.len();
        let (max_x, max_y) = self.max_scroll(rect, col_count, row_count);
        let sx = self.scroll_x.clamp(0.0, max_x).round();
        let sy = self.scroll_y.clamp(0.0, max_y).round();

        let body = self.body_rect(rect);
        let header_rect = Rect::new(body.x, rect.y, body.w, HEADER_H);
        let numbers_rect = Rect::new(rect.x, body.y, NUMBERS_W, body.h);
        let corner_rect = Rect::new(rect.x, rect.y, NUMBERS_W, HEADER_H);

        let first_col = self
            .edges
            .partition_point(|&edge| edge <= sx)
            .saturating_sub(1)
            .min(col_count - 1);
        let last_col = self
            .edges
            .partition_point(|&edge| edge < sx + body.w)
            .clamp(first_col + 1, col_count);

        let first_row = ((sy / ROW_H).floor() as usize).min(row_count);
        let last_row = (((sy + body.h) / ROW_H).ceil() as usize + 1).min(row_count);

        let cell_font = Font::ui(13.0);
        let header_font = Font::ui(13.0).bold();
        let mono_font = Font::mono(12.0);
        let cell_metrics = frame.metrics(cell_font);
        let header_metrics = frame.metrics(header_font);
        let mono_metrics = frame.metrics(mono_font);

        let cell_h = cell_metrics.ascent + cell_metrics.descent;
        let header_h = header_metrics.ascent + header_metrics.descent;
        let mono_h = mono_metrics.ascent + mono_metrics.descent;
        let cell_baseline = |top: f32| (top + (ROW_H - cell_h) * 0.5 + cell_metrics.ascent).round();
        let header_baseline =
            (rect.y + (HEADER_H - header_h) * 0.5 + header_metrics.ascent).round();
        let mono_baseline = |top: f32| (top + (ROW_H - mono_h) * 0.5 + mono_metrics.ascent).round();

        let stripe = theme.surface.mix(theme.muted, 0.35);
        let grid_line = theme.border;
        let selected_bg = theme.accent.alpha(0.14);

        // 1. Body rows & cells (2D virtualized — only visible rows × visible cols!)
        for (row, cells) in rows.iter().enumerate().take(last_row).skip(first_row) {
            let y = body.y + row as f32 * ROW_H - sy;
            if row % 2 == 1 {
                frame.rect_clipped(Rect::new(body.x, y, body.w, ROW_H), 0.0, stripe, body);
            }
            let baseline = cell_baseline(y);
            for col in first_col..last_col {
                let x = body.x + self.edges[col] - sx;
                let w = self.widths[col];
                let cell_rect = Rect::new(x, y, w, ROW_H);
                if self.selected == Some((row, col)) {
                    frame.rect_clipped(cell_rect, 0.0, selected_bg, body);
                }
                if let Some(value) = cells.get(col) {
                    if !value.is_empty() {
                        let text = first_line(value);
                        let text_clip = Rect::new(x + PAD_X, y, (w - PAD_X * 2.0).max(0.0), ROW_H)
                            .intersect(body);
                        frame.text(
                            cell_font,
                            (x + PAD_X, baseline),
                            text,
                            theme.foreground,
                            text_clip,
                        );
                    }
                }
            }
            frame.rect_clipped(
                Rect::new(body.x, y + ROW_H - 1.0, body.w, 1.0),
                0.0,
                grid_line,
                body,
            );
        }

        // Vertical column gridlines
        let content_h = (row_count as f32 * ROW_H - sy).clamp(0.0, body.h);
        for col in first_col..last_col {
            let x = body.x + self.edges[col + 1] - sx;
            frame.rect_clipped(
                Rect::new(x - 1.0, body.y, 1.0, content_h),
                0.0,
                grid_line,
                body,
            );
        }

        // Selected cell crisp border
        if let Some((row, col)) = self.selected {
            if row >= first_row && row < last_row && col >= first_col && col < last_col {
                let x = body.x + self.edges[col] - sx;
                let y = body.y + row as f32 * ROW_H - sy;
                let w = self.widths[col];
                let edge = 2.0;
                for side in [
                    Rect::new(x, y, w, edge),
                    Rect::new(x, y + ROW_H - edge, w, edge),
                    Rect::new(x, y, edge, ROW_H),
                    Rect::new(x + w - edge, y, edge, ROW_H),
                ] {
                    frame.rect_clipped(side, 0.0, theme.accent, body);
                }
            }
        }

        // 2. Frozen top column headers
        frame.surface(header_rect, theme.muted);
        for (col, header) in headers.iter().enumerate().take(last_col).skip(first_col) {
            let x = body.x + self.edges[col] - sx;
            let w = self.widths[col];
            let clip = Rect::new(x + PAD_X, rect.y, (w - PAD_X * 2.0).max(0.0), HEADER_H)
                .intersect(header_rect);
            frame.text(
                header_font,
                (x + PAD_X, header_baseline),
                first_line(header),
                theme.foreground,
                clip,
            );
            frame.rect_clipped(
                Rect::new(x + w - 1.0, rect.y, 1.0, HEADER_H),
                0.0,
                grid_line,
                header_rect,
            );
        }
        frame.rect_clipped(
            Rect::new(
                header_rect.x,
                header_rect.y + HEADER_H - 1.0,
                header_rect.w,
                1.0,
            ),
            0.0,
            grid_line,
            header_rect,
        );

        // 3. Frozen left `#` row-number column
        frame.surface(numbers_rect, theme.muted);
        for row in first_row..last_row {
            let y = body.y + row as f32 * ROW_H - sy;
            let label = (row + 1).to_string();
            let clip = Rect::new(rect.x + PAD_X, y, NUMBERS_W - PAD_X * 2.0, ROW_H)
                .intersect(numbers_rect);
            frame.text(
                mono_font,
                (rect.x + PAD_X, mono_baseline(y)),
                &label,
                theme.muted_foreground,
                clip,
            );
            frame.rect_clipped(
                Rect::new(rect.x, y + ROW_H - 1.0, NUMBERS_W, 1.0),
                0.0,
                grid_line,
                numbers_rect,
            );
        }
        frame.rect_clipped(
            Rect::new(rect.x + NUMBERS_W - 1.0, body.y, 1.0, body.h),
            0.0,
            grid_line,
            numbers_rect,
        );

        // 4. Top-left frozen corner cell `#`
        frame.surface(corner_rect, theme.muted);
        frame.text(
            header_font,
            (rect.x + PAD_X, header_baseline),
            "#",
            theme.muted_foreground,
            corner_rect,
        );
        frame.rect_clipped(
            Rect::new(rect.x + NUMBERS_W - 1.0, rect.y, 1.0, HEADER_H),
            0.0,
            grid_line,
            corner_rect,
        );
        frame.rect_clipped(
            Rect::new(rect.x, rect.y + HEADER_H - 1.0, NUMBERS_W, 1.0),
            0.0,
            grid_line,
            corner_rect,
        );

        // 5. Scrollbars (horizontal + vertical)
        if let Some((thumb_x, len, _)) = self.h_thumb(rect, col_count, row_count) {
            let alpha = if self.drag_h.is_some() { 0.55 } else { 0.32 };
            let bar = Rect::new(
                thumb_x,
                rect.y + rect.h - BAR_THICK - BAR_INSET,
                len,
                BAR_THICK,
            );
            frame.rounded(bar, BAR_THICK * 0.5, theme.foreground.alpha(alpha));
        }
        if let Some((thumb_y, len, _)) = self.v_thumb(rect, col_count, row_count) {
            let alpha = if self.drag_v.is_some() { 0.55 } else { 0.32 };
            let bar = Rect::new(
                rect.x + rect.w - BAR_THICK - BAR_INSET,
                thumb_y,
                BAR_THICK,
                len,
            );
            frame.rounded(bar, BAR_THICK * 0.5, theme.foreground.alpha(alpha));
        }

        // 6. Outer 1px border
        frame.rect(Rect::new(rect.x, rect.y, rect.w, 1.0), grid_line);
        frame.rect(
            Rect::new(rect.x, rect.y + rect.h - 1.0, rect.w, 1.0),
            grid_line,
        );
        frame.rect(Rect::new(rect.x, rect.y, 1.0, rect.h), grid_line);
        frame.rect(
            Rect::new(rect.x + rect.w - 1.0, rect.y, 1.0, rect.h),
            grid_line,
        );
    }

    #[cfg(test)]
    fn visible_columns(&self, col_count: usize) -> std::ops::Range<usize> {
        if col_count == 0 || self.edges.len() != col_count + 1 {
            return 0..0;
        }
        let body = self.body_rect(self.viewport);
        let first = self
            .edges
            .partition_point(|&edge| edge <= self.scroll_x)
            .saturating_sub(1)
            .min(col_count - 1);
        let last = self
            .edges
            .partition_point(|&edge| edge < self.scroll_x + body.w)
            .clamp(first + 1, col_count);
        first..last
    }
}

fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x <= rect.x + rect.w && y >= rect.y && y <= rect.y + rect.h
}

fn first_line(text: &str) -> &str {
    text.split(['\n', '\r']).next().unwrap_or(text)
}

fn clamp_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &text[..byte_idx],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Side};
    use std::time::{Duration, Instant};

    struct GridHost {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        grid: FastGridState,
        theme: Theme,
    }

    impl App for GridHost {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.theme = ui.theme();
            ui.open_dialog("preview");
            ui.sheet("preview")
                .side(Side::Right)
                .size(450)
                .children(|ui| {
                    self.grid
                        .show(ui, TAG_SOURCE_PREVIEW, &self.headers, &self.rows);
                });
        }

        fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
            if tag == TAG_SOURCE_PREVIEW {
                self.grid
                    .paint(frame, rect, self.theme, &self.headers, &self.rows);
            }
        }
    }

    #[test]
    fn fast_grid_virtualizes_512_columns_drags_to_end_and_selects_cells() {
        let headers: Vec<_> = (1..=512).map(|col| format!("Column {col}")).collect();
        let mut app = GridHost {
            rows: vec![headers.clone(), headers.clone()],
            headers,
            grid: FastGridState::default(),
            theme: Theme::light(),
        };
        let mut target = Offscreen::new(520.0, 280.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        let mut now = Instant::now();
        let mut frame = |context: &mut Context, app: &mut GridHost| {
            now += Duration::from_millis(50);
            context.input.time = Some(now);
            context.frame(&mut target, app);
        };
        for _ in 0..8 {
            frame(&mut context, &mut app);
        }

        // Idle frame does not bump revision (zero unnecessary repaints).
        let stable_rev = app.grid.revision;
        frame(&mut context, &mut app);
        assert_eq!(app.grid.revision, stable_rev);

        // Initially only the leftmost slice of columns is visible.
        let initial = app.grid.visible_columns(512);
        assert_eq!(initial.start, 0);
        assert!(initial.end < 16, "unexpected visible range {initial:?}");

        // Drag horizontal scrollbar thumb to the far right end.
        let rect = app.grid.viewport;
        let (thumb_x, thumb_len, _) = app.grid.h_thumb(rect, 512, 2).unwrap();
        let drag_y = rect.y + rect.h - BAR_THICK * 0.5 - BAR_INSET;
        context.input.pointer = Some((thumb_x + thumb_len * 0.5, drag_y));
        context.input.pressed = true;
        context.input.down = true;
        frame(&mut context, &mut app);
        context.input.pointer = Some((rect.x + rect.w - 4.0, drag_y));
        frame(&mut context, &mut app);
        context.input.released = true;
        context.input.down = false;
        frame(&mut context, &mut app);

        let at_end = app.grid.visible_columns(512);
        assert_eq!(at_end.end, 512);
        assert!(at_end.start > 495, "expected end slice, got {at_end:?}");

        // Click a visible cell near the left of the viewport body to select it.
        let body = app.grid.body_rect(rect);
        context.input.pointer = Some((body.x + 20.0, body.y + ROW_H * 0.5));
        context.input.pressed = true;
        context.input.down = true;
        frame(&mut context, &mut app);
        context.input.released = true;
        context.input.down = false;
        frame(&mut context, &mut app);
        let selected = app.grid.selected.expect("cell should be selected");
        assert_eq!(selected.0, 0);
        assert!(selected.1 >= at_end.start && selected.1 < at_end.end);

        // Scroll back to the first column via horizontal wheel.
        context.input.pointer = Some((body.x + 40.0, body.y + 20.0));
        context.input.scroll_x = -80_000.0;
        frame(&mut context, &mut app);
        assert_eq!(app.grid.visible_columns(512).start, 0);
    }

    #[test]
    fn fast_grid_ignores_clicks_behind_a_modal_dialog() {
        struct ModalHost {
            headers: Vec<String>,
            rows: Vec<Vec<String>>,
            grid: FastGridState,
            theme: Theme,
        }
        impl App for ModalHost {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                self.theme = ui.theme();
                self.grid
                    .show(ui, TAG_MERGED_PREVIEW, &self.headers, &self.rows);
                ui.open_dialog("cover");
                ui.dialog("cover").title("遮挡弹窗").children(|ui| {
                    ui.text("弹窗内容");
                });
            }
            fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
                if tag == TAG_MERGED_PREVIEW {
                    self.grid
                        .paint(frame, rect, self.theme, &self.headers, &self.rows);
                }
            }
        }

        let mut app = ModalHost {
            headers: vec!["姓名".into(), "金额".into()],
            rows: vec![vec!["甲".into(), "100".into()]],
            grid: FastGridState::default(),
            theme: Theme::light(),
        };
        let mut target = Offscreen::new(600.0, 400.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.0,
            ..Theme::light()
        });
        context.frame(&mut target, &mut app);
        context.frame(&mut target, &mut app);

        let body = app.grid.body_rect(app.grid.viewport);
        context.input.pointer = Some((body.x + 20.0, body.y + 12.0));
        context.input.pressed = true;
        context.input.down = true;
        context.frame(&mut target, &mut app);
        assert_eq!(
            app.grid.selected, None,
            "clicks on a modal overlay must not select cells behind it"
        );
    }
}
