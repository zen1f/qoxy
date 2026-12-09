//! 应用级菜单模块：`AppMenu`（版本信息与退出条目）

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem};

use super::{ClickOutcome, MenuEntry, SectionMenu};

const APP_VERSION_LABEL: &str = concat!("Qoxy v", env!("CARGO_PKG_VERSION"));

/// 应用级菜单对象：负责版本号展示项与「退出」条目
pub(super) struct AppMenu {
    quit: Option<MenuItem>,
}

impl AppMenu {
    pub(super) const fn new() -> Self {
        Self { quit: None }
    }
}

impl MenuEntry for AppMenu {
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let version = MenuItem::new(APP_VERSION_LABEL, false, None);
        section.append(&version).context("添加版本菜单项失败")?;

        let quit = MenuItem::new("退出", true, None);
        section.append(&quit).context("添加退出菜单项失败")?;
        self.quit = Some(quit);
        Ok(())
    }

    fn unmount(&mut self) {
        self.quit = None;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(quit) = &self.quit else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != quit.id() {
            return Ok(ClickOutcome::Ignored);
        }

        Ok(ClickOutcome::Quit)
    }
}
