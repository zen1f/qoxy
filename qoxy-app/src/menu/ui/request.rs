//! 进行中请求域菜单模块：[`InFlightRequestView`]、[`InFlightRequestReader`] 与 [`InFlightRequestsMenu`]

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem, Submenu};

use super::{AuthStateReader, ClickOutcome, MenuEntry, ProxyState, ProxyStateReader, SectionMenu, short_session_id, sync_submenu};

/// 值对象 InFlightRequestView：托盘菜单展示用的在途请求摘要
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightRequestView {
    pub id: u64,
    pub model: String,
    pub preview: Option<String>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,

    pub started_at: Instant,
}

/// 在途请求只读查询端口
pub trait InFlightRequestReader: Send + Sync {
    fn in_flight_requests(&self) -> Vec<InFlightRequestView>;
}

/// 进行中请求子菜单对象：登录且代理运行时挂载单行 `Submenu`，原地同步子项避免整树重建
pub(super) struct InFlightRequestsMenu {
    auth: Arc<dyn AuthStateReader>,
    proxy: Arc<dyn ProxyStateReader>,
    requests: Arc<dyn InFlightRequestReader>,

    items: Vec<MenuItem>,
    submenu: Option<Submenu>,
    mounted_visible: bool,
}

impl InFlightRequestsMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, proxy: Arc<dyn ProxyStateReader>, requests: Arc<dyn InFlightRequestReader>) -> Self {
        Self {
            auth,
            proxy,
            requests,
            items: Vec::new(),
            submenu: None,
            mounted_visible: false,
        }
    }

    fn is_visible(&self) -> bool {
        self.auth.auth_state().is_logged_in() && matches!(self.proxy.proxy_state(), ProxyState::Running { .. })
    }
}

impl MenuEntry for InFlightRequestsMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_visible != self.is_visible()
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let visible = self.is_visible();
        self.mounted_visible = visible;
        if !visible {
            return Ok(());
        }

        let now = Instant::now();
        let list = self.requests.in_flight_requests();
        let labels: Vec<String> = list.iter().map(|req| req.label(now)).collect();
        let submenu = Submenu::new(menu_title(labels.len()), !labels.is_empty());

        let mut items = Vec::with_capacity(labels.len());
        for label in &labels {
            let item = MenuItem::new(label, false, None);
            submenu.append(&item).context("添加进行中请求子菜单项失败")?;
            items.push(item);
        }

        section.append(&submenu).context("添加进行中请求子菜单失败")?;
        self.items = items;
        self.submenu = Some(submenu);
        Ok(())
    }

    fn unmount(&mut self) {
        self.items.clear();
        self.submenu = None;
        self.mounted_visible = false;
    }

    fn sync(&mut self) {
        let Some(submenu) = &self.submenu else {
            return;
        };

        let now = Instant::now();
        let list = self.requests.in_flight_requests();
        let labels: Vec<String> = list.iter().map(|req| req.label(now)).collect();
        sync_submenu(submenu, &mut self.items, &menu_title(labels.len()), &labels);
    }

    fn on_click(&mut self, _menu_id: &MenuId) -> Result<ClickOutcome> {
        Ok(ClickOutcome::Ignored)
    }
}

impl InFlightRequestView {
    pub(crate) fn label(&self, now: Instant) -> String {
        let session_tag = self.session_id.as_deref().map_or_else(|| "连接中".to_owned(), short_session_id);
        let elapsed = format_elapsed(now.saturating_duration_since(self.started_at));

        let mut parts: Vec<&str> = Vec::with_capacity(5);
        parts.push(&self.model);
        if let Some(trace_id) = self.trace_id.as_deref().filter(|s| !s.is_empty()) {
            parts.push(trace_id);
        }
        parts.push(&session_tag);
        parts.push(&elapsed);
        if let Some(preview) = self.preview.as_deref().filter(|s| !s.is_empty()) {
            parts.push(preview);
        }

        parts.join(" · ")
    }
}

fn menu_title(count: usize) -> String {
    format!("进行中请求 ({count})")
}

fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }

    if secs < 3600 {
        return format!("{}m {:02}s", secs / 60, secs % 60);
    }

    format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_in_flight_request_label_formats_connecting_elapsed_and_preview() {
        let now = Instant::now();
        let connecting = InFlightRequestView {
            id: 1,
            model: "claude".to_owned(),
            preview: None,
            trace_id: Some("9f8e7d6c".to_owned()),
            session_id: None,
            started_at: now - Duration::from_secs(5),
        };
        assert_eq!(connecting.label(now), "claude · 9f8e7d6c · 连接中 · 5s");

        let streaming = InFlightRequestView {
            id: 2,
            model: "ultimate".to_owned(),
            preview: Some("帮我分析这个错误".to_owned()),
            trace_id: Some("9f8e7d6c".to_owned()),
            session_id: Some("a1b2c3d4-9999-4444".to_owned()),
            started_at: now - Duration::from_secs(65),
        };
        assert_eq!(streaming.label(now), "ultimate · 9f8e7d6c · a1b2c3d4 · 1m 05s · 帮我分析这个错误");

        let without_trace = InFlightRequestView {
            id: 3,
            model: "claude".to_owned(),
            preview: None,
            trace_id: None,
            session_id: None,
            started_at: now - Duration::from_secs(5),
        };
        assert_eq!(without_trace.label(now), "claude · 连接中 · 5s");
    }
}
