//! 配置入口菜单模块：[`SettingsMenu`] 菜单对象

use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use tray_icon::menu::{MenuId, MenuItem};

use super::{AuthStateReader, ClickOutcome, MenuEntry, SectionMenu};
use crate::SettingsWindowLauncher;

/// 配置入口菜单对象：负责「配置...」条目的挂载与点击唤起
pub(super) struct SettingsMenu {
    auth: Arc<dyn AuthStateReader>,
    launcher: Box<dyn SettingsWindowLauncher>,

    entry: Option<MenuItem>,
}

impl SettingsMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, launcher: Box<dyn SettingsWindowLauncher>) -> Self {
        Self { auth, launcher, entry: None }
    }
}

impl MenuEntry for SettingsMenu {
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let entry = MenuItem::new("配置...", true, None);
        section.append(&entry).context("添加配置菜单项失败")?;
        self.entry = Some(entry);
        Ok(())
    }

    fn unmount(&mut self) {
        self.entry = None;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entry) = &self.entry else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != entry.id() {
            return Ok(ClickOutcome::Ignored);
        }

        let logged_in = self.auth.auth_state().is_logged_in();
        self.launcher.open_settings(logged_in).map_err(|err| anyhow!("打开配置窗口失败：{err}"))?;
        Ok(ClickOutcome::Handled)
    }
}
