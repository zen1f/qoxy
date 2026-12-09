//! 模型别名卡片视图组件（拉取模型、加载骨架屏、未登录空态、内联失败重试与满宽分隔线滚动列表）

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use egui::scroll_area::ScrollBarVisibility;
use egui::{CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use super::SettingsSection;
use super::fonts;
use super::icon::Glyph;
use super::theme::{
    ALIAS_INPUT_HEIGHT, BUTTON_HEIGHT, CARD_PAD, INPUT_RADIUS, LIST_STAGGER, MODEL_ROW_HEIGHT, MOTION_FAST, MOTION_NORMAL, Theme, paint_left_centered_text,
};
use super::widgets::{Button, TextInput};
use crate::settings::{AppSettings, ModelAliasInput};

const SKELETON_ROW_COUNT: usize = 5;

/// 上游模型活动信息值对象
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelPromotion {
    pub active: bool,
    pub badge: Option<String>,
    pub window_end: Option<String>,
    pub description: Option<String>,
    pub window_start: Option<String>,

    pub discount_factor: Option<f64>,
    pub before_price_factor: Option<f64>,
}

/// 上游可用模型条目值对象
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub key: String,
    pub display_name: String,

    pub is_free: bool,
    pub price_factor: Option<f64>,
    pub original_price_factor: Option<f64>,
    pub promotion: Option<ModelPromotion>,
}

/// 上游模型目录查询端口（需跨线程在后台拉取模型列表）
pub trait ModelCatalog: Send + Sync {
    fn list_models(&self) -> anyhow::Result<Vec<Model>>;
}

enum FetchState {
    Idle,
    Loading {
        rx: Receiver<Result<Vec<Model>, String>>,
        started_at: Instant,
    },
    Failed(String),
}

struct AliasRow {
    key: String,
    aliases: String,
    display_name: String,

    is_free: bool,
    price_factor: Option<f64>,
    original_price_factor: Option<f64>,
    promotion: Option<ModelPromotion>,
}

/// 实体 ModelAliasSection：模型别名卡片组件，自管上游模型后台拉取与别名映射表格编辑态
pub struct ModelAliasSection {
    models: Arc<dyn ModelCatalog>,
    initial_aliases: HashMap<String, String>,

    rows: Vec<AliasRow>,
    state: FetchState,

    logged_in: bool,
    reveal_at: Option<Instant>,
    initial_fetched: bool,
}

impl ModelAliasSection {
    pub fn new(models: Arc<dyn ModelCatalog>, saved_aliases: &BTreeMap<String, String>, logged_in: bool) -> Self {
        let initial_aliases = group_aliases_by_model(saved_aliases);
        Self {
            models,
            logged_in,
            initial_aliases,
            rows: Vec::new(),
            state: FetchState::Idle,
            reveal_at: None,
            initial_fetched: false,
        }
    }

    fn begin_fetch(&mut self, ctx: &egui::Context) {
        if !self.logged_in || matches!(self.state, FetchState::Loading { .. }) {
            return;
        }

        let (tx, rx) = mpsc::channel();
        let models = Arc::clone(&self.models);
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let outcome = models.list_models().map_err(|err| err.to_string());
            let _ = tx.send(outcome);
            repaint_ctx.request_repaint();
        });

        self.state = FetchState::Loading {
            rx,
            started_at: Instant::now(),
        };
    }

    fn poll_fetch(&mut self) {
        let FetchState::Loading { rx, .. } = &self.state else {
            return;
        };

        match rx.try_recv() {
            Ok(Ok(fetched)) => {
                let edited: HashMap<&str, &str> = self.rows.iter().map(|row| (row.key.as_str(), row.aliases.as_str())).collect();
                let next_rows = fetched
                    .into_iter()
                    .map(|model| {
                        let aliases = edited
                            .get(model.key.as_str())
                            .copied()
                            .or_else(|| self.initial_aliases.get(&model.key).map(String::as_str))
                            .unwrap_or_default()
                            .to_owned();
                        AliasRow {
                            aliases,
                            key: model.key,
                            display_name: model.display_name,
                            is_free: model.is_free,
                            price_factor: model.price_factor,
                            original_price_factor: model.original_price_factor,
                            promotion: model.promotion,
                        }
                    })
                    .collect();

                self.rows = next_rows;
                self.reveal_at = Some(Instant::now());
                self.state = FetchState::Idle;
            }
            Ok(Err(message)) => {
                self.state = FetchState::Failed(message);
            }
            Err(TryRecvError::Disconnected) => {
                self.state = FetchState::Failed("模型拉取任务异常中断".to_owned());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn show_card_header(&self, ui: &mut Ui, theme: &Theme, card_w: f32) -> bool {
        let pad = f32::from(CARD_PAD);
        let is_loading = matches!(self.state, FetchState::Loading { .. });
        let button = if is_loading {
            Button::secondary("拉取中", 0.0).with_glyph(Glyph::Spinner).with_enabled(false)
        } else {
            Button::secondary("拉取模型", 0.0).with_glyph(Glyph::Refresh).with_enabled(self.logged_in)
        };
        let btn_w = button.measure(ui);

        ui.add_space(pad);
        let (row_rect, _) = ui.allocate_exact_size(vec2(card_w, BUTTON_HEIGHT), Sense::hover());

        let title_rect = Rect::from_min_max(pos2(row_rect.left() + pad, row_rect.top()), pos2(row_rect.right() - pad - btn_w - 12.0, row_rect.bottom()));
        paint_left_centered_text(ui, title_rect, "模型别名", fonts::semibold(14.0), theme.palette.text);

        let btn_rect = Rect::from_min_size(pos2(row_rect.right() - pad - btn_w, row_rect.top()), vec2(btn_w, BUTTON_HEIGHT));
        let mut btn_ui = ui.new_child(UiBuilder::new().max_rect(btn_rect));
        let clicked = button.show(&mut btn_ui, theme).clicked();

        ui.add_space(10.0);
        clicked
    }

    fn show_model_rows(&mut self, ui: &mut Ui, theme: &Theme, card_w: f32, scroll_h: f32) {
        if self.rows.is_empty() {
            theme.paint_hairline(ui);
            let (empty_rect, _) = ui.allocate_exact_size(vec2(card_w, (scroll_h - 1.0).max(0.0)), Sense::hover());
            let galley =
                ui.painter().layout_no_wrap("暂无可用模型，请点击右上角「拉取模型」重试".to_owned(), FontId::proportional(12.0), theme.palette.secondary);
            ui.painter().galley(
                pos2(empty_rect.center().x - galley.size().x * 0.5, empty_rect.center().y - galley.mesh_bounds.center().y),
                galley,
                theme.palette.secondary,
            );
            return;
        }

        let reveal_at = self.reveal_at;
        egui::ScrollArea::vertical()
            .id_salt("model_alias_scroll")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                ui.set_width(card_w);
                let mut animating = false;
                for (index, row) in self.rows.iter_mut().enumerate() {
                    let opacity = row_reveal_opacity(reveal_at, index);
                    if opacity < 1.0 {
                        animating = true;
                    }
                    ui.scope(|ui| {
                        ui.set_opacity(opacity);
                        row.show(ui, theme, card_w);
                    });
                }
                if animating {
                    ui.ctx().request_repaint();
                }
            });
    }
}

impl SettingsSection for ModelAliasSection {
    fn show(&mut self, ui: &mut Ui, theme: &Theme) {
        if !self.initial_fetched {
            self.initial_fetched = true;
            self.begin_fetch(ui.ctx());
        }
        self.poll_fetch();

        let card_w = ui.available_width().max(240.0);
        let card_h = ui.available_height().max(260.0);

        theme.card_frame(Margin::ZERO).show(ui, |ui| {
            ui.set_width(card_w);
            ui.set_min_height(card_h);
            let card_top = ui.cursor().top();

            if self.show_card_header(ui, theme, card_w) {
                self.begin_fetch(ui.ctx());
            }

            if !self.logged_in {
                let remaining = (card_h - (ui.cursor().top() - card_top)).max(0.0);
                show_logged_out_empty(ui, theme, card_w, remaining);
                return;
            }

            if let FetchState::Loading { started_at, .. } = &self.state {
                show_list_caption(ui, theme, card_w);
                let scroll_h = (card_h - (ui.cursor().top() - card_top)).max(0.0);
                show_loading_skeleton(ui, theme, card_w, scroll_h, *started_at);
                ui.ctx().request_repaint();
                return;
            }

            if let FetchState::Failed(detail) = &self.state {
                let retry_clicked = show_error_banner(ui, theme, card_w, detail);
                if retry_clicked {
                    self.begin_fetch(ui.ctx());
                    return;
                }
            }

            show_list_caption(ui, theme, card_w);
            let scroll_h = (card_h - (ui.cursor().top() - card_top)).max(0.0);
            self.show_model_rows(ui, theme, card_w, scroll_h);
        });
    }

    fn apply_to(&mut self, settings: &mut AppSettings) -> Result<(), String> {
        let inputs: Vec<ModelAliasInput> = self.rows.iter().map(ModelAliasInput::from).collect();
        settings.apply_model_aliases(&inputs);
        Ok(())
    }
}

impl AliasRow {
    fn show(&mut self, ui: &mut Ui, theme: &Theme, card_w: f32) {
        let palette = theme.palette;
        let pad = f32::from(CARD_PAD);
        let (row_rect, _) = ui.allocate_exact_size(vec2(card_w, MODEL_ROW_HEIGHT), Sense::hover());
        let hovered = ui.rect_contains_pointer(row_rect);
        let hover_t = ui.ctx().animate_bool_with_time_and_easing(
            ui.scope_id().with(("alias_row", self.key.as_str())),
            hovered,
            MOTION_FAST,
            egui::emath::easing::cubic_out,
        );
        if hover_t > 0.0 {
            let fill = egui::Color32::TRANSPARENT.lerp_to_gamma(palette.row_hover, hover_t);
            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, fill);
        }
        ui.painter().hline(row_rect.x_range(), row_rect.top() + 0.5, Stroke::new(1.0, palette.softline));

        let inner_w = (card_w - pad * 2.0).max(200.0);
        let gap = 14.0;
        let left_w = ((inner_w - gap) * 0.45).max(148.0).min((inner_w - gap - 80.0).max(148.0));
        let right_w = (inner_w - gap - left_w).max(80.0);

        let name_h = 16.0;
        let key_h = 13.0;
        let block_top = row_rect.center().y - (name_h + 1.0 + key_h) * 0.5;
        let left = row_rect.left() + pad;
        let name_rect = Rect::from_min_size(pos2(left, block_top), vec2(left_w, name_h));
        let key_rect = Rect::from_min_size(pos2(left, block_top + name_h + 1.0), vec2(left_w, key_h));
        let left_clip = Rect::from_min_size(pos2(left, row_rect.top()), vec2(left_w, MODEL_ROW_HEIGHT));

        self.paint_model_summary(ui, theme, name_rect, key_rect, left_clip);

        if let Some(tooltip) = self.tooltip_text() {
            let info_id = ui.scope_id().with(("model_info", self.key.as_str()));
            ui.interact(left_clip, info_id, Sense::hover()).on_hover_text(tooltip);
        }

        let input_rect = Rect::from_min_size(pos2(left + left_w + gap, row_rect.center().y - ALIAS_INPUT_HEIGHT * 0.5), vec2(right_w, ALIAS_INPUT_HEIGHT));
        let mut input_ui = ui.new_child(UiBuilder::new().max_rect(input_rect));
        let input = TextInput {
            width: right_w,
            height: ALIAS_INPUT_HEIGHT,
            font_size: 11.0,
            mono: false,
            lifted: hovered,
            invalid: false,
            digits_only: false,
            placeholder: "逗号分隔别名，留空不设",
        };
        input.show(&mut input_ui, theme, &mut self.aliases);
    }

    fn paint_model_summary(&self, ui: &Ui, theme: &Theme, name_rect: Rect, key_rect: Rect, left_clip: Rect) {
        let palette = theme.palette;
        let clipped = ui.painter().with_clip_rect(left_clip);

        let badge = self.multiplier_badge();
        let pill_pad_x = 5.0;
        let pill_gap = 6.0;
        let pill_h = 15.0;

        let pill_layout = badge.map(|(text, accent)| {
            let text_color = if accent { palette.accent } else { palette.secondary };
            let bg_color = if accent { palette.accent_soft } else { palette.control };
            let galley = clipped.layout_no_wrap(text, fonts::semibold(10.0), text_color);
            let width = galley.size().x + pill_pad_x * 2.0;
            (galley, width, text_color, bg_color)
        });

        let name_max_w = match &pill_layout {
            Some((_, pill_w, _, _)) => (name_rect.width() - pill_w - pill_gap).max(40.0),
            None => name_rect.width(),
        };
        let name_clip = Rect::from_min_size(name_rect.min, vec2(name_max_w, name_rect.height())).intersect(left_clip);
        let name_painter = ui.painter().with_clip_rect(name_clip);
        let name_galley = name_painter.layout_no_wrap(self.display_name.clone(), fonts::semibold(12.0), palette.text);
        let name_w = name_galley.size().x.min(name_max_w);
        let name_y = name_rect.center().y - name_galley.mesh_bounds.center().y;
        name_painter.galley(pos2(name_rect.left(), name_y), name_galley, palette.text);

        if let Some((pill_galley, pill_w, text_color, bg_color)) = pill_layout {
            let pill_x = name_rect.left() + name_w + pill_gap;
            let pill_rect = Rect::from_min_size(pos2(pill_x, name_rect.center().y - pill_h * 0.5), vec2(pill_w, pill_h));
            clipped.rect_filled(pill_rect, CornerRadius::same(4), bg_color);
            let text_x = pill_rect.left() + pill_pad_x;
            let text_y = pill_rect.center().y - pill_galley.mesh_bounds.center().y;
            clipped.galley(pos2(text_x, text_y), pill_galley, text_color);
        }

        let key_galley = clipped.layout_no_wrap(self.key.clone(), FontId::monospace(10.0), palette.secondary);
        let key_w = key_galley.size().x;
        let key_y = key_rect.center().y - key_galley.mesh_bounds.center().y;
        clipped.galley(pos2(key_rect.left(), key_y), key_galley, palette.secondary);

        if let Some(promo) = &self.promotion
            && let Some(promo_label) = promo.badge_label()
        {
            let promo_color = if promo.active { palette.accent } else { palette.faint };
            let promo_text = format!(" · {promo_label}");
            let promo_galley = clipped.layout_no_wrap(promo_text, FontId::proportional(10.0), promo_color);
            let promo_y = key_rect.center().y - promo_galley.mesh_bounds.center().y;
            clipped.galley(pos2(key_rect.left() + key_w, promo_y), promo_galley, promo_color);
        }
    }

    fn multiplier_badge(&self) -> Option<(String, bool)> {
        if self.is_free {
            let label = match self.price_factor {
                Some(factor) => format!("{} 免费", format_price_factor(factor)),
                None => "免费".to_owned(),
            };
            return Some((label, true));
        }

        let factor = self.price_factor?;
        let active_promo = self.promotion.as_ref().is_some_and(|promo| promo.active);
        Some((format_price_factor(factor), active_promo))
    }

    fn tooltip_text(&self) -> Option<String> {
        let mut lines = Vec::new();

        if let Some(factor) = self.price_factor {
            let mut price_line = format!("当前倍率：{}", format_price_factor(factor));
            if self.is_free {
                price_line.push_str("（免费）");
            }
            lines.push(price_line);
        } else if self.is_free {
            lines.push("当前倍率：免费".to_owned());
        }

        if let Some(orig) = self.original_price_factor.filter(|&v| v > 0.0) {
            lines.push(format!("原倍率：{}", format_price_factor(orig)));
        }

        if let Some(promo) = &self.promotion {
            lines.extend(promo.tooltip_lines());
        }

        let has_detail = self.promotion.is_some() || self.original_price_factor.is_some_and(|v| v > 0.0);
        has_detail.then(|| lines.join("\n"))
    }
}

impl ModelPromotion {
    fn badge_label(&self) -> Option<String> {
        let badge = self.badge.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        if self.active {
            return Some(format!("{badge}·生效中"));
        }

        Some(badge.to_owned())
    }

    fn tooltip_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let status = if self.active { "生效中" } else { "未到时段" };

        if let Some(desc) = self.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            lines.push(format!("活动：{desc}（{status}）"));
        } else if let Some(badge) = self.badge.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            lines.push(format!("活动：{badge}（{status}）"));
        }

        if let (Some(start), Some(end)) = (self.window_start.as_deref(), self.window_end.as_deref()) {
            lines.push(format!("活动时段：{start}–{end}"));
        }

        if let Some(before) = self.before_price_factor {
            lines.push(format!("活动前倍率：{}", format_price_factor(before)));
        }

        lines
    }
}

impl From<&AliasRow> for ModelAliasInput {
    fn from(row: &AliasRow) -> Self {
        Self {
            key: row.key.clone(),
            aliases: row.aliases.clone(),
        }
    }
}

fn format_price_factor(factor: f64) -> String {
    let formatted = format!("{factor:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}x")
}

fn group_aliases_by_model(saved_aliases: &BTreeMap<String, String>) -> HashMap<String, String> {
    let mut grouped: HashMap<&str, Vec<&str>> = HashMap::new();
    for (alias, target) in saved_aliases {
        grouped.entry(target.as_str()).or_default().push(alias.as_str());
    }

    grouped.into_iter().map(|(target, aliases)| (target.to_owned(), aliases.join(", "))).collect()
}

fn row_reveal_opacity(reveal_at: Option<Instant>, index: usize) -> f32 {
    let Some(started) = reveal_at else {
        return 1.0;
    };
    let linear = (started.elapsed().as_secs_f32() - index as f32 * LIST_STAGGER) / MOTION_NORMAL;
    let t = linear.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn show_list_caption(ui: &mut Ui, theme: &Theme, card_w: f32) {
    let pad = f32::from(CARD_PAD);
    let (rect, _) = ui.allocate_exact_size(vec2(card_w, 22.0), Sense::hover());
    let text_rect = Rect::from_min_max(pos2(rect.left() + pad, rect.top()), pos2(rect.right() - pad, rect.top() + 15.0));

    paint_left_centered_text(ui, text_rect, "上游模型", FontId::proportional(10.0), theme.palette.secondary);

    let right_galley = ui.painter().layout_no_wrap("别名映射".to_owned(), FontId::proportional(10.0), theme.palette.secondary);
    let right_x = text_rect.right() - right_galley.size().x;
    let right_y = text_rect.center().y - right_galley.mesh_bounds.center().y;
    ui.painter().galley(pos2(right_x, right_y), right_galley, theme.palette.secondary);
}

fn show_logged_out_empty(ui: &mut Ui, theme: &Theme, card_w: f32, remaining: f32) {
    theme.paint_hairline(ui);
    let box_h = (remaining - 1.0).max(128.0);
    ui.allocate_ui_with_layout(vec2(card_w, box_h), egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.set_width(card_w);
        ui.add_space(((box_h - 56.0) * 0.5).max(20.0));
        theme.paint_empty_mark(ui);
        ui.add_space(8.0);
        ui.label(RichText::new("登录后可拉取上游模型并设置别名").size(12.0).color(theme.palette.secondary));
    });
}

fn show_loading_skeleton(ui: &mut Ui, theme: &Theme, card_w: f32, scroll_h: f32, started_at: Instant) {
    let palette = theme.palette;
    let phase = (started_at.elapsed().as_secs_f32() * 2.6).sin() * 0.5 + 0.5;
    let alpha = 0.55 + phase * 0.45;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let sk_color = egui::Color32::from_rgba_unmultiplied(
        palette.skeleton.r(),
        palette.skeleton.g(),
        palette.skeleton.b(),
        (alpha * 255.0).round().clamp(0.0, 255.0) as u8,
    );

    let pad = f32::from(CARD_PAD);
    let inner_w = (card_w - pad * 2.0).max(200.0);
    let gap = 14.0;
    let left_w = ((inner_w - gap) * 0.45).clamp(148.0, 220.0);
    let right_w = (inner_w - gap - left_w).max(120.0);

    egui::ScrollArea::vertical()
        .id_salt("model_skeleton_scroll")
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.set_width(card_w);
            for _ in 0..SKELETON_ROW_COUNT {
                let (row_rect, _) = ui.allocate_exact_size(vec2(card_w, MODEL_ROW_HEIGHT), Sense::hover());
                ui.painter().hline(row_rect.x_range(), row_rect.top() + 0.5, Stroke::new(1.0, palette.softline));
                let p = ui.painter();

                let x0 = row_rect.left() + pad;
                let line1 = Rect::from_min_size(pos2(x0, row_rect.top() + 14.0), vec2(left_w, 9.0));
                let line2 = Rect::from_min_size(pos2(x0, row_rect.top() + 30.0), vec2(left_w * 0.64, 7.0));
                let input_rect = Rect::from_min_size(pos2(x0 + left_w + gap, row_rect.center().y - 15.0), vec2(right_w, 30.0));

                p.rect_filled(line1, CornerRadius::same(4), sk_color);
                p.rect_filled(line2, CornerRadius::same(4), sk_color);
                p.rect_filled(input_rect, CornerRadius::same(INPUT_RADIUS), sk_color);
            }
        });
}

fn show_error_banner(ui: &mut Ui, theme: &Theme, card_w: f32, detail: &str) -> bool {
    let palette = theme.palette;
    let mut retry_clicked = false;
    let pad = f32::from(CARD_PAD);
    let banner_w = (card_w - pad * 2.0).max(200.0);

    let margin = Margin {
        left: CARD_PAD,
        right: CARD_PAD,
        top: 0,
        bottom: 10,
    };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        egui::Frame::new()
            .fill(palette.danger_bg)
            .stroke(Stroke::new(1.0, palette.danger_line))
            .corner_radius(CornerRadius::same(INPUT_RADIUS))
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_width(banner_w - 20.0);
                ui.horizontal(|ui| {
                    theme.paint_alert_icon(ui);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("模型拉取失败").font(fonts::semibold(11.0)).color(palette.danger));
                        ui.add_space(1.0);
                        ui.label(RichText::new(detail).size(11.0).color(palette.danger));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        let retry = Button::ghost("重试", 24.0, palette.danger).with_pad_x(7.0);
                        if retry.show(ui, theme).clicked() {
                            retry_clicked = true;
                        }
                    });
                });
            });
    });
    retry_clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_group_aliases_by_model_preserves_sorted_order() {
        let mut saved = BTreeMap::new();
        saved.insert("sonnet".to_owned(), "claude-sonnet-4".to_owned());
        saved.insert("claude-4".to_owned(), "claude-sonnet-4".to_owned());
        saved.insert("fast".to_owned(), "qwen-turbo".to_owned());

        let grouped = group_aliases_by_model(&saved);
        assert_eq!(grouped.get("claude-sonnet-4").map(String::as_str), Some("claude-4, sonnet"));
        assert_eq!(grouped.get("qwen-turbo").map(String::as_str), Some("fast"));
    }

    #[test]
    fn test_alias_row_formats_multiplier_badge_and_promotion_tooltip() {
        let ult = AliasRow {
            key: "ultimate".to_owned(),
            aliases: String::new(),
            display_name: "Ultimate".to_owned(),
            is_free: false,
            price_factor: Some(2.0),
            original_price_factor: None,
            promotion: Some(ModelPromotion {
                active: false,
                badge: Some("错峰2折".to_owned()),
                window_start: Some("22:00".to_owned()),
                window_end: Some("08:00".to_owned()),
                description: Some("错峰时段2折优惠（10 PM-8 AM UTC+8）".to_owned()),
                discount_factor: Some(0.2),
                before_price_factor: Some(2.0),
            }),
        };
        assert_eq!(ult.multiplier_badge(), Some(("2x".to_owned(), false)));
        assert_eq!(ult.promotion.as_ref().and_then(ModelPromotion::badge_label).as_deref(), Some("错峰2折"));
        let tooltip = ult.tooltip_text().unwrap();
        assert!(tooltip.contains("当前倍率：2x"));
        assert!(tooltip.contains("错峰时段2折优惠"));
        assert!(tooltip.contains("22:00–08:00"));

        let free = AliasRow {
            key: "efficient".to_owned(),
            aliases: String::new(),
            display_name: "Efficient".to_owned(),
            is_free: true,
            price_factor: Some(0.0),
            original_price_factor: Some(0.1),
            promotion: None,
        };
        assert_eq!(free.multiplier_badge(), Some(("0x 免费".to_owned(), true)));
        assert!(free.tooltip_text().unwrap().contains("原倍率：0.1x"));
    }
}
