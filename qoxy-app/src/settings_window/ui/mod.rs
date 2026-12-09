//! 跨平台独立配置窗口（`egui` / `eframe`，在 `settings` 子进程运行）

mod claude;
mod fonts;
mod icon;
mod model;
mod service;
mod theme;
mod widgets;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use claude::ClaudeSection;
use egui::{CornerRadius, IconData, Margin, RichText, Stroke, ViewportBuilder, ViewportCommand};
use icon::Glyph;
use model::ModelAliasSection;
pub use model::{Model, ModelCatalog, ModelPromotion};
use service::ServiceSection;
use theme::{BUTTON_HEIGHT, CARD_GAP, CONTENT_PAD_X, CONTENT_PAD_Y, INPUT_RADIUS, Theme, WINDOW_DEFAULT_SIZE, WINDOW_MIN_SIZE};
use widgets::Button;

use crate::settings::AppSettings;

const ACTION_BUTTON_MIN_WIDTH: f32 = 64.0;
const APP_ICON_SIZE: u32 = 128;
const APP_ICON_RGBA: &[u8] = include_bytes!("../../../assets/app_icon.rgba");

/// 配置窗口退出结果值对象
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsWindowResult {
    Saved,
    Cancelled,
}

/// 配置读写与打开配置文件端口（仅包含配置窗口所需方法）
pub trait SettingsEditor: Send + Sync {
    fn load(&self) -> AppSettings;
    fn save(&self, updated: AppSettings) -> Result<()>;
    fn open_config_file(&self) -> Result<()>;
}

/// 配置分区组件统一契约：各配置域区块自管编辑态、校验高亮与渲染
pub(super) trait SettingsSection {
    fn show(&mut self, ui: &mut egui::Ui, theme: &Theme);
    fn apply_to(&mut self, settings: &mut AppSettings) -> Result<(), String>;
}

/// 聚合根 SettingsWindow：顶层配置窗口编排器（实现 `eframe::App`）
pub struct SettingsWindow {
    baseline: AppSettings,
    sections: Vec<Box<dyn SettingsSection>>,
    settings: Arc<dyn SettingsEditor>,

    theme: Theme,
    system_theme: egui::Theme,

    saved: Arc<AtomicBool>,
    validation_error: Option<String>,
}

impl SettingsWindow {
    /// 启动独立配置窗口并阻塞直至窗口关闭
    ///
    /// # Errors
    ///
    /// 初始化 `eframe` 窗口或图形后端失败时返回错误。
    pub fn run(settings: Arc<dyn SettingsEditor>, models: Arc<dyn ModelCatalog>, logged_in: bool) -> Result<SettingsWindowResult> {
        let saved = Arc::new(AtomicBool::new(false));
        let window_saved = Arc::clone(&saved);

        let options = eframe::NativeOptions {
            viewport: settings_viewport(),
            system_font_fallback: false,
            ..eframe::NativeOptions::default()
        };

        eframe::run_native(
            "Qoxy 设置",
            options,
            Box::new(move |cc| {
                fonts::install(&cc.egui_ctx);
                let system_theme = cc.egui_ctx.theme();
                let theme = Theme::for_egui(system_theme);
                theme.apply(&cc.egui_ctx);

                let baseline = settings.load();
                let sections: Vec<Box<dyn SettingsSection>> = vec![
                    Box::new(ServiceSection::from(&baseline)),
                    Box::new(ClaudeSection::from(&baseline)),
                    Box::new(ModelAliasSection::new(models, &baseline.model_aliases, logged_in)),
                ];

                Ok(Box::new(Self {
                    theme,
                    baseline,
                    sections,
                    settings,
                    system_theme,
                    saved: window_saved,
                    validation_error: None,
                }))
            }),
        )
        .map_err(|err| anyhow!("运行配置窗口失败: {err}"))?;

        if saved.load(Ordering::Acquire) {
            Ok(SettingsWindowResult::Saved)
        } else {
            Ok(SettingsWindowResult::Cancelled)
        }
    }

    fn apply_theme(&mut self, ctx: &egui::Context, theme: Theme) {
        self.theme = theme;
        self.theme.apply(ctx);
    }

    fn try_save(&mut self, ctx: &egui::Context) {
        self.validation_error = None;
        let mut candidate = self.baseline.clone();

        for section in &mut self.sections {
            if let Err(msg) = section.apply_to(&mut candidate) {
                self.validation_error = Some(msg);
                return;
            }
        }

        if let Err(err) = self.settings.save(candidate) {
            self.validation_error = Some(format!("保存配置失败：{err}"));
            return;
        }

        self.saved.store(true, Ordering::Release);
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    #[cfg(target_os = "macos")]
    fn show_titlebar(&self, ui: &mut egui::Ui) {
        egui::Panel::top("settings_title").exact_size(theme::TITLEBAR_HEIGHT).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            let rect = ui.max_rect();
            let drag = ui.interact(rect, ui.scope_id().with("title_drag"), egui::Sense::DRAG);
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            self.theme.paint_window_title(ui, rect);
        });
    }

    fn show_footer(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        egui::Panel::bottom("settings_footer").frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            let top = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), top, Stroke::new(1.0, theme.palette.border));

            if let Some(error) = &self.validation_error {
                show_validation_bar(ui, &theme, error);
            }

            egui::Frame::new().inner_margin(Margin::symmetric(CONTENT_PAD_X, CONTENT_PAD_Y)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let open_config = Button::ghost("打开配置文件", BUTTON_HEIGHT, theme.palette.secondary).with_glyph(Glyph::Folder);
                    if open_config.show(ui, &theme).clicked()
                        && let Err(err) = self.settings.open_config_file()
                    {
                        self.validation_error = Some(format!("打开配置文件失败：{err}"));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::primary("保存", ACTION_BUTTON_MIN_WIDTH).show(ui, &theme).clicked() {
                            self.try_save(ui.ctx());
                        }

                        ui.add_space(8.0);

                        if Button::secondary("取消", ACTION_BUTTON_MIN_WIDTH).show(ui, &theme).clicked() {
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                });
            });
        });
    }

    fn show_body(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("settings_body_scroll").auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::NONE.inner_margin(Margin::symmetric(CONTENT_PAD_X, CONTENT_PAD_Y)).show(ui, |ui| {
                    for (index, section) in self.sections.iter_mut().enumerate() {
                        if index > 0 {
                            ui.add_space(CARD_GAP);
                        }
                        section.show(ui, &theme);
                    }
                });
            });
        });
    }
}

impl eframe::App for SettingsWindow {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let current = ui.ctx().theme();
        if current != self.system_theme {
            self.system_theme = current;
            self.apply_theme(ui.ctx(), Theme::for_egui(current));
        }

        self.theme.paint_backdrop(ui);

        #[cfg(target_os = "macos")]
        {
            self.show_titlebar(ui);
            frame.set_traffic_lights_position(ui.ctx(), egui::Rangef::new(0.0, theme::TITLEBAR_HEIGHT), theme::TITLE_PAD_X);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = frame;

        self.show_footer(ui);
        self.show_body(ui);
    }
}

fn settings_viewport() -> ViewportBuilder {
    let icon = Arc::new(IconData {
        rgba: APP_ICON_RGBA.to_vec(),
        width: APP_ICON_SIZE,
        height: APP_ICON_SIZE,
    });
    let viewport = ViewportBuilder::default()
        .with_title("Qoxy 设置")
        .with_icon(icon)
        .with_inner_size(WINDOW_DEFAULT_SIZE)
        .with_min_inner_size(WINDOW_MIN_SIZE)
        .with_max_inner_size([WINDOW_DEFAULT_SIZE[0], 4096.0]);

    #[cfg(target_os = "macos")]
    {
        viewport.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false).with_titlebar_buttons_shown(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        viewport
    }
}

fn show_validation_bar(ui: &mut egui::Ui, theme: &Theme, message: &str) {
    let palette = theme.palette;
    let margin = Margin {
        left: CONTENT_PAD_X,
        right: CONTENT_PAD_X,
        top: 10,
        bottom: 0,
    };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        egui::Frame::new()
            .fill(palette.danger_bg)
            .stroke(Stroke::new(1.0, palette.danger_line))
            .corner_radius(CornerRadius::same(INPUT_RADIUS))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme.paint_alert_icon(ui);
                    ui.add_space(8.0);
                    ui.label(RichText::new(message).size(11.0).color(palette.danger));
                });
            });
    });
}
