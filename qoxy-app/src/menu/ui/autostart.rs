//! 开机自启菜单模块：`AutoStartController` 端口与 `AutoStartMenu` 领域菜单对象

use anyhow::{Context, Result};
use tray_icon::menu::{CheckMenuItem, MenuId};

use super::{ClickOutcome, MenuEntry, SectionMenu};

/// 开机自启入站 UI 控制器端口
pub trait AutoStartController {
    fn is_enabled(&self) -> bool;
    fn enable(&mut self) -> Result<()>;
    fn disable(&mut self) -> Result<()>;
}

/// 开机自启菜单对象：负责勾选条目同步与切换
pub(super) struct AutoStartMenu {
    toggle: Option<CheckMenuItem>,
    controller: Box<dyn AutoStartController>,
}

impl AutoStartMenu {
    pub(super) fn new(controller: Box<dyn AutoStartController>) -> Self {
        Self { controller, toggle: None }
    }
}

impl MenuEntry for AutoStartMenu {
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let entry = CheckMenuItem::new("开机自启", true, self.controller.is_enabled(), None);
        section.append(&entry).context("添加开机自启菜单项失败")?;
        self.toggle = Some(entry);
        Ok(())
    }

    fn unmount(&mut self) {
        self.toggle = None;
    }

    fn sync(&mut self) {
        if let Some(entry) = &self.toggle {
            entry.set_checked(self.controller.is_enabled());
        }
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entry) = &self.toggle else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != entry.id() {
            return Ok(ClickOutcome::Ignored);
        }

        let result = if self.controller.is_enabled() {
            self.controller.disable()
        } else {
            self.controller.enable()
        };
        entry.set_checked(self.controller.is_enabled());
        result?;
        Ok(ClickOutcome::Handled)
    }
}
