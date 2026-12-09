//! 配置窗口视觉令牌与主题对象（对齐 `docs/ui-design/index.html` Mist & Graphite）

use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, FontId, Margin, Rect, Sense, Stroke, StrokeKind, TextStyle, Ui, Visuals, pos2, vec2};

use super::fonts;
use super::icon::Glyph;

/// macOS 含内嵌 44px 标题栏，Windows/Linux 使用原生外框标题栏
#[cfg(target_os = "macos")]
pub const WINDOW_DEFAULT_SIZE: [f32; 2] = [560.0, 720.0];
#[cfg(not(target_os = "macos"))]
pub const WINDOW_DEFAULT_SIZE: [f32; 2] = [560.0, 676.0];
#[cfg(target_os = "macos")]
pub const WINDOW_MIN_SIZE: [f32; 2] = [560.0, 500.0];
#[cfg(not(target_os = "macos"))]
pub const WINDOW_MIN_SIZE: [f32; 2] = [560.0, 456.0];

#[cfg(target_os = "macos")]
pub const TITLEBAR_HEIGHT: f32 = 44.0;
#[cfg(target_os = "macos")]
pub const TITLE_PAD_X: f32 = 18.0;
pub const CONTENT_PAD_X: i8 = 20;
pub const CONTENT_PAD_Y: i8 = 14;
/// 控件颜色与位移过渡，对应设计稿 `--fast`
pub const MOTION_FAST: f32 = 0.16;
/// 状态进入过渡，对应设计稿 `--normal`
pub const MOTION_NORMAL: f32 = 0.24;
/// 模型行错峰间隔
pub const LIST_STAGGER: f32 = 0.04;
pub const CARD_RADIUS: u8 = 10;
pub const CARD_PAD: i8 = 14;
pub const CARD_GAP: f32 = 14.0;
pub const INPUT_RADIUS: u8 = 6;
pub const INPUT_HEIGHT: f32 = 32.0;
pub const ALIAS_INPUT_HEIGHT: f32 = 30.0;
pub const BUTTON_RADIUS: u8 = 7;
pub const BUTTON_HEIGHT: f32 = 32.0;
pub const FORM_LABEL_WIDTH: f32 = 120.0;
pub const FORM_COL_GAP: f32 = 16.0;
pub const FORM_ROW_GAP: f32 = 10.0;
pub const MODEL_ROW_HEIGHT: f32 = 52.0;

/// 双主题颜色令牌，取自设计稿 `.app-window` 的 sRGB 值
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub card: Color32,
    pub hover: Color32,
    pub window: Color32,
    pub control: Color32,
    pub row_hover: Color32,

    pub text: Color32,
    pub faint: Color32,
    pub border: Color32,
    pub softline: Color32,
    pub secondary: Color32,
    pub focus_border: Color32,

    pub accent: Color32,
    pub action: Color32,
    pub on_action: Color32,
    pub accent_soft: Color32,
    pub action_hover: Color32,

    pub knob: Color32,
    pub danger: Color32,
    pub shadow: Color32,
    pub skeleton: Color32,
    pub wash_top: Color32,
    pub danger_bg: Color32,
    pub switch_off: Color32,
    pub danger_line: Color32,
    pub wash_bottom: Color32,
}

/// 主题值对象：持有当前生效的颜色令牌与明暗模式，负责向 `egui::Context` 应用样式与绘制主题级画布元素
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    is_dark: bool,
    pub palette: Palette,
}

impl Theme {
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            palette: Palette::light(),
        }
    }

    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            palette: Palette::dark(),
        }
    }

    pub const fn for_egui(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Dark => Self::dark(),
            egui::Theme::Light => Self::light(),
        }
    }

    /// 将当前主题视觉与排版间距应用到 `egui::Context`
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_visuals(Visuals::from(self));
        ctx.global_style_mut(|style| {
            style.animation_time = MOTION_FAST;
            style.text_styles.insert(TextStyle::Heading, fonts::semibold(14.0));
            style.text_styles.insert(TextStyle::Body, FontId::proportional(12.0));
            style.text_styles.insert(TextStyle::Button, fonts::semibold(12.0));
            style.text_styles.insert(TextStyle::Small, FontId::proportional(11.0));
            style.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
            style.spacing.item_spacing = vec2(0.0, 0.0);
            style.spacing.scroll.floating = true;
            style.spacing.scroll.bar_width = 6.0;
            style.spacing.scroll.bar_inner_margin = 2.0;
            style.spacing.scroll.bar_outer_margin = 2.0;
            style.spacing.scroll.dormant_handle_opacity = 0.0;
            style.spacing.scroll.active_handle_opacity = 0.85;
            style.spacing.scroll.dormant_background_opacity = 0.0;
            style.spacing.scroll.foreground_color = false;
        });
    }

    /// 构造卡片：实色、1px 柔和描边、10px 圆角与柔和投影
    pub fn card_frame(&self, inner_margin: Margin) -> egui::Frame {
        let shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: self.palette.shadow,
        };
        egui::Frame::new()
            .fill(self.palette.card)
            .stroke(Stroke::new(1.0, self.palette.softline))
            .corner_radius(CornerRadius::same(CARD_RADIUS))
            .inner_margin(inner_margin)
            .shadow(shadow)
    }

    /// 绘制窗口底色和两枚径向色晕
    pub fn paint_backdrop(&self, ui: &Ui) {
        let rect = ui.max_rect();
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::ZERO, self.palette.window);
        let top_radius = farthest_corner(rect, rect.left_top()) * 0.58;
        paint_radial(painter, rect.left_top(), top_radius, self.palette.wash_top);
        let bottom_origin = pos2(rect.right(), rect.top() + rect.height() * 0.90);
        let bottom_radius = farthest_corner(rect, bottom_origin) * 0.62;
        paint_radial(painter, bottom_origin, bottom_radius, self.palette.wash_bottom);
    }

    /// 绘制 macOS 44px 内嵌标题条里的居中窗口标题
    #[cfg(target_os = "macos")]
    pub fn paint_window_title(&self, ui: &Ui, rect: Rect) {
        paint_centered(ui, rect, "Qoxy 设置", fonts::semibold(13.0), self.palette.text);
    }

    /// 未登录空态的 32px 方盒标记
    pub fn paint_empty_mark(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
        ui.painter().rect(rect, CornerRadius::same(9), self.palette.control, Stroke::new(1.0, self.palette.border), StrokeKind::Inside);
        let icon = Rect::from_center_size(rect.center(), vec2(17.0, 17.0));
        Glyph::Box.paint(ui.painter(), icon, self.palette.accent, 0.0);
    }

    /// 渲染水平 1px 分隔线
    pub fn paint_hairline(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, self.palette.softline);
    }

    /// 渲染 14×14 警告三角图标
    pub fn paint_alert_icon(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        Glyph::Alert.paint(ui.painter(), rect, self.palette.danger, 0.0);
    }
}

impl Palette {
    pub const fn light() -> Self {
        const ACCENT: Color32 = Color32::from_rgb(0x2D, 0x8F, 0xBF);
        const BORDER: Color32 = Color32::from_rgb(0xD5, 0xDC, 0xE1);
        Self {
            card: Color32::from_rgb(0xFC, 0xFD, 0xFD),
            hover: Color32::from_rgb(0xE2, 0xE8, 0xEC),
            window: Color32::from_rgb(0xEE, 0xF2, 0xF4),
            control: Color32::from_rgb(0xE4, 0xEA, 0xEE),
            row_hover: Color32::from_rgb(0xE4, 0xEA, 0xEE),

            text: Color32::from_rgb(0x1B, 0x1D, 0x20),
            faint: Color32::from_rgb(0x62, 0x6A, 0x72),
            border: BORDER,
            softline: Color32::from_rgb(0xE5, 0xE9, 0xEC),
            secondary: Color32::from_rgb(0x5E, 0x65, 0x6D),
            focus_border: mix_focus_border(ACCENT, BORDER),

            accent: ACCENT,
            action: Color32::from_rgb(0x20, 0x23, 0x28),
            on_action: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            accent_soft: Color32::from_rgb(0xDC, 0xEE, 0xF7),
            action_hover: Color32::from_rgb(0x36, 0x3B, 0x42),

            knob: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            danger: Color32::from_rgb(0xB4, 0x23, 0x32),
            shadow: Color32::from_rgba_unmultiplied_const(0x14, 0x23, 0x2C, 0x08),
            skeleton: Color32::from_rgb(0xDF, 0xE5, 0xE9),
            wash_top: Color32::from_rgba_unmultiplied_const(0x9B, 0xBE, 0xE2, 0x61),
            danger_bg: Color32::from_rgb(0xFD, 0xEC, 0xEF),
            switch_off: Color32::from_rgb(0xC5, 0xCD, 0xD3),
            danger_line: Color32::from_rgb(0xF3, 0xCB, 0xD1),
            wash_bottom: Color32::from_rgba_unmultiplied_const(0xBB, 0xD9, 0xD2, 0x40),
        }
    }

    pub const fn dark() -> Self {
        const ACCENT: Color32 = Color32::from_rgb(0x75, 0xC3, 0xE7);
        const BORDER: Color32 = Color32::from_rgb(0x45, 0x4D, 0x55);
        Self {
            card: Color32::from_rgb(0x24, 0x28, 0x2C),
            hover: Color32::from_rgb(0x39, 0x40, 0x47),
            window: Color32::from_rgb(0x19, 0x1D, 0x21),
            control: Color32::from_rgb(0x34, 0x3B, 0x41),
            row_hover: Color32::from_rgb(0x30, 0x37, 0x3D),

            text: Color32::from_rgb(0xF2, 0xF4, 0xF6),
            faint: Color32::from_rgb(0xA5, 0xAE, 0xB6),
            border: BORDER,
            softline: Color32::from_rgb(0x35, 0x3B, 0x41),
            secondary: Color32::from_rgb(0xAD, 0xB5, 0xBD),
            focus_border: mix_focus_border(ACCENT, BORDER),

            accent: ACCENT,
            action: Color32::from_rgb(0xED, 0xF2, 0xF5),
            on_action: Color32::from_rgb(0x1B, 0x23, 0x29),
            accent_soft: Color32::from_rgb(0x26, 0x3F, 0x4D),
            action_hover: Color32::from_rgb(0xFF, 0xFF, 0xFF),

            knob: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            danger: Color32::from_rgb(0xFF, 0xA1, 0xA7),
            shadow: Color32::from_rgba_unmultiplied_const(0x00, 0x00, 0x00, 0x12),
            skeleton: Color32::from_rgb(0x39, 0x40, 0x47),
            wash_top: Color32::from_rgba_unmultiplied_const(0x49, 0x74, 0x96, 0x2E),
            danger_bg: Color32::from_rgb(0x41, 0x2A, 0x30),
            switch_off: Color32::from_rgb(0x4B, 0x55, 0x5E),
            danger_line: Color32::from_rgb(0x69, 0x41, 0x4A),
            wash_bottom: Color32::from_rgba_unmultiplied_const(0x41, 0x71, 0x6F, 0x1F),
        }
    }
}

impl From<&Theme> for Visuals {
    fn from(theme: &Theme) -> Self {
        let palette = theme.palette;
        let mut visuals = if theme.is_dark { Self::dark() } else { Self::light() };
        visuals.panel_fill = palette.window;
        visuals.window_fill = palette.window;
        visuals.extreme_bg_color = palette.control;
        visuals.faint_bg_color = palette.hover;
        visuals.override_text_color = Some(palette.text);
        visuals.selection.bg_fill = palette.accent_soft;
        visuals.selection.stroke = Stroke::new(1.0, palette.text);
        visuals.text_cursor.stroke = Stroke::new(1.2, palette.accent);
        visuals.window_shadow = Shadow::NONE;
        visuals.popup_shadow = Shadow::NONE;

        visuals.widgets.noninteractive.bg_fill = palette.card;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.softline);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);

        visuals.widgets.inactive.bg_fill = palette.control;
        visuals.widgets.inactive.weak_bg_fill = palette.card;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.text);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(INPUT_RADIUS);

        visuals.widgets.hovered.bg_fill = palette.hover;
        visuals.widgets.hovered.weak_bg_fill = palette.hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.faint);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, palette.text);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(INPUT_RADIUS);

        visuals.widgets.active.bg_fill = palette.hover;
        visuals.widgets.active.weak_bg_fill = palette.hover;
        visuals.widgets.active.bg_stroke = Stroke::new(1.5, palette.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, palette.text);
        visuals.widgets.active.corner_radius = CornerRadius::same(INPUT_RADIUS);

        visuals
    }
}

/// 在指定矩形内绘制严格垂直居中的左对齐文字
pub fn paint_left_centered_text(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let y = centered_text_y(rect, &galley);
    ui.painter().galley(pos2(rect.left(), y), galley, color);
}

pub(super) fn centered_text_y(rect: Rect, galley: &egui::Galley) -> f32 {
    let bounds = galley.mesh_bounds;
    if bounds.is_positive() {
        rect.center().y - bounds.center().y
    } else {
        rect.center().y - galley.size().y * 0.5
    }
}

pub(super) fn ease(ui: &Ui, id: egui::Id, target: bool) -> f32 {
    ui.ctx().animate_bool_with_time_and_easing(id, target, MOTION_FAST, egui::emath::easing::cubic_out)
}

pub(super) fn scale_alpha(color: Color32, factor: f32) -> Color32 {
    if (factor - 1.0).abs() < f32::EPSILON {
        return color;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let alpha = (f32::from(color.a()) * factor).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied_const(color.r(), color.g(), color.b(), alpha)
}

const fn mix_channel(accent: u8, border: u8) -> u8 {
    let mixed = (accent as u32) * 65 + (border as u32) * 35;
    ((mixed + 50) / 100) as u8
}

const fn mix_focus_border(accent: Color32, border: Color32) -> Color32 {
    Color32::from_rgb(mix_channel(accent.r(), border.r()), mix_channel(accent.g(), border.g()), mix_channel(accent.b(), border.b()))
}

#[cfg(target_os = "macos")]
fn paint_centered(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let bounds = galley.mesh_bounds;
    let pos = if bounds.is_positive() {
        pos2(rect.center().x - bounds.center().x, rect.center().y - bounds.center().y)
    } else {
        pos2(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5)
    };
    ui.painter().galley(pos, galley, color);
}

fn farthest_corner(rect: Rect, origin: egui::Pos2) -> f32 {
    [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()].into_iter().map(|corner| corner.distance(origin)).fold(0.0, f32::max)
}

fn paint_radial(painter: &egui::Painter, origin: egui::Pos2, radius: f32, color: Color32) {
    if radius <= 1.0 || color.a() == 0 {
        return;
    }
    const STEPS: u32 = 40;
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(origin, color);
    for step in 0..=STEPS {
        let angle = step as f32 / STEPS as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(origin + vec2(angle.cos(), angle.sin()) * radius, Color32::TRANSPARENT);
    }
    for step in 0..STEPS {
        mesh.add_triangle(0, step + 1, step + 2);
    }
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_palette_matches_mist_graphite_tokens() {
        let light = Palette::light();
        assert_eq!(light.window, Color32::from_rgb(0xEE, 0xF2, 0xF4));
        assert_eq!(light.card, Color32::from_rgb(0xFC, 0xFD, 0xFD));
        assert_eq!(light.control, Color32::from_rgb(0xE4, 0xEA, 0xEE));
        assert_eq!(light.row_hover, Color32::from_rgb(0xE4, 0xEA, 0xEE));
        assert_eq!(light.focus_border, Color32::from_rgb(0x68, 0xAA, 0xCB));
        assert_eq!(light.text, Color32::from_rgb(0x1B, 0x1D, 0x20));
        assert_eq!(light.accent, Color32::from_rgb(0x2D, 0x8F, 0xBF));
        assert_eq!(light.action, Color32::from_rgb(0x20, 0x23, 0x28));
        assert_eq!(light.on_action, Color32::from_rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(light.switch_off, Color32::from_rgb(0xC5, 0xCD, 0xD3));

        let dark = Palette::dark();
        assert_eq!(dark.window, Color32::from_rgb(0x19, 0x1D, 0x21));
        assert_eq!(dark.card, Color32::from_rgb(0x24, 0x28, 0x2C));
        assert_eq!(dark.control, Color32::from_rgb(0x34, 0x3B, 0x41));
        assert_eq!(dark.row_hover, Color32::from_rgb(0x30, 0x37, 0x3D));
        assert_eq!(dark.focus_border, Color32::from_rgb(0x64, 0x9A, 0xB4));
        assert_eq!(dark.accent, Color32::from_rgb(0x75, 0xC3, 0xE7));
        assert_eq!(dark.action, Color32::from_rgb(0xED, 0xF2, 0xF5));
        assert_eq!(dark.on_action, Color32::from_rgb(0x1B, 0x23, 0x29));
        assert_eq!(dark.switch_off, Color32::from_rgb(0x4B, 0x55, 0x5E));
    }
}
