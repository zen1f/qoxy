//! 应用更新域托盘控制器（[`UpdateController`]）：负责定时/手动检查新版本、系统通知去重与跳转 Release 页面

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use tokio::runtime::Handle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use super::{BrowserOpener, StateObserver, StateTracker};
use crate::Notifier;
use crate::menu::ui::{UpdateController as UiUpdateController, UpdateState};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// 检测到可用新版本时的版本与下载页面值对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCandidate {
    pub version: String,
    pub release_url: String,
}

/// 远端版本检查出站端口（由更新控制器消费方定义）
#[async_trait]
pub trait ReleaseChecker: Send + Sync {
    async fn check_latest(&self) -> Result<Option<ReleaseCandidate>>;
}

struct UpdateRunner {
    rt: Handle,
    opener: Arc<dyn BrowserOpener>,
    checker: Arc<dyn ReleaseChecker>,
    notifier: Arc<dyn Notifier>,

    state: Arc<StateTracker<UpdateState>>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    last_notified_version: Mutex<Option<String>>,
}

/// 应用更新域控制器实体
pub struct UpdateController {
    runner: Arc<UpdateRunner>,
    _shutdown: DropGuard,
    periodic_guard: Mutex<Option<DropGuard>>,
}

impl UpdateController {
    pub fn new(rt: Handle, checker: Arc<dyn ReleaseChecker>, opener: Arc<dyn BrowserOpener>, notifier: Arc<dyn Notifier>) -> Self {
        let cancel = CancellationToken::new();
        let _shutdown = cancel.clone().drop_guard();
        let runner = UpdateRunner {
            rt,
            cancel,
            opener,
            checker,
            notifier,
            state: Arc::new(StateTracker::new(UpdateState::Idle)),
            tasks: TaskTracker::new(),
            last_notified_version: Mutex::new(None),
        };
        let runner = Arc::new(runner);

        Self {
            runner,
            _shutdown,
            periodic_guard: Mutex::new(None),
        }
    }

    /// 注册更新状态变更观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<UpdateState>>) {
        self.runner.state.register_observer(observer);
    }

    /// 启动延迟检查与周期性后台检查
    pub fn start_periodic_check(&self, initial_delay: Duration, interval: Duration) {
        let periodic_cancel = self.runner.cancel.child_token();
        if let Ok(mut slot) = self.periodic_guard.lock() {
            *slot = Some(periodic_cancel.clone().drop_guard());
        }

        let runner = Arc::clone(&self.runner);
        let task = async move {
            tokio::select! {
                biased;
                () = periodic_cancel.cancelled() => return,
                () = tokio::time::sleep(initial_delay) => {}
            }

            runner.trigger_check(false);

            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            ticker.tick().await;

            loop {
                tokio::select! {
                    biased;
                    () = periodic_cancel.cancelled() => break,
                    _ = ticker.tick() => runner.trigger_check(false),
                }
            }
        };
        self.runner.tasks.spawn_on(task, &self.runner.rt);
    }

    /// 停止周期性后台检查
    pub fn stop_periodic_check(&self) {
        if let Ok(mut slot) = self.periodic_guard.lock() {
            slot.take();
        }
    }

    /// 手动触发一次版本检查
    pub fn check_now(&self) {
        self.runner.trigger_check(true);
    }

    /// 用系统默认浏览器打开当前检测到的 GitHub Release 页面
    pub fn open_release_page(&self) {
        let UpdateState::Available { release_url, .. } = self.runner.state.current() else {
            return;
        };

        if let Err(err) = self.runner.opener.open_url(&release_url) {
            tracing::warn!(%err, url = %release_url, "打开 Release 页面失败");
            self.runner.notifier.notify("Qoxy", &format!("无法打开下载页面: {err}"));
        }
    }

    /// 取消全部后台检查任务并在超时内等待退出
    pub fn shutdown(&self) {
        self.stop_periodic_check();
        self.runner.cancel.cancel();
        self.runner.tasks.close();

        let wait_result = self.runner.rt.block_on(async { tokio::time::timeout(SHUTDOWN_TIMEOUT, self.runner.tasks.wait()).await });
        if wait_result.is_err() {
            tracing::warn!("更新控制器后台任务退出超时");
        }
    }
}

impl UiUpdateController for UpdateController {
    fn update_state(&self) -> UpdateState {
        self.runner.state.current()
    }

    fn check_update(&self) {
        self.check_now();
    }

    fn open_release_page(&self) {
        Self::open_release_page(self);
    }
}

impl UpdateRunner {
    fn trigger_check(self: &Arc<Self>, manual: bool) {
        let started = self.state.update(|current| match current {
            UpdateState::Checking => None,
            UpdateState::Available { .. } if !manual => None,
            _ => Some(UpdateState::Checking),
        });
        if !started {
            return;
        }

        let runner = Arc::clone(self);
        let cancel = self.cancel.child_token();
        let task = async move {
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = runner.checker.check_latest() => res,
            };

            match result {
                Ok(Some(release)) => {
                    let version = release.version.clone();
                    let next_state = UpdateState::Available {
                        version: release.version,
                        release_url: release.release_url,
                    };
                    runner.state.set(next_state);
                    runner.notify_new_version(&version, manual);
                }
                Ok(None) => {
                    runner.state.set(UpdateState::UpToDate);
                    if manual {
                        runner.notifier.notify("Qoxy", "当前已是最新版本");
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, manual, "检查应用更新失败");
                    let message = err.to_string();
                    let next_state = UpdateState::Failed { message: message.clone() };
                    runner.state.set(next_state);
                    if manual {
                        runner.notifier.notify("Qoxy 检查更新失败", &message);
                    }
                }
            }
        };
        self.tasks.spawn_on(task, &self.rt);
    }

    fn notify_new_version(&self, version: &str, manual: bool) {
        let Ok(mut last_notified) = self.last_notified_version.lock() else {
            return;
        };

        if !manual && last_notified.as_deref() == Some(version) {
            return;
        }

        *last_notified = Some(version.to_owned());
        drop(last_notified);

        self.notifier.notify("Qoxy 发现新版本", &format!("新版本 v{version} 已发布，点击托盘菜单前往下载"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeNotifier {
        messages: Mutex<Vec<(String, String)>>,
    }

    struct FakeBrowserOpener {
        opened_urls: Mutex<Vec<String>>,
    }

    struct FakeReleaseChecker {
        release: Mutex<Option<ReleaseCandidate>>,
    }

    impl FakeNotifier {
        fn new() -> Self {
            Self {
                messages: Mutex::new(Vec::new()),
            }
        }

        fn messages(&self) -> Vec<(String, String)> {
            self.messages.lock().unwrap().clone()
        }
    }

    impl Notifier for FakeNotifier {
        fn notify(&self, title: &str, body: &str) {
            self.messages.lock().unwrap().push((title.to_owned(), body.to_owned()));
        }
    }

    impl FakeBrowserOpener {
        fn new() -> Self {
            Self {
                opened_urls: Mutex::new(Vec::new()),
            }
        }

        fn opened_urls(&self) -> Vec<String> {
            self.opened_urls.lock().unwrap().clone()
        }
    }

    impl BrowserOpener for FakeBrowserOpener {
        fn open_url(&self, url: &str) -> Result<()> {
            self.opened_urls.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }

    impl FakeReleaseChecker {
        fn with_release(release: Option<ReleaseCandidate>) -> Self {
            Self { release: Mutex::new(release) }
        }
    }

    #[async_trait]
    impl ReleaseChecker for FakeReleaseChecker {
        async fn check_latest(&self) -> Result<Option<ReleaseCandidate>> {
            Ok(self.release.lock().unwrap().clone())
        }
    }

    #[test]
    fn test_check_update_notifies_and_opens_release_page() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let candidate = ReleaseCandidate {
            version: "1.2.0".to_owned(),
            release_url: "https://github.com/zen1f/qoxy/releases/tag/v1.2.0".to_owned(),
        };
        let checker = Arc::new(FakeReleaseChecker::with_release(Some(candidate)));
        let opener = Arc::new(FakeBrowserOpener::new());
        let notifier = Arc::new(FakeNotifier::new());

        let opener_port = Arc::clone(&opener) as Arc<dyn BrowserOpener>;
        let notifier_port = Arc::clone(&notifier) as Arc<dyn Notifier>;
        let ctrl = Arc::new(UpdateController::new(rt.handle().clone(), checker, opener_port, notifier_port));

        ctrl.check_now();
        rt.block_on(async {
            for _ in 0..50 {
                if matches!(ctrl.update_state(), UpdateState::Available { .. }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let expected = UpdateState::Available {
            version: "1.2.0".to_owned(),
            release_url: "https://github.com/zen1f/qoxy/releases/tag/v1.2.0".to_owned(),
        };
        assert_eq!(ctrl.update_state(), expected);
        assert_eq!(notifier.messages().len(), 1);

        ctrl.open_release_page();
        assert_eq!(opener.opened_urls(), vec!["https://github.com/zen1f/qoxy/releases/tag/v1.2.0"]);
        ctrl.shutdown();
    }

    #[test]
    fn test_check_up_to_date_notifies_on_manual_check() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let checker = Arc::new(FakeReleaseChecker::with_release(None));
        let opener = Arc::new(FakeBrowserOpener::new());
        let notifier = Arc::new(FakeNotifier::new());

        let opener_port = Arc::clone(&opener) as Arc<dyn BrowserOpener>;
        let notifier_port = Arc::clone(&notifier) as Arc<dyn Notifier>;
        let ctrl = Arc::new(UpdateController::new(rt.handle().clone(), checker, opener_port, notifier_port));

        ctrl.check_now();
        rt.block_on(async {
            for _ in 0..50 {
                if ctrl.update_state() == UpdateState::UpToDate {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        assert_eq!(ctrl.update_state(), UpdateState::UpToDate);
        assert_eq!(notifier.messages(), vec![("Qoxy".to_owned(), "当前已是最新版本".to_owned())]);
        ctrl.shutdown();
    }
}
