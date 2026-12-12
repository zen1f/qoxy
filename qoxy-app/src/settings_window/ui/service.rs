//! 服务配置卡片视图组件（监听地址、API Key、请求超时与 4 个运行开关）

use egui::{FontId, Margin, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::SettingsSection;
use super::fonts;
use super::icon::Glyph;
use super::theme::{CARD_PAD, FORM_COL_GAP, FORM_LABEL_WIDTH, FORM_ROW_GAP, INPUT_HEIGHT, Theme, paint_left_centered_text};
use super::widgets::{Button, TextInput, ToggleSwitch};
use crate::settings::{AppSettings, SettingsValidationError};

const TIMEOUT_INPUT_WIDTH: f32 = 120.0;

/// 实体 ServiceSection：服务配置卡片组件，自管表单编辑态、输入校验与字段高亮态
pub struct ServiceSection {
    addr: String,
    api_key: String,
    timeout_input: String,

    sticky: bool,
    debug_enabled: bool,
    auto_check_update: bool,
    report_turn_completion: bool,

    addr_invalid: bool,
    api_key_invalid: bool,
    timeout_invalid: bool,
}

impl ServiceSection {
    fn clear_invalid(&mut self) {
        self.addr_invalid = false;
        self.api_key_invalid = false;
        self.timeout_invalid = false;
    }

    fn parse_timeout(&self) -> Result<u64, String> {
        let trimmed = self.timeout_input.trim();
        if trimmed.is_empty() {
            return Err("请求超时不能为空（填 0 表示不限制）".to_owned());
        }

        trimmed.parse::<u64>().map_err(|_| "请求超时须为非负整数（0 表示不限制）".to_owned())
    }

    fn show_addr_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "监听地址", |ui, control_width| {
            let input = TextInput {
                width: control_width,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.addr_invalid,
                digits_only: false,
                placeholder: "127.0.0.1:27680",
            };
            if input.show(ui, theme, &mut self.addr).changed() {
                self.addr_invalid = false;
            }
        });
    }

    fn show_api_key_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "API Key", |ui, control_width| {
            let gap = 8.0;
            let regenerate = Button::secondary("重新生成", 0.0).with_glyph(Glyph::Regenerate);
            let btn_w = regenerate.measure(ui);
            let input = TextInput {
                width: (control_width - btn_w - gap).max(120.0),
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.api_key_invalid,
                digits_only: false,
                placeholder: "sk-qoxy-...",
            };
            if input.show(ui, theme, &mut self.api_key).changed() {
                self.api_key_invalid = false;
            }

            ui.add_space(gap);

            if regenerate.show(ui, theme).clicked() {
                self.api_key = AppSettings::generate_api_key();
                self.api_key_invalid = false;
            }
        });
    }

    fn show_timeout_row(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        form_row(ui, theme, inner_w, "请求超时", |ui, control_width| {
            let input = TextInput {
                width: TIMEOUT_INPUT_WIDTH,
                height: INPUT_HEIGHT,
                font_size: 12.0,
                mono: true,
                lifted: false,
                invalid: self.timeout_invalid,
                digits_only: true,
                placeholder: "3600",
            };
            if input.show(ui, theme, &mut self.timeout_input).changed() {
                self.timeout_invalid = false;
            }

            ui.add_space(8.0);
            let hint_w = (control_width - TIMEOUT_INPUT_WIDTH - 8.0).max(80.0);
            let (hint_rect, _) = ui.allocate_exact_size(vec2(hint_w, INPUT_HEIGHT), Sense::hover());
            paint_left_centered_text(ui, hint_rect, "秒（0 表示不限制）", FontId::proportional(11.0), theme.palette.secondary);
        });
    }

    fn show_switches(&mut self, ui: &mut Ui, theme: &Theme, inner_w: f32) {
        let gap = 12.0;
        let col_w = ((inner_w - gap) / 2.0).max(120.0);

        let (row1_rect, _) = ui.allocate_exact_size(vec2(inner_w, 24.0), Sense::hover());
        let r1_left = Rect::from_min_size(row1_rect.min, vec2(col_w, 24.0));
        let r1_right = Rect::from_min_size(pos2(r1_left.right() + gap, row1_rect.top()), vec2(col_w, 24.0));
        ui.new_child(UiBuilder::new().max_rect(r1_left)).scope(|ui| {
            ToggleSwitch::new("粘性会话").show(ui, theme, &mut self.sticky);
        });
        ui.new_child(UiBuilder::new().max_rect(r1_right)).scope(|ui| {
            ToggleSwitch::new("轮次完成上报").show(ui, theme, &mut self.report_turn_completion);
        });

        ui.add_space(6.0);

        let (row2_rect, _) = ui.allocate_exact_size(vec2(inner_w, 24.0), Sense::hover());
        let r2_left = Rect::from_min_size(row2_rect.min, vec2(col_w, 24.0));
        let r2_right = Rect::from_min_size(pos2(r2_left.right() + gap, row2_rect.top()), vec2(col_w, 24.0));
        ui.new_child(UiBuilder::new().max_rect(r2_left)).scope(|ui| {
            ToggleSwitch::new("开启 Debug 落盘").show(ui, theme, &mut self.debug_enabled);
        });
        ui.new_child(UiBuilder::new().max_rect(r2_right)).scope(|ui| {
            ToggleSwitch::new("自动检查更新").show(ui, theme, &mut self.auto_check_update);
        });
    }
}

impl SettingsSection for ServiceSection {
    fn show(&mut self, ui: &mut Ui, theme: &Theme) {
        let card_outer_w = ui.available_width();
        let inner_w = (card_outer_w - f32::from(CARD_PAD) * 2.0).max(240.0);

        theme.card_frame(Margin::same(CARD_PAD)).show(ui, |ui| {
            ui.set_width(inner_w);
            let (title_rect, _) = ui.allocate_exact_size(vec2(inner_w, 20.0), Sense::hover());
            paint_left_centered_text(ui, title_rect, "服务配置", fonts::semibold(14.0), theme.palette.text);
            ui.add_space(10.0);

            self.show_addr_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_api_key_row(ui, theme, inner_w);
            ui.add_space(FORM_ROW_GAP);

            self.show_timeout_row(ui, theme, inner_w);

            ui.add_space(12.0);
            theme.paint_hairline(ui);
            ui.add_space(12.0);

            self.show_switches(ui, theme, inner_w);
        });
    }

    fn apply_to(&mut self, settings: &mut AppSettings) -> Result<(), String> {
        self.clear_invalid();

        let timeout_seconds = match self.parse_timeout() {
            Ok(seconds) => seconds,
            Err(msg) => {
                self.timeout_invalid = true;
                return Err(msg);
            }
        };

        settings.addr.clone_from(&self.addr);
        settings.api_key.clone_from(&self.api_key);
        settings.timeout_seconds = timeout_seconds;
        settings.sticky = self.sticky;
        settings.debug_enabled = self.debug_enabled;
        settings.auto_check_update = self.auto_check_update;
        settings.report_turn_completion = self.report_turn_completion;

        if let Err(err) = settings.validate() {
            match err {
                SettingsValidationError::InvalidAddr => {
                    self.addr_invalid = true;
                    return Err(err.to_string());
                }
                SettingsValidationError::EmptyApiKey => {
                    self.api_key_invalid = true;
                    return Err(err.to_string());
                }
                SettingsValidationError::EmptyClaudeModel => {}
            }
        }

        Ok(())
    }
}

impl From<&AppSettings> for ServiceSection {
    fn from(settings: &AppSettings) -> Self {
        Self {
            addr: settings.addr.clone(),
            api_key: settings.api_key.clone(),
            timeout_input: settings.timeout_seconds.to_string(),
            sticky: settings.sticky,
            debug_enabled: settings.debug_enabled,
            auto_check_update: settings.auto_check_update,
            report_turn_completion: settings.report_turn_completion,
            addr_invalid: false,
            api_key_invalid: false,
            timeout_invalid: false,
        }
    }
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
    fn test_apply_to_marks_invalid_fields_and_writes_valid_values() {
        let mut settings = AppSettings {
            api_key: "sk-qoxy-test".to_owned(),
            ..AppSettings::default()
        };
        let mut section = ServiceSection::from(&settings);

        section.timeout_input = "abc".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(section.timeout_invalid);
        assert!(!section.addr_invalid);

        section.timeout_input = "120".to_owned();
        section.addr = "bad-addr".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(!section.timeout_invalid);
        assert!(section.addr_invalid);

        section.addr = "127.0.0.1:9090".to_owned();
        section.api_key = "   ".to_owned();
        assert!(section.apply_to(&mut settings).is_err());
        assert!(!section.addr_invalid);
        assert!(section.api_key_invalid);

        section.api_key = "sk-qoxy-updated".to_owned();
        section.sticky = false;
        assert!(section.apply_to(&mut settings).is_ok());
        assert!(!section.addr_invalid);
        assert!(!section.api_key_invalid);
        assert!(!section.timeout_invalid);
        assert_eq!(settings.addr, "127.0.0.1:9090");
        assert_eq!(settings.api_key, "sk-qoxy-updated");
        assert_eq!(settings.timeout_seconds, 120);
        assert!(!settings.sticky);
    }
}
