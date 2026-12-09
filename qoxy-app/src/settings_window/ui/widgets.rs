//! 基础交互控件（按钮、单行输入框、胶囊开关）

use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, Margin, Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};

use super::fonts;
use super::icon::Glyph;
use super::theme::{BUTTON_HEIGHT, BUTTON_RADIUS, INPUT_RADIUS, Palette, Theme, centered_text_y, ease, scale_alpha};

/// 按钮视觉角色值对象
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonRole {
    /// 近黑或浅色实心，用于主要操作
    Primary,
    /// 控件填充、无描边，用于次级操作
    Secondary,
    /// 透明底，文字颜色由调用方指定
    Ghost(Color32),
}

/// 按钮控件值对象（包含规格与自身绘制/度量行为）
#[derive(Debug, Clone, Copy)]
pub struct Button<'a> {
    pub role: ButtonRole,
    pub glyph: Glyph,
    pub label: &'a str,

    pub pad_x: f32,
    pub height: f32,
    pub enabled: bool,
    pub min_width: f32,
}

/// 单行输入框控件值对象（包含规格与自身绘制/交互行为）
#[derive(Debug, Clone, Copy)]
pub struct TextInput<'a> {
    pub width: f32,
    pub height: f32,
    pub font_size: f32,

    pub mono: bool,
    pub lifted: bool,
    pub invalid: bool,
    pub digits_only: bool,
    pub placeholder: &'a str,
}

/// 胶囊开关控件值对象（包含标签规格与自身绘制/交互行为）
#[derive(Debug, Clone, Copy)]
pub struct ToggleSwitch<'a> {
    pub label: &'a str,
}

impl<'a> Button<'a> {
    /// 主按钮
    pub const fn primary(label: &'a str, min_width: f32) -> Self {
        Self {
            label,
            min_width,
            role: ButtonRole::Primary,
            glyph: Glyph::None,
            pad_x: 12.0,
            height: BUTTON_HEIGHT,
            enabled: true,
        }
    }

    /// 次按钮
    pub const fn secondary(label: &'a str, min_width: f32) -> Self {
        Self {
            label,
            min_width,
            role: ButtonRole::Secondary,
            glyph: Glyph::None,
            pad_x: 12.0,
            height: BUTTON_HEIGHT,
            enabled: true,
        }
    }

    /// 幽灵按钮
    pub const fn ghost(label: &'a str, height: f32, color: Color32) -> Self {
        Self {
            label,
            height,
            role: ButtonRole::Ghost(color),
            glyph: Glyph::None,
            pad_x: 4.0,
            enabled: true,
            min_width: 0.0,
        }
    }

    pub const fn with_glyph(mut self, glyph: Glyph) -> Self {
        self.glyph = glyph;
        self
    }

    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn with_pad_x(mut self, pad_x: f32) -> Self {
        self.pad_x = pad_x;
        self
    }

    /// 计算按钮占用宽度（含图标、6px 间距与左右内边距）
    pub fn measure(&self, ui: &Ui) -> f32 {
        let galley = ui.painter().layout_no_wrap(self.label.to_owned(), fonts::semibold(12.0), Color32::WHITE);
        (galley.size().x + self.glyph.advance() + self.pad_x * 2.0).ceil().max(self.min_width)
    }

    /// 渲染按钮并处理悬停、禁用、旋转加载动画与点击事件
    pub fn show(&self, ui: &mut Ui, theme: &Theme) -> Response {
        let width = self.measure(ui);
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(vec2(width, self.height), sense);

        if ui.is_rect_visible(rect) {
            self.paint(ui, theme.palette, rect, &response);
        }
        if self.enabled && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if self.glyph == Glyph::Spinner {
            ui.ctx().request_repaint();
        }
        response
    }

    fn paint(&self, ui: &Ui, palette: Palette, rect: Rect, response: &Response) {
        let hovered = self.enabled && response.hovered();
        let hover_t = ease(ui, response.id, hovered);
        let pressed_t = ease(ui, response.id.with("press"), self.enabled && response.is_pointer_button_down_on());
        let scale = egui::lerp(1.0..=0.98, pressed_t);
        let draw_rect = Rect::from_center_size(rect.center(), rect.size() * scale);
        let alpha = if self.enabled { 1.0 } else { 0.45 };

        let (fill, hover_fill, border, text) = self.colors(palette);
        let hover_text = match self.role {
            ButtonRole::Ghost(_) => palette.text,
            ButtonRole::Primary | ButtonRole::Secondary => text,
        };
        let bg = scale_alpha(fill.lerp_to_gamma(hover_fill, hover_t), alpha);
        let fg = scale_alpha(text.lerp_to_gamma(hover_text, hover_t), alpha);
        let stroke = scale_alpha(border, alpha);

        if self.role == ButtonRole::Primary && self.enabled {
            let shadow = Shadow {
                offset: [0, 1],
                blur: 2,
                spread: 0,
                color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 0x14),
            };
            ui.painter().add(shadow.as_shape(draw_rect, CornerRadius::same(BUTTON_RADIUS)));
        }

        ui.painter().rect(draw_rect, CornerRadius::same(BUTTON_RADIUS), bg, Stroke::new(1.0, stroke), StrokeKind::Inside);

        if response.has_focus() && self.enabled {
            let focus = draw_rect.expand(3.0);
            ui.painter().rect_stroke(focus, CornerRadius::same(BUTTON_RADIUS + 3), Stroke::new(2.0, palette.accent), StrokeKind::Outside);
        }

        let galley = ui.painter().layout_no_wrap(self.label.to_owned(), fonts::semibold(12.0), fg);
        let content_w = galley.size().x + self.glyph.advance();
        let start_x = draw_rect.center().x - content_w * 0.5;
        if self.glyph.extent() > 0.0 {
            let extent = self.glyph.extent();
            let icon_rect = Rect::from_center_size(pos2(start_x + extent * 0.5, draw_rect.center().y), vec2(extent, extent));
            #[allow(clippy::cast_possible_truncation)]
            let turns = (ui.input(|input| input.time) / 0.7) as f32;
            self.glyph.paint(ui.painter(), icon_rect, fg, turns);
        }
        let text_x = start_x + self.glyph.advance();
        let text_y = centered_text_y(draw_rect, &galley);
        ui.painter().galley(pos2(text_x, text_y), galley, fg);
    }

    const fn colors(&self, palette: Palette) -> (Color32, Color32, Color32, Color32) {
        match self.role {
            ButtonRole::Primary => (palette.action, palette.action_hover, palette.action, palette.on_action),
            ButtonRole::Secondary => (palette.control, palette.hover, Color32::TRANSPARENT, palette.text),
            ButtonRole::Ghost(color) => (Color32::TRANSPARENT, palette.hover, Color32::TRANSPARENT, color),
        }
    }
}

impl TextInput<'_> {
    /// 渲染单行输入框（单层热区不外扩、内部无框 TextEdit 垂直居中）
    pub fn show(&self, ui: &mut Ui, theme: &Theme, value: &mut String) -> Response {
        let palette = theme.palette;
        let (outer_rect, box_resp) = ui.allocate_exact_size(vec2(self.width, self.height), Sense::click());

        let font_id = if self.mono {
            fonts::mono_medium(self.font_size)
        } else {
            fonts::medium(self.font_size)
        };
        let pad_x = 10.0;
        let inner_rect = Rect::from_min_max(
            pos2(outer_rect.left() + pad_x, outer_rect.top() + 1.0),
            pos2((outer_rect.right() - pad_x).max(outer_rect.left() + pad_x + 8.0), outer_rect.bottom() - 1.0),
        );

        let edit_id = box_resp.id.with("edit");
        let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));
        let hovered = box_resp.hovered() || ui.rect_contains_pointer(outer_rect);

        if ui.is_rect_visible(outer_rect) {
            self.paint_chrome(ui, palette, outer_rect, edit_id, hovered, has_focus);
        }

        let mut child = ui.new_child(UiBuilder::new().max_rect(inner_rect));
        child.shrink_clip_rect(inner_rect);
        let edit = egui::TextEdit::singleline(value)
            .id(edit_id)
            .frame(egui::Frame::NONE)
            .margin(Margin::ZERO)
            .font(font_id.clone())
            .align(egui::Align2::LEFT_CENTER)
            .min_size(vec2(0.0, inner_rect.height()))
            .text_color(palette.text)
            .hint_text(egui::RichText::new(self.placeholder).font(font_id).color(palette.faint))
            .desired_width(inner_rect.width());
        let mut response = child.add(edit);

        if self.digits_only && value.chars().any(|c| !c.is_ascii_digit()) {
            value.retain(|c| c.is_ascii_digit());
            response.mark_changed();
        }

        if box_resp.clicked() {
            response.request_focus();
        }
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        response
    }

    fn paint_chrome(&self, ui: &Ui, palette: Palette, rect: Rect, id: egui::Id, hovered: bool, has_focus: bool) {
        let hover_t = ease(ui, id.with("hover"), hovered && !has_focus && !self.invalid && !self.lifted);
        let focus_t = ease(ui, id.with("focus"), has_focus && !self.invalid);
        let lift_t = ease(ui, id.with("lift"), self.lifted && !self.invalid);
        let radius = CornerRadius::same(INPUT_RADIUS);
        let fill = if self.invalid {
            palette.control
        } else {
            let hovered_fill = palette.control.lerp_to_gamma(palette.hover, hover_t);
            hovered_fill.lerp_to_gamma(palette.card, focus_t.max(lift_t))
        };
        let border = if self.invalid {
            palette.danger
        } else {
            let resting = Color32::TRANSPARENT.lerp_to_gamma(palette.border, lift_t);
            resting.lerp_to_gamma(palette.focus_border, focus_t)
        };
        ui.painter().rect(rect, radius, fill, Stroke::new(1.0, border), StrokeKind::Inside);
        if self.invalid {
            ui.painter().rect_stroke(rect, radius, Stroke::new(2.0, palette.danger_bg), StrokeKind::Outside);
        } else if focus_t > 0.01 {
            let ring = scale_alpha(palette.accent_soft, focus_t);
            ui.painter().rect_stroke(rect, radius, Stroke::new(2.0, ring), StrokeKind::Outside);
        }
    }
}

impl<'a> ToggleSwitch<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self { label }
    }

    /// 渲染 30×18 胶囊开关与右侧 11px 标签
    pub fn show(&self, ui: &mut Ui, theme: &Theme, checked: &mut bool) -> Response {
        let palette = theme.palette;
        let row_height = 24.0;
        let galley = ui.painter().layout_no_wrap(self.label.to_owned(), fonts::medium(11.0), palette.text);
        let total_w = 30.0 + 7.0 + galley.size().x;
        let (rect, mut response) = ui.allocate_exact_size(vec2(total_w, row_height), Sense::click());

        if response.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        if ui.is_rect_visible(rect) {
            let track_size = vec2(30.0, 18.0);
            let track_rect = Rect::from_center_size(pos2(rect.left() + track_size.x * 0.5, rect.center().y), track_size);
            let how_on = ease(ui, response.id, *checked);
            let track_fill = palette.switch_off.lerp_to_gamma(palette.accent, how_on);
            ui.painter().rect_filled(track_rect, CornerRadius::same(9), track_fill);

            if response.has_focus() {
                let focus = track_rect.expand(2.0);
                ui.painter().rect_stroke(focus, CornerRadius::same(11), Stroke::new(2.0, palette.accent), StrokeKind::Outside);
            }

            let knob_center = pos2(track_rect.left() + 9.0 + egui::lerp(0.0..=12.0, how_on), track_rect.center().y);
            let knob_rect = Rect::from_center_size(knob_center, vec2(12.0, 12.0));
            let shadow = Shadow {
                offset: [0, 0],
                blur: 2,
                spread: 0,
                color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 0x20),
            };
            ui.painter().add(shadow.as_shape(knob_rect, CornerRadius::same(6)));
            ui.painter().circle_filled(knob_center, 6.0, palette.knob);

            let text_y = centered_text_y(rect, &galley);
            ui.painter().galley(pos2(track_rect.right() + 7.0, text_y), galley, palette.text);
        }

        response
    }
}
