//! 账号额度域菜单模块：`UsageController` 端口与 `UsageMenu` 领域菜单对象

use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem};

use super::{AccountRegion, AuthStateReader, ClickOutcome, MenuEntry, SectionMenu};

/// 账号套餐与额度摘要值对象
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    pub plan_name: String,
    pub quota_exceeded: bool,
    pub used_percentage: Option<f64>,
}

/// 账号额度加载三态
#[derive(Debug, Clone, PartialEq)]
pub enum UsageState {
    Loading,
    Loaded(UsageSummary),
    Failed,
}

/// 账号额度域入站 UI 控制器端口
pub trait UsageController {
    fn usage_state(&self) -> UsageState;
    fn refresh_usage(&mut self) -> Result<()>;
}

struct UsageEntries {
    refresh: MenuItem,
    summary: MenuItem,
}

/// 账号额度域菜单对象：负责额度文字行与「刷新额度」条目的构建、原地刷新与点击执行
pub(super) struct UsageMenu {
    auth: Arc<dyn AuthStateReader>,
    entries: Option<UsageEntries>,
    controller: Box<dyn UsageController>,
    mounted_region: Option<AccountRegion>,
}

impl UsageMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, controller: Box<dyn UsageController>) -> Self {
        Self {
            auth,
            controller,
            entries: None,
            mounted_region: None,
        }
    }
}

impl MenuEntry for UsageMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_region != self.auth.auth_state().region()
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        self.mounted_region = self.auth.auth_state().region();
        let Some(region) = self.mounted_region else {
            return Ok(());
        };

        let state = self.controller.usage_state();
        let summary = MenuItem::new(state.label(region), false, None);
        let refresh = MenuItem::new("刷新额度", true, None);
        section.append(&summary).context("添加额度状态菜单项失败")?;
        section.append(&refresh).context("添加刷新额度菜单项失败")?;

        self.entries = Some(UsageEntries { refresh, summary });
        Ok(())
    }

    fn unmount(&mut self) {
        self.entries = None;
        self.mounted_region = None;
    }

    fn sync(&mut self) {
        let (Some(entries), Some(region)) = (&self.entries, self.auth.auth_state().region()) else {
            return;
        };

        let state = self.controller.usage_state();
        entries.summary.set_text(state.label(region));
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entries) = &self.entries else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != entries.refresh.id() {
            return Ok(ClickOutcome::Ignored);
        }

        self.controller.refresh_usage()?;
        Ok(ClickOutcome::Handled)
    }
}

impl UsageState {
    pub(crate) fn label(&self, region: AccountRegion) -> String {
        let prefix = region.short_label();
        match self {
            Self::Loading => format!("{prefix} · 额度加载中..."),
            Self::Failed => format!("{prefix} · 额度获取失败"),
            Self::Loaded(summary) => format!("{prefix} · {}", summary.label()),
        }
    }
}

impl UsageSummary {
    fn label(&self) -> String {
        if self.quota_exceeded {
            return format!("{} · 额度已用尽", self.plan_name);
        }

        let Some(used_percentage) = self.used_percentage else {
            return self.plan_name.clone();
        };

        let pct = used_percentage.round().clamp(0.0, 100.0);
        format!("{} · 已用 {pct:.0}%", self.plan_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_usage_state_label_covers_all_states() {
        assert_eq!(UsageState::Loading.label(AccountRegion::International), "Intl · 额度加载中...");
        assert_eq!(UsageState::Failed.label(AccountRegion::China), "CN · 额度获取失败");
        assert_eq!(
            UsageState::Loaded(UsageSummary {
                plan_name: "Pro".to_owned(),
                quota_exceeded: false,
                used_percentage: Some(32.4),
            })
            .label(AccountRegion::International),
            "Intl · Pro · 已用 32%"
        );
        assert_eq!(
            UsageState::Loaded(UsageSummary {
                plan_name: "Free".to_owned(),
                quota_exceeded: true,
                used_percentage: Some(100.0),
            })
            .label(AccountRegion::China),
            "CN · Free · 额度已用尽"
        );
        assert_eq!(
            UsageState::Loaded(UsageSummary {
                plan_name: "Enterprise".to_owned(),
                quota_exceeded: false,
                used_percentage: None,
            })
            .label(AccountRegion::International),
            "Intl · Enterprise"
        );
    }
}
