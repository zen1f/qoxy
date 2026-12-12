//! 状态栏菜单编排模块：按段初始化并编排各菜单对象，只负责整树重建、原地刷新与点击分发

mod app;
mod auth;
mod autostart;
mod icon;
mod log;
mod model;
mod proxy;
mod request;
mod settings;
mod update;
mod usage;

use std::sync::Arc;

use anyhow::{Context, Result};
use app::AppMenu;
pub use auth::AuthController;
use auth::{LoginMenu, LogoutMenu};
pub use autostart::AutoStartController;
use autostart::AutoStartMenu;
pub use icon::{IconState, StatusIcon};
pub use log::LogController;
use log::LogMenu;
use model::ModelsMenu;
pub use model::{ModelController, ModelListState, ModelView, PromotionSummary};
pub use proxy::ProxyController;
use proxy::{ProxyCopyMenu, ProxyStatusMenu};
use request::InFlightRequestsMenu;
pub use request::{InFlightRequestReader, InFlightRequestView};
use settings::SettingsMenu;
use tray_icon::menu::{IsMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use update::UpdateMenu;
pub use update::{UpdateController, UpdateState};
use usage::UsageMenu;
pub use usage::{UsageController, UsageState, UsageSummary};

use crate::{FileOpener, Notifier, SettingsWindowLauncher};

const SHORT_SESSION_ID_LEN: usize = 8;

/// 账号所属区域
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRegion {
    International,
    China,
}

/// 认证域对外状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Unauthenticated,
    LoggingIn,
    Expired,
    Authenticated { region: AccountRegion },
}

/// 认证状态只读查询端口（供各域菜单对象与只读控制器查询登录态）
pub trait AuthStateReader: Send + Sync {
    fn auth_state(&self) -> AuthState;
}

/// 本地代理运行状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyState {
    Stopped,
    Running { addr: String },
    Failed { reason: String },
}

/// 代理状态只读查询端口（供各域 UI 组件查询代理运行态）
pub trait ProxyStateReader: Send + Sync {
    fn proxy_state(&self) -> ProxyState;
}

/// 剪贴板出站端口
pub trait Clipboard: Send + Sync {
    fn copy(&self, text: &str) -> Result<()>;
}

/// 单个菜单条目的点击处理结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickOutcome {
    Ignored,
    Handled,
    Quit,
}

/// 菜单条目统一契约：各域菜单对象自管重建判断、挂载、原地刷新与点击
pub trait MenuEntry {
    fn needs_rebuild(&self) -> bool {
        false
    }

    /// 将当前状态对应的条目挂载到所属分段
    ///
    /// # Errors
    ///
    /// 添加菜单项失败时返回错误。
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()>;

    fn unmount(&mut self);

    fn sync(&mut self) {}

    /// 处理菜单点击事件
    ///
    /// # Errors
    ///
    /// 执行对应业务操作失败时返回错误。
    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome>;
}

/// 单个菜单分段构建视图：仅在首次追加条目时延迟插入段间分隔线，自动跳过空段
pub struct SectionMenu<'a> {
    menu: &'a Menu,
    has_items: bool,
    need_separator: bool,
}

struct MenuBuilder {
    menu: Menu,
    has_section: bool,
}

/// 状态栏菜单编排器：只负责分段初始化、重建/刷新调度、图标同步与事件分发
pub struct StatusMenu {
    sections: Vec<Vec<Box<dyn MenuEntry>>>,

    icon: StatusIcon,
    notifier: Box<dyn Notifier>,
}

impl StatusMenu {
    /// 初始化各域菜单对象、创建状态栏图标并挂载初始菜单
    ///
    /// # Errors
    ///
    /// 构建初始菜单或创建系统状态栏图标失败时返回错误。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        log: Box<dyn LogController>,
        auth: Arc<dyn AuthController>,
        proxy: Arc<dyn ProxyController>,
        usage: Box<dyn UsageController>,
        models: Box<dyn ModelController>,
        in_flight: Arc<dyn InFlightRequestReader>,
        opener: Box<dyn FileOpener>,
        notifier: Box<dyn Notifier>,
        autostart: Box<dyn AutoStartController>,
        clipboard: Arc<dyn Clipboard>,
        settings_window: Box<dyn SettingsWindowLauncher>,
        update: Arc<dyn UpdateController>,
    ) -> Result<Self> {
        let auth_state: Arc<dyn AuthStateReader> = Arc::clone(&auth) as Arc<dyn AuthStateReader>;
        let proxy_state: Arc<dyn ProxyStateReader> = Arc::clone(&proxy) as Arc<dyn ProxyStateReader>;
        let sections: Vec<Vec<Box<dyn MenuEntry>>> = vec![
            vec![
                Box::new(ProxyStatusMenu::new(Arc::clone(&auth_state), Arc::clone(&proxy))),
                Box::new(UsageMenu::new(Arc::clone(&auth_state), usage)),
            ],
            vec![Box::new(InFlightRequestsMenu::new(
                Arc::clone(&auth_state),
                Arc::clone(&proxy_state),
                in_flight,
            ))],
            vec![
                Box::new(ProxyCopyMenu::new(Arc::clone(&auth_state), proxy, Arc::clone(&clipboard))),
                Box::new(ModelsMenu::new(Arc::clone(&auth_state), models, clipboard)),
            ],
            vec![
                Box::new(LoginMenu::new(Arc::clone(&auth))),
                Box::new(SettingsMenu::new(Arc::clone(&auth_state), settings_window)),
                Box::new(AutoStartMenu::new(autostart)),
                Box::new(LogMenu::new(log, opener)),
                Box::new(LogoutMenu::new(auth)),
            ],
            vec![Box::new(UpdateMenu::new(update)), Box::new(AppMenu::new())],
        ];

        let icon = StatusIcon::new(auth_state, proxy_state, Menu::new())?;
        let mut status_menu = Self { icon, notifier, sections };

        let menu = status_menu.build_menu()?;
        status_menu.icon.set_menu(menu);
        Ok(status_menu)
    }

    /// 分发一次菜单点击事件并返回处理结果
    pub fn on_click(&mut self, menu_id: &MenuId) -> ClickOutcome {
        let outcome = match self.dispatch_click(menu_id) {
            Ok(ClickOutcome::Quit) => return ClickOutcome::Quit,
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::warn!(%err, "执行菜单操作失败");
                self.notifier.notify("Qoxy", &err.to_string());
                ClickOutcome::Handled
            }
        };

        self.refresh();
        outcome
    }

    /// 同步菜单与状态栏图标：任一条目结构变化时重建整棵菜单，否则原地刷新
    pub fn refresh(&mut self) {
        let needs_rebuild = self.sections.iter().flatten().any(|entry| entry.needs_rebuild());

        if needs_rebuild {
            match self.build_menu() {
                Ok(menu) => self.icon.set_menu(menu),
                Err(err) => tracing::warn!(%err, "重建状态栏菜单失败"),
            }
        } else {
            for entry in self.sections.iter_mut().flatten() {
                entry.sync();
            }
        }

        if let Err(err) = self.icon.sync() {
            tracing::warn!(%err, "更新状态栏图标失败");
        }
    }

    fn build_menu(&mut self) -> Result<Menu> {
        for entry in self.sections.iter_mut().flatten() {
            entry.unmount();
        }

        let mut builder = MenuBuilder::new();
        for section_entries in &mut self.sections {
            builder.section(|section| {
                for entry in section_entries.iter_mut() {
                    entry.mount(section)?;
                }
                Ok(())
            })?;
        }

        Ok(builder.finish())
    }

    fn dispatch_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        for entry in self.sections.iter_mut().flatten() {
            let outcome = entry.on_click(menu_id)?;
            if outcome != ClickOutcome::Ignored {
                return Ok(outcome);
            }
        }

        Ok(ClickOutcome::Ignored)
    }
}

impl MenuBuilder {
    fn new() -> Self {
        Self {
            menu: Menu::new(),
            has_section: false,
        }
    }

    fn section(&mut self, build: impl FnOnce(&mut SectionMenu<'_>) -> Result<()>) -> Result<&mut Self> {
        let mut section = SectionMenu {
            menu: &self.menu,
            has_items: false,
            need_separator: self.has_section,
        };

        build(&mut section)?;
        if section.has_items {
            self.has_section = true;
        }
        Ok(self)
    }

    fn finish(self) -> Menu {
        self.menu
    }
}

impl SectionMenu<'_> {
    /// 向当前分段追加一个菜单项；若为非首段的首个条目，自动前置分隔线
    ///
    /// # Errors
    ///
    /// 添加分隔线或菜单项失败时返回错误。
    pub fn append(&mut self, entry: &dyn IsMenuItem) -> Result<()> {
        if self.need_separator && !self.has_items {
            self.menu.append(&PredefinedMenuItem::separator()).context("添加分隔线失败")?;
        }

        self.menu.append(entry).context("添加菜单项失败")?;
        self.has_items = true;
        Ok(())
    }
}

impl ProxyState {
    pub(crate) fn status_label(&self) -> String {
        match self {
            Self::Stopped => "代理已停止".to_owned(),
            Self::Running { addr } => format!("运行中 · {addr}"),
            Self::Failed { reason } => format!("启动失败：{reason}"),
        }
    }
}

impl AuthState {
    pub const fn region(self) -> Option<AccountRegion> {
        match self {
            Self::Authenticated { region } => Some(region),
            Self::Unauthenticated | Self::LoggingIn | Self::Expired => None,
        }
    }

    pub const fn is_logged_in(self) -> bool {
        matches!(self, Self::Authenticated { .. })
    }
}

impl AccountRegion {
    /// 返回状态栏菜单中使用的区域简称
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::International => "Intl",
            Self::China => "CN",
        }
    }
}

pub(super) fn short_session_id(session_id: &str) -> String {
    session_id.chars().take(SHORT_SESSION_ID_LEN).collect()
}

pub(super) fn sync_submenu(submenu: &Submenu, items: &mut Vec<MenuItem>, title: &str, labels: &[String]) {
    submenu.set_text(title);
    submenu.set_enabled(!labels.is_empty());

    for (item, label) in items.iter().zip(labels.iter()) {
        item.set_text(label);
    }

    while items.len() > labels.len() {
        let idx = items.len() - 1;
        let _ = submenu.remove_at(idx);
        items.pop();
    }

    for label in labels.iter().skip(items.len()) {
        let item = MenuItem::new(label, false, None);
        if let Err(err) = submenu.append(&item) {
            tracing::warn!(%err, "追加会话子菜单项失败");
            break;
        }
        items.push(item);
    }
}
