//! 设计稿线性图标（24×24 viewBox，圆角描边）

use egui::epaint::PathStroke;
use egui::{Color32, Painter, Pos2, Rect, Shape, pos2, vec2};

/// 线性矢量图标值对象
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// 无图标
    None,
    /// 警告三角
    Alert,
    /// 立体方盒
    Box,
    /// 双箭头刷新环
    Refresh,
    /// 交叉循环箭头
    Regenerate,
    /// 文件夹轮廓
    Folder,
    /// 旋转弧形加载环
    Spinner,
}

impl Glyph {
    /// 图标边长；`None` 为 0
    pub const fn extent(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Alert | Self::Folder => 14.0,
            Self::Box => 17.0,
            Self::Refresh | Self::Regenerate => 13.0,
            Self::Spinner => 12.0,
        }
    }

    /// 图标加上与文字的 6px 间距；无图标时为 0
    pub fn advance(self) -> f32 {
        let extent = self.extent();
        if extent == 0.0 { 0.0 } else { extent + 6.0 }
    }

    /// 在 `rect` 内绘制自身图标；`turns` 仅用于 [`Self::Spinner`] 的旋转圈数
    pub fn paint(self, painter: &Painter, rect: Rect, color: Color32, turns: f32) {
        match self {
            Self::None => {}
            Self::Alert => paint_alert(painter, rect, color),
            Self::Box => paint_box(painter, rect, color),
            Self::Refresh => paint_refresh(painter, rect, color),
            Self::Regenerate => paint_regenerate(painter, rect, color),
            Self::Folder => paint_folder(painter, rect, color),
            Self::Spinner => paint_spinner(painter, rect, color, turns),
        }
    }
}

fn paint_alert(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = view_stroke(rect, 1.8, color);
    stroke_closed(painter, rect, &[(12.0, 4.2), (20.6, 19.2), (3.4, 19.2)], &stroke);
    stroke_open(painter, rect, &[(12.0, 9.0), (12.0, 13.0)], &stroke);
    let dot = map_point(rect, 12.0, 16.6);
    painter.circle_filled(dot, rect.width() * (1.15 / 24.0), color);
}

fn paint_box(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = view_stroke(rect, 1.7, color);
    stroke_closed(painter, rect, &[(12.0, 3.0), (20.0, 7.5), (20.0, 16.5), (12.0, 21.0), (4.0, 16.5), (4.0, 7.5)], &stroke);
    stroke_open(painter, rect, &[(4.0, 7.5), (12.0, 12.0), (20.0, 7.5)], &stroke);
    stroke_open(painter, rect, &[(12.0, 12.0), (12.0, 21.0)], &stroke);
}

fn paint_refresh(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = view_stroke(rect, 1.8, color);
    stroke_open(painter, rect, &[(6.2, 9.2), (7.4, 6.3), (10.6, 4.8), (14.2, 4.9), (17.4, 6.6), (18.7, 8.4), (20.0, 8.0)], &stroke);
    stroke_open(painter, rect, &[(20.0, 7.0), (20.0, 12.0), (15.0, 12.0)], &stroke);
    stroke_open(painter, rect, &[(17.8, 15.6), (16.6, 18.2), (13.2, 19.5), (9.4, 19.3), (6.6, 17.6), (5.2, 16.0), (4.0, 16.0)], &stroke);
    stroke_open(painter, rect, &[(4.0, 17.0), (4.0, 12.0), (9.0, 12.0)], &stroke);
}

fn paint_regenerate(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = view_stroke(rect, 1.8, color);
    stroke_open(painter, rect, &[(15.0, 4.0), (19.0, 8.0), (15.0, 12.0)], &stroke);
    stroke_open(painter, rect, &[(19.0, 8.0), (8.2, 8.0), (5.6, 9.2), (4.2, 11.8)], &stroke);
    stroke_open(painter, rect, &[(9.0, 20.0), (5.0, 16.0), (9.0, 12.0)], &stroke);
    stroke_open(painter, rect, &[(5.0, 16.0), (15.8, 16.0), (18.4, 14.8), (19.8, 12.2)], &stroke);
}

fn paint_folder(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = view_stroke(rect, 1.8, color);
    stroke_closed(
        painter,
        rect,
        &[
            (5.2, 5.0),
            (9.0, 5.0),
            (11.0, 7.0),
            (19.0, 7.0),
            (21.0, 9.0),
            (21.0, 17.0),
            (19.0, 19.0),
            (5.0, 19.0),
            (3.0, 17.0),
            (3.0, 9.0),
            (5.2, 7.0),
        ],
        &stroke,
    );
}

fn paint_spinner(painter: &Painter, rect: Rect, color: Color32, turns: f32) {
    let radius = (rect.width().min(rect.height()) - 1.5) * 0.5;
    let center = rect.center();
    let start = turns * std::f32::consts::TAU;
    let sweep = std::f32::consts::TAU * 0.75;
    let steps = 18;
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let angle = start + sweep * (step as f32 / steps as f32);
        points.push(center + vec2(angle.cos(), angle.sin()) * radius);
    }
    painter.add(Shape::Path(egui::epaint::PathShape::line(points, PathStroke::new(1.5, color))));
}

fn view_stroke(rect: Rect, view_width: f32, color: Color32) -> PathStroke {
    PathStroke::new(view_width * rect.width() / 24.0, color)
}

fn stroke_open(painter: &Painter, rect: Rect, points: &[(f32, f32)], stroke: &PathStroke) {
    painter.add(Shape::Path(egui::epaint::PathShape::line(map_points(rect, points), stroke.clone())));
}

fn stroke_closed(painter: &Painter, rect: Rect, points: &[(f32, f32)], stroke: &PathStroke) {
    painter.add(Shape::Path(egui::epaint::PathShape::closed_line(map_points(rect, points), stroke.clone())));
}

fn map_points(rect: Rect, points: &[(f32, f32)]) -> Vec<Pos2> {
    points.iter().copied().map(|(x, y)| map_point(rect, x, y)).collect()
}

fn map_point(rect: Rect, x: f32, y: f32) -> Pos2 {
    pos2(rect.left() + x / 24.0 * rect.width(), rect.top() + y / 24.0 * rect.height())
}
