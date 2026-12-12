//! 应用更新域托盘菜单模块（[`UpdateMenu`]、[`UpdateState`]、[`UpdateController`]）

use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem};

use super::{ClickOutcome, MenuEntry, SectionMenu};

/// 应用更新状态值对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available { version: String, release_url: String },
    Failed { message: String },
}

/// 应用更新域控制器入站端口（由 UI 层消费方定义）
pub trait UpdateController: Send + Sync {
    fn update_state(&self) -> UpdateState;
    fn check_update(&self);
    fn open_release_page(&self);
}

/// 托盘菜单更新条目：原地刷新文案与可点击态，点击后触发检查或跳转 GitHub Release 页面
pub(super) struct UpdateMenu {
    action: Option<MenuItem>,
    controller: Arc<dyn UpdateController>,
}

impl UpdateMenu {
    pub(super) fn new(controller: Arc<dyn UpdateController>) -> Self {
        Self { controller, action: None }
    }

    fn presentation(&self) -> (String, bool) {
        match self.controller.update_state() {
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Failed { .. } => ("检查更新".to_owned(), true),
            UpdateState::Checking => ("正在检查更新…".to_owned(), false),
            UpdateState::Available { version, .. } => (format!("有新版本 v{version}（前往下载）"), true),
        }
    }
}

impl MenuEntry for UpdateMenu {
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let (label, enabled) = self.presentation();
        let entry = MenuItem::new(label, enabled, None);
        section.append(&entry).context("添加检查更新菜单项失败")?;
        self.action = Some(entry);
        Ok(())
    }

    fn unmount(&mut self) {
        self.action = None;
    }

    fn sync(&mut self) {
        let Some(action) = &self.action else {
            return;
        };

        let (label, enabled) = self.presentation();
        action.set_text(label);
        action.set_enabled(enabled);
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(action) = &self.action else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != action.id() {
            return Ok(ClickOutcome::Ignored);
        }

        match self.controller.update_state() {
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Failed { .. } => self.controller.check_update(),
            UpdateState::Available { .. } => self.controller.open_release_page(),
            UpdateState::Checking => {}
        }

        Ok(ClickOutcome::Handled)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct FakeUpdateController {
        state: Mutex<UpdateState>,
        open_calls: AtomicUsize,
        check_calls: AtomicUsize,
    }

    impl FakeUpdateController {
        fn new(state: UpdateState) -> Self {
            Self {
                state: Mutex::new(state),
                open_calls: AtomicUsize::new(0),
                check_calls: AtomicUsize::new(0),
            }
        }

        fn set_state(&self, state: UpdateState) {
            *self.state.lock().unwrap() = state;
        }
    }

    impl UpdateController for FakeUpdateController {
        fn update_state(&self) -> UpdateState {
            self.state.lock().unwrap().clone()
        }

        fn check_update(&self) {
            self.check_calls.fetch_add(1, Ordering::Relaxed);
        }

        fn open_release_page(&self) {
            self.open_calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn test_update_menu_presentation_for_all_states() {
        let ctrl = Arc::new(FakeUpdateController::new(UpdateState::Idle));
        let menu = UpdateMenu::new(Arc::clone(&ctrl) as Arc<dyn UpdateController>);

        assert_eq!(menu.presentation(), ("检查更新".to_owned(), true));

        ctrl.set_state(UpdateState::Checking);
        assert_eq!(menu.presentation(), ("正在检查更新…".to_owned(), false));

        let available = UpdateState::Available {
            version: "1.2.0".to_owned(),
            release_url: "https://github.com/zen1f/qoxy/releases/tag/v1.2.0".to_owned(),
        };
        ctrl.set_state(available);
        assert_eq!(menu.presentation(), ("有新版本 v1.2.0（前往下载）".to_owned(), true));

        let failed = UpdateState::Failed { message: "network".to_owned() };
        ctrl.set_state(failed);
        assert_eq!(menu.presentation(), ("检查更新".to_owned(), true));
    }
}
