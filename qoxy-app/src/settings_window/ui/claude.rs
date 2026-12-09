//! Claude 固定路由与空闲会话池配置卡片视图组件

use std::time::Duration;

use egui::{FontId, Margin, Sense, Ui, vec2};

use super::SettingsSection;
use super::fonts;
use super::theme::{CARD_PAD, FORM_COL_GAP, FORM_LABEL_WIDTH, FORM_ROW_GAP, INPUT_HEIGHT, Theme, paint_left_centered_text};
use super::widgets::{TextInput, ToggleSwitch};
use crate::settings::{AppSettings, SettingsValidationError};

const SHORT_INPUT_WIDTH: f32 = 88.0;
const RETRY_COUNT_WIDTH: f32 = 72.0;
const RETRY_INTERVAL_WIDTH: f32 = 88.0;

/// 实体 ClaudeSection：Claude 路由配置卡片组件，自管表单编辑态、时长解析校验与字段高亮态
pub struct ClaudeSection {
    enabled: bool,

    model: String,
    idle_timeout_input: String,
    keepalive_interval_input: String,
    keepalive_prompt: String,
    max_retries_input: String,
    retry_interval_input: String,

    model_invalid: bool,
    idle_timeout_invalid: bool,
    keepalive_interval_invalid: bool,
    max_retries_invalid: bool,
    retry_interval_invalid: bool,
}

impl ClaudeSection {
    fn clear_invalid(&mut self) {
        self.model_invalid = false;
        self.idle_timeout_invalid = false;
        self.keepalive_interval_invalid = false;
        self.max_retries_invalid = false;
        self.retry_interval_invalid = false;
    }

    fn show_header(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        ui.horizontal(|ui| {
            ui.set_width(inner_w);
            let (title_rect, _) = ui.allocate_exact_size(vec2(140.0, 24.0), Sense::hover());
            paint_left_centered_text(ui, title_rect, "Claude 路由", fonts::semibold(14.0), theme.palette.text);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ToggleSwitch::new("启用").show(ui, theme, &mut self.enabled);
            });
        });
    }

    fn show_model_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "模型名称", |ui, control_width| {
            let input = TextInput {
                width: control_width,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.model_invalid,
                digits_only: false,
                placeholder: "claude",
            };
            if input.show(ui, theme, &mut self.model).changed() {
                self.model_invalid = false;
            }
        });
    }

    fn show_idle_timeout_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "空闲过期", |ui, control_width| {
            let input = TextInput {
                width: SHORT_INPUT_WIDTH,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.idle_timeout_invalid,
                digits_only: false,
                placeholder: "1h",
            };
            if input.show(ui, theme, &mut self.idle_timeout_input).changed() {
                self.idle_timeout_invalid = false;
            }

            ui.add_space(8.0);
            let hint_w = (control_width - SHORT_INPUT_WIDTH - 8.0).max(80.0);
            let (hint_rect, _) = ui.allocate_exact_size(vec2(hint_w, INPUT_HEIGHT), Sense::hover());
            paint_left_centered_text(ui, hint_rect, "无请求后过期释放（0s 不过期）", FontId::proportional(11.0), theme.palette.secondary);
        });
    }

    fn show_keepalive_interval_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "续期间隔", |ui, control_width| {
            let input = TextInput {
                width: SHORT_INPUT_WIDTH,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.keepalive_interval_invalid,
                digits_only: false,
                placeholder: "8m",
            };
            if input.show(ui, theme, &mut self.keepalive_interval_input).changed() {
                self.keepalive_interval_invalid = false;
            }

            ui.add_space(8.0);
            let hint_w = (control_width - SHORT_INPUT_WIDTH - 8.0).max(80.0);
            let (hint_rect, _) = ui.allocate_exact_size(vec2(hint_w, INPUT_HEIGHT), Sense::hover());
            paint_left_centered_text(ui, hint_rect, "0s 关闭", FontId::proportional(11.0), theme.palette.secondary);
        });

        ui.add_space(4.0);
        let note_w = (inner_w - FORM_LABEL_WIDTH - FORM_COL_GAP).max(160.0);
        ui.horizontal(|ui| {
            ui.add_space(FORM_LABEL_WIDTH + FORM_COL_GAP);
            let (note_rect, _) = ui.allocate_exact_size(vec2(note_w, 16.0), Sense::hover());
            paint_left_centered_text(ui, note_rect, "服务端会话有效期推测为 10m，建议设置 ≤ 8m", FontId::proportional(10.5), theme.palette.secondary);
        });
    }

    fn show_keepalive_prompt_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "续期提示词", |ui, control_width| {
            let input = TextInput {
                width: control_width,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: false,
                lifted: false,
                invalid: false,
                digits_only: false,
                placeholder: "Reply with 1（留空使用默认值）",
            };
            input.show(ui, theme, &mut self.keepalive_prompt);
        });
    }

    fn show_session_create_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "创建重试", |ui, _control_width| {
            let retries_input = TextInput {
                width: RETRY_COUNT_WIDTH,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.max_retries_invalid,
                digits_only: true,
                placeholder: "5",
            };
            if retries_input.show(ui, theme, &mut self.max_retries_input).changed() {
                self.max_retries_invalid = false;
            }

            ui.add_space(6.0);
            let (times_rect, _) = ui.allocate_exact_size(vec2(48.0, INPUT_HEIGHT), Sense::hover());
            paint_left_centered_text(ui, times_rect, "次，间隔", FontId::proportional(11.0), theme.palette.secondary);

            ui.add_space(6.0);
            let interval_input = TextInput {
                width: RETRY_INTERVAL_WIDTH,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.retry_interval_invalid,
                digits_only: false,
                placeholder: "1s",
            };
            if interval_input.show(ui, theme, &mut self.retry_interval_input).changed() {
                self.retry_interval_invalid = false;
            }
        });
    }
}

impl SettingsSection for ClaudeSection {
    fn show(&mut self, ui: &mut Ui, theme: &Theme) {
        let card_outer_w = ui.available_width();
        let inner_w = (card_outer_w - f32::from(CARD_PAD) * 2.0).max(240.0);

        theme.card_frame(Margin::same(CARD_PAD)).show(ui, |ui| {
            ui.set_width(inner_w);
            self.show_header(ui, theme, inner_w);
            ui.add_space(10.0);

            self.show_model_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_idle_timeout_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_keepalive_interval_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_keepalive_prompt_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_session_create_row(ui, theme, inner_w);
        });
    }

    fn apply_to(&mut self, settings: &mut AppSettings) -> Result<(), String> {
        self.clear_invalid();

        let idle_timeout = match parse_duration_field(&self.idle_timeout_input, "空闲过期时长") {
            Ok(duration) => duration,
            Err(msg) => {
                self.idle_timeout_invalid = true;
                return Err(msg);
            }
        };

        let keepalive_interval = match parse_duration_field(&self.keepalive_interval_input, "续期间隔") {
            Ok(duration) => duration,
            Err(msg) => {
                self.keepalive_interval_invalid = true;
                return Err(msg);
            }
        };

        let max_retries = match parse_usize_field(&self.max_retries_input, "创建重试次数") {
            Ok(retries) => retries,
            Err(msg) => {
                self.max_retries_invalid = true;
                return Err(msg);
            }
        };

        let retry_interval = match parse_duration_field(&self.retry_interval_input, "创建重试间隔") {
            Ok(duration) => duration,
            Err(msg) => {
                self.retry_interval_invalid = true;
                return Err(msg);
            }
        };

        settings.claude = qoxy_core::ClaudeConfig {
            enabled: self.enabled,
            model: self.model.trim().to_owned(),
            pool: qoxy_core::PoolConfig { idle_timeout },
            keepalive: qoxy_core::KeepaliveConfig {
                prompt: self.keepalive_prompt.clone(),
                interval: keepalive_interval,
            },
            session_create: qoxy_core::SessionCreateConfig { max_retries, retry_interval },
        };

        if let Err(err) = settings.validate()
            && err == SettingsValidationError::EmptyClaudeModel
        {
            self.model_invalid = true;
            return Err(err.to_string());
        }

        Ok(())
    }
}

impl From<&AppSettings> for ClaudeSection {
    fn from(settings: &AppSettings) -> Self {
        let claude = &settings.claude;
        Self {
            enabled: claude.enabled,
            model: claude.model.clone(),
            idle_timeout_input: humantime::format_duration(claude.pool.idle_timeout).to_string(),
            keepalive_interval_input: humantime::format_duration(claude.keepalive.interval).to_string(),
            keepalive_prompt: claude.keepalive.prompt.clone(),
            max_retries_input: claude.session_create.max_retries.to_string(),
            retry_interval_input: humantime::format_duration(claude.session_create.retry_interval).to_string(),
            model_invalid: false,
            idle_timeout_invalid: false,
            keepalive_interval_invalid: false,
            max_retries_invalid: false,
            retry_interval_invalid: false,
        }
    }
}

fn parse_usize_field(raw: &str, label: &str) -> Result<usize, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label}不能为空"));
    }
    trimmed.parse::<usize>().map_err(|_| format!("{label}须为非负整数"))
}

fn parse_duration_field(raw: &str, label: &str) -> Result<Duration, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label}不能为空（例如 1s、8m、1h 或 0s）"));
    }
    humantime::parse_duration(trimmed).map_err(|_| format!("{label}格式无效，请输入如 1s、8m、1h 或 0s"))
}

fn form_row(ui: &mut Ui, theme: &Theme, inner_w: f32, label: &str, control: impl FnOnce(&mut Ui, f32)) {
    let control_w = (inner_w - FORM_LABEL_WIDTH - FORM_COL_GAP).max(160.0);

    ui.horizontal(|ui| {
        let (label_rect, _) = ui.allocate_exact_size(vec2(FORM_LABEL_WIDTH, INPUT_HEIGHT), Sense::hover());
        paint_left_centered_text(ui, label_rect, label, fonts::medium(12.0), theme.palette.text);
        ui.add_space(FORM_COL_GAP);
        control(ui, control_w);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_claude_section_validates_durations_and_empty_model() {
        let mut settings = AppSettings {
            api_key: "sk-qoxy-test".to_owned(),
            ..AppSettings::default()
        };
        let mut section = ClaudeSection::from(&settings);
        assert_eq!(section.idle_timeout_input, "1h");
        assert_eq!(section.keepalive_interval_input, "8m");
        assert_eq!(section.retry_interval_input, "1s");

        section.idle_timeout_input = "not-a-duration".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(section.idle_timeout_invalid);
        assert!(!section.model_invalid);

        section.idle_timeout_input = "30m".to_owned();
        section.keepalive_interval_input = "bad".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(!section.idle_timeout_invalid);
        assert!(section.keepalive_interval_invalid);

        section.keepalive_interval_input = "0s".to_owned();
        section.retry_interval_input = "oops".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(!section.keepalive_interval_invalid);
        assert!(section.retry_interval_invalid);

        section.retry_interval_input = "5s".to_owned();
        section.model = "   ".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(!section.retry_interval_invalid);
        assert!(section.model_invalid);

        section.model = "claude-custom".to_owned();
        section.max_retries_input = "7".to_owned();
        assert!(section.apply_to(&mut settings).is_ok());
        assert!(!section.model_invalid);
        assert_eq!(settings.claude.model, "claude-custom");
        assert_eq!(settings.claude.pool.idle_timeout, Duration::from_secs(1800));
        assert_eq!(settings.claude.keepalive.interval, Duration::ZERO);
        assert_eq!(settings.claude.session_create.max_retries, 7);
        assert_eq!(settings.claude.session_create.retry_interval, Duration::from_secs(5));
    }
}
