//! 可用模型域菜单模块：[`ModelView`]、[`ModelListState`]、[`ModelController`] 与 [`ModelsMenu`]

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem, PredefinedMenuItem, Submenu};

use super::{AuthStateReader, ClickOutcome, Clipboard, MenuEntry, SectionMenu};

const EMPTY_LABEL: &str = "暂无可用模型";
const FAILED_LABEL: &str = "模型获取失败";
const LOADING_LABEL: &str = "模型加载中...";
const REFRESH_LABEL: &str = "刷新模型";

/// 值对象 PromotionSummary：托盘菜单展示用的模型活动摘要
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromotionSummary {
    pub active: bool,
    pub badge: Option<String>,
    pub before_price_factor: Option<f64>,
}

/// 值对象 ModelView：托盘菜单展示用的单个可用模型摘要
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelView {
    pub key: String,
    pub display_name: String,

    pub is_free: bool,
    pub price_factor: Option<f64>,
    pub original_price_factor: Option<f64>,
    pub promotion: Option<PromotionSummary>,
}

/// 值对象 ModelListState：可用模型列表加载三态
#[derive(Debug, Clone, PartialEq)]
pub enum ModelListState {
    Loading,
    Loaded(Vec<ModelView>),
    Failed,
}

/// 可用模型域入站 UI 控制器端口
pub trait ModelController {
    fn model_list_state(&self) -> ModelListState;
    fn refresh_models(&mut self) -> Result<()>;
}

struct SubmenuChildren {
    refresh: MenuItem,
    key_by_id: HashMap<MenuId, String>,
    child_count: usize,

    _items: Vec<MenuItem>,
    _separator: PredefinedMenuItem,
}

struct ModelEntries {
    submenu: Submenu,
    children: SubmenuChildren,
    mounted_state: ModelListState,
}

/// 可用模型子菜单对象：登录后挂载单行 `Submenu`，点击模型项复制 `key`，底部提供「刷新模型」
pub(super) struct ModelsMenu {
    auth: Arc<dyn AuthStateReader>,
    entries: Option<ModelEntries>,
    clipboard: Arc<dyn Clipboard>,
    controller: Box<dyn ModelController>,
    mounted_visible: bool,
}

impl ModelsMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, controller: Box<dyn ModelController>, clipboard: Arc<dyn Clipboard>) -> Self {
        Self {
            auth,
            clipboard,
            controller,
            entries: None,
            mounted_visible: false,
        }
    }
}

impl MenuEntry for ModelsMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_visible != self.auth.auth_state().is_logged_in()
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let visible = self.auth.auth_state().is_logged_in();
        self.mounted_visible = visible;
        if !visible {
            return Ok(());
        }

        let state = self.controller.model_list_state();
        let entries = ModelEntries::mount(section, state)?;
        self.entries = Some(entries);
        Ok(())
    }

    fn unmount(&mut self) {
        self.entries = None;
        self.mounted_visible = false;
    }

    fn sync(&mut self) {
        let Some(entries) = &mut self.entries else {
            return;
        };

        let state = self.controller.model_list_state();
        entries.sync(state);
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entries) = &self.entries else {
            return Ok(ClickOutcome::Ignored);
        };

        if entries.is_refresh(menu_id) {
            self.controller.refresh_models()?;
            return Ok(ClickOutcome::Handled);
        }

        let Some(key) = entries.model_key(menu_id) else {
            return Ok(ClickOutcome::Ignored);
        };

        self.clipboard.copy(key)?;
        Ok(ClickOutcome::Handled)
    }
}

impl ModelEntries {
    fn mount(section: &mut SectionMenu<'_>, state: ModelListState) -> Result<Self> {
        let submenu = Submenu::new(state.submenu_title(), true);
        let children = SubmenuChildren::append_to(&submenu, &state)?;
        section.append(&submenu).context("添加可用模型子菜单失败")?;

        Ok(Self {
            submenu,
            children,
            mounted_state: state,
        })
    }

    fn sync(&mut self, state: ModelListState) {
        if self.mounted_state == state {
            return;
        }

        self.submenu.set_text(state.submenu_title());
        for _ in 0..self.children.child_count {
            let _ = self.submenu.remove_at(0);
        }
        self.children.child_count = 0;

        match SubmenuChildren::append_to(&self.submenu, &state) {
            Ok(children) => {
                self.children = children;
                self.mounted_state = state;
            }
            Err(err) => {
                tracing::warn!(%err, "同步可用模型子菜单项失败");
            }
        }
    }

    fn model_key(&self, menu_id: &MenuId) -> Option<&str> {
        self.children.key_by_id.get(menu_id).map(String::as_str)
    }

    fn is_refresh(&self, menu_id: &MenuId) -> bool {
        menu_id == self.children.refresh.id()
    }
}

impl SubmenuChildren {
    fn append_to(submenu: &Submenu, state: &ModelListState) -> Result<Self> {
        let mut items = Vec::new();
        let mut key_by_id = HashMap::new();
        let mut child_count = 0;

        match state {
            ModelListState::Loading => {
                let item = MenuItem::new(LOADING_LABEL, false, None);
                submenu.append(&item).context("添加模型加载状态菜单项失败")?;
                items.push(item);
                child_count += 1;
            }
            ModelListState::Failed => {
                let item = MenuItem::new(FAILED_LABEL, false, None);
                submenu.append(&item).context("添加模型失败状态菜单项失败")?;
                items.push(item);
                child_count += 1;
            }
            ModelListState::Loaded(models) if models.is_empty() => {
                let item = MenuItem::new(EMPTY_LABEL, false, None);
                submenu.append(&item).context("添加空模型状态菜单项失败")?;
                items.push(item);
                child_count += 1;
            }
            ModelListState::Loaded(models) => {
                items.reserve(models.len());
                key_by_id.reserve(models.len());
                for model in models {
                    let item = MenuItem::new(model.label(), true, None);
                    submenu.append(&item).context("添加可用模型菜单项失败")?;
                    key_by_id.insert(item.id().clone(), model.key.clone());
                    items.push(item);
                    child_count += 1;
                }
            }
        }

        let separator = PredefinedMenuItem::separator();
        submenu.append(&separator).context("添加模型子菜单分隔线失败")?;
        child_count += 1;

        let refresh = MenuItem::new(REFRESH_LABEL, true, None);
        submenu.append(&refresh).context("添加刷新模型菜单项失败")?;
        child_count += 1;

        Ok(Self {
            refresh,
            key_by_id,
            child_count,
            _items: items,
            _separator: separator,
        })
    }
}

impl ModelListState {
    fn submenu_title(&self) -> String {
        match self {
            Self::Loading => "可用模型 (加载中...)".to_owned(),
            Self::Failed => "可用模型 (获取失败)".to_owned(),
            Self::Loaded(models) => format!("可用模型 ({})", models.len()),
        }
    }
}

impl ModelView {
    pub(crate) fn label(&self) -> String {
        let name = self.display_name.trim();
        let base = if name.is_empty() || name == self.key {
            self.key.clone()
        } else {
            format!("{name} · {}", self.key)
        };

        let mut parts = vec![base];
        if let Some(pricing) = self.pricing_label() {
            parts.push(pricing);
        }
        if let Some(promo) = self.promotion.as_ref().and_then(PromotionSummary::label) {
            parts.push(promo);
        }
        parts.join(" · ")
    }

    fn pricing_label(&self) -> Option<String> {
        if self.is_free {
            let current = self.price_factor.map(format_price_factor);
            let original = self.original_price_factor.filter(|&v| v > 0.0).map(format_price_factor);
            return match (current, original) {
                (Some(curr), Some(orig)) => Some(format!("{curr} (免费, 原 {orig})")),
                (Some(curr), None) => Some(format!("{curr} (免费)")),
                (None, Some(orig)) => Some(format!("免费 (原 {orig})")),
                (None, None) => Some("免费".to_owned()),
            };
        }

        let current = self.price_factor?;
        let current_text = format_price_factor(current);
        let before = self
            .promotion
            .as_ref()
            .filter(|promo| promo.active)
            .and_then(|promo| promo.before_price_factor)
            .or(self.original_price_factor)
            .filter(|&orig| (orig - current).abs() > f64::EPSILON);

        match before {
            Some(orig) => Some(format!("{current_text} (原 {})", format_price_factor(orig))),
            None => Some(current_text),
        }
    }
}

impl PromotionSummary {
    pub(crate) fn label(&self) -> Option<String> {
        let badge = self.badge.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        if self.active {
            return Some(format!("{badge}·生效中"));
        }

        Some(badge.to_owned())
    }
}

fn format_price_factor(factor: f64) -> String {
    let formatted = format!("{factor:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}x")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_view_label_formats_display_name_key_pricing_and_promotion() {
        let named = ModelView {
            key: "ultimate".to_owned(),
            display_name: "Ultimate".to_owned(),
            ..ModelView::default()
        };
        assert_eq!(named.label(), "Ultimate · ultimate");

        let claude = ModelView {
            key: "claude".to_owned(),
            display_name: "Claude (via Ultimate)".to_owned(),
            price_factor: Some(2.0),
            promotion: Some(PromotionSummary {
                active: false,
                badge: Some("错峰2折".to_owned()),
                before_price_factor: Some(2.0),
            }),
            ..ModelView::default()
        };
        assert_eq!(claude.label(), "Claude (via Ultimate) · claude · 2x · 错峰2折");

        let active_promo = ModelView {
            key: "ultimate".to_owned(),
            display_name: "Ultimate".to_owned(),
            price_factor: Some(0.4),
            promotion: Some(PromotionSummary {
                active: true,
                badge: Some("错峰2折".to_owned()),
                before_price_factor: Some(2.0),
            }),
            ..ModelView::default()
        };
        assert_eq!(active_promo.label(), "Ultimate · ultimate · 0.4x (原 2x) · 错峰2折·生效中");

        let free = ModelView {
            key: "efficient".to_owned(),
            display_name: "Efficient".to_owned(),
            is_free: true,
            price_factor: Some(0.0),
            original_price_factor: Some(0.1),
            ..ModelView::default()
        };
        assert_eq!(free.label(), "Efficient · efficient · 0x (免费, 原 0.1x)");

        let same = ModelView {
            key: "gpt-5".to_owned(),
            display_name: "gpt-5".to_owned(),
            price_factor: Some(0.3),
            ..ModelView::default()
        };
        assert_eq!(same.label(), "gpt-5 · 0.3x");

        let blank = ModelView {
            key: "fast".to_owned(),
            display_name: "   ".to_owned(),
            ..ModelView::default()
        };
        assert_eq!(blank.label(), "fast");
    }

    #[test]
    fn test_model_list_state_submenu_title_covers_all_states() {
        assert_eq!(ModelListState::Loading.submenu_title(), "可用模型 (加载中...)");
        assert_eq!(ModelListState::Failed.submenu_title(), "可用模型 (获取失败)");
        assert_eq!(ModelListState::Loaded(Vec::new()).submenu_title(), "可用模型 (0)");
        assert_eq!(
            ModelListState::Loaded(vec![ModelView {
                key: "ultimate".to_owned(),
                display_name: "Ultimate".to_owned(),
                ..ModelView::default()
            }])
            .submenu_title(),
            "可用模型 (1)"
        );
    }
}
