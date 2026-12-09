//! 认证域托盘控制器（[`AuthController`]）：管理单次登录/取消、登出与认证状态读取

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use super::{StateObserver, StateTracker};
use crate::Notifier;
use crate::menu::ui::{AccountRegion as UiRegion, AuthController as UiAuthController, AuthState as UiAuthState, AuthStateReader};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// 浏览器打开出站端口
pub trait BrowserOpener: Send + Sync {
    /// 使用系统默认浏览器打开授权链接
    ///
    /// # Errors
    ///
    /// 启动系统默认浏览器失败时返回错误。
    fn open_url(&self, url: &str) -> Result<()>;
}

struct AuthStateWatcher {
    rx: watch::Receiver<qoxy_core::AuthState>,
    prev: qoxy_core::AuthState,

    state: Arc<StateTracker<UiAuthState>>,
    cancel: CancellationToken,
    notifier: Arc<dyn Notifier>,
}

struct LoginTask {
    auth: Arc<dyn qoxy_core::AuthService>,
    browser: Arc<dyn BrowserOpener>,
    notifier: Arc<dyn Notifier>,

    state: Arc<StateTracker<UiAuthState>>,
    cancel: CancellationToken,
}

/// 认证域控制器实体：持有不变的 `AuthService`，负责登录流程启停、登出、过期通知与状态变更广播
pub struct AuthController {
    rt: Handle,
    auth: Arc<dyn qoxy_core::AuthService>,
    browser: Arc<dyn BrowserOpener>,
    notifier: Arc<dyn Notifier>,

    state: Arc<StateTracker<UiAuthState>>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    _shutdown: DropGuard,
    login_guard: Mutex<Option<DropGuard>>,
}

impl AuthController {
    pub fn new(rt: Handle, auth: Arc<dyn qoxy_core::AuthService>, browser: Arc<dyn BrowserOpener>, notifier: Arc<dyn Notifier>) -> Self {
        let mut rx = auth.subscribe();
        let initial = *rx.borrow_and_update();
        let state = Arc::new(StateTracker::new(UiAuthState::from(initial)));
        let tasks = TaskTracker::new();
        let cancel = CancellationToken::new();
        let _shutdown = cancel.clone().drop_guard();

        let watcher = AuthStateWatcher {
            rx,
            prev: initial,
            state: Arc::clone(&state),
            cancel: cancel.child_token(),
            notifier: Arc::clone(&notifier),
        };
        tasks.spawn_on(watcher.run(), &rt);

        Self {
            rt,
            auth,
            state,
            tasks,
            cancel,
            browser,
            notifier,
            _shutdown,
            login_guard: Mutex::new(None),
        }
    }

    /// 注册认证状态变更观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<UiAuthState>>) {
        self.state.register_observer(observer);
    }

    /// 取消进行中的浏览器登录流程
    pub fn cancel_login(&self) {
        if let Ok(mut slot) = self.login_guard.lock() {
            slot.take();
        }
        self.state.set(UiAuthState::from(self.auth.state()));
    }

    /// 取消全部认证后台任务并在超时内等待退出
    pub fn shutdown(&self) {
        self.cancel.cancel();
        self.tasks.close();
        if self.rt.block_on(async { tokio::time::timeout(SHUTDOWN_TIMEOUT, self.tasks.wait()).await }).is_err() {
            tracing::warn!("认证控制器后台任务退出超时");
        }
    }
}

impl AuthStateReader for AuthController {
    fn auth_state(&self) -> UiAuthState {
        self.state.current()
    }
}

impl UiAuthController for AuthController {
    fn begin_login(&self, region: UiRegion) -> Result<()> {
        if !self.state.update(|cur| (!matches!(cur, UiAuthState::LoggingIn)).then_some(UiAuthState::LoggingIn)) {
            return Ok(());
        }

        let cancel = self.cancel.child_token();
        if let Ok(mut slot) = self.login_guard.lock() {
            *slot = Some(cancel.clone().drop_guard());
        }

        let task = LoginTask {
            cancel,
            auth: Arc::clone(&self.auth),
            state: Arc::clone(&self.state),
            browser: Arc::clone(&self.browser),
            notifier: Arc::clone(&self.notifier),
        };
        self.tasks.spawn_on(task.run(qoxy_core::AccountRegion::from(region)), &self.rt);

        Ok(())
    }

    fn cancel_login(&self) -> Result<()> {
        Self::cancel_login(self);
        Ok(())
    }

    fn logout(&self) -> Result<()> {
        Self::cancel_login(self);
        let _ = self.rt.block_on(self.auth.logout())?;
        self.state.set(UiAuthState::from(self.auth.state()));
        Ok(())
    }
}

impl AuthStateWatcher {
    async fn run(mut self) {
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                changed = self.rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }

            if self.cancel.is_cancelled() {
                break;
            }

            let next = *self.rx.borrow_and_update();
            self.apply(next);
        }
    }

    fn apply(&mut self, next: qoxy_core::AuthState) {
        self.state.update(|cur| (!matches!(cur, UiAuthState::LoggingIn)).then(|| UiAuthState::from(next)));

        if matches!(self.prev, qoxy_core::AuthState::Authenticated { .. }) && matches!(next, qoxy_core::AuthState::Expired) {
            self.notifier.notify("Qoxy", "登录已过期，请重新登录");
        }

        self.prev = next;
    }
}

impl LoginTask {
    async fn run(self, region: qoxy_core::AccountRegion) {
        let outcome = tokio::select! {
            () = self.cancel.cancelled() => return,
            outcome = self.execute(region) => outcome,
        };

        if self.cancel.is_cancelled() {
            return;
        }

        if let Err(message) = outcome {
            self.notifier.notify("Qoxy", &message);
        }

        self.restore_state();
    }

    async fn execute(&self, region: qoxy_core::AccountRegion) -> Result<(), String> {
        let session = self.auth.begin_login(region).await.map_err(|err| format!("发起登录失败：{err}"))?;

        if self.cancel.is_cancelled() {
            return Ok(());
        }

        self.browser.open_url(session.authorize_url()).map_err(|err| format!("打开浏览器失败：{err}"))?;

        session.wait().await.map_err(|err| format!("登录失败：{err}"))?;
        Ok(())
    }

    fn restore_state(&self) {
        self.state.update(|_| (!self.cancel.is_cancelled()).then(|| UiAuthState::from(self.auth.state())));
    }
}

impl From<qoxy_core::AccountRegion> for UiRegion {
    fn from(region: qoxy_core::AccountRegion) -> Self {
        match region {
            qoxy_core::AccountRegion::Intl => Self::International,
            qoxy_core::AccountRegion::Cn => Self::China,
        }
    }
}

impl From<UiRegion> for qoxy_core::AccountRegion {
    fn from(region: UiRegion) -> Self {
        match region {
            UiRegion::International => Self::Intl,
            UiRegion::China => Self::Cn,
        }
    }
}

impl From<qoxy_core::AuthState> for UiAuthState {
    fn from(state: qoxy_core::AuthState) -> Self {
        match state {
            qoxy_core::AuthState::Unauthenticated => Self::Unauthenticated,
            qoxy_core::AuthState::Expired => Self::Expired,
            qoxy_core::AuthState::Authenticated { region } => Self::Authenticated {
                region: UiRegion::from(region),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use anyhow::anyhow;
    use async_trait::async_trait;
    use qoxy_core::{AccountRegion, AuthError, AuthService, AuthState, LoginSession};
    use tokio::sync::Notify;

    use super::*;

    struct FakeLoginSession {
        url: String,
        gate: Arc<Notify>,
        region: AccountRegion,
        state_tx: Arc<watch::Sender<AuthState>>,
    }

    struct FakeAuthService {
        gate: Arc<Notify>,
        state_tx: Arc<watch::Sender<AuthState>>,
        begin_gate: Option<Arc<Notify>>,
    }

    struct FakeBrowser {
        urls: Mutex<Vec<String>>,
        should_fail: AtomicBool,
    }

    struct FakeNotifier {
        messages: Mutex<Vec<(String, String)>>,
    }

    struct FakeAuthObserver {
        states: Mutex<Vec<UiAuthState>>,
    }

    #[async_trait]
    impl LoginSession for FakeLoginSession {
        fn authorize_url(&self) -> &str {
            &self.url
        }

        async fn wait(self: Box<Self>) -> Result<AuthState, AuthError> {
            self.gate.notified().await;
            let next = AuthState::Authenticated { region: self.region };
            self.state_tx.send_replace(next);
            Ok(next)
        }

        async fn wait_timeout(self: Box<Self>, _timeout: Duration) -> Result<AuthState, AuthError> {
            self.wait().await
        }
    }

    #[async_trait]
    impl AuthService for FakeAuthService {
        async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn LoginSession>, AuthError> {
            if let Some(gate) = &self.begin_gate {
                gate.notified().await;
            }
            Ok(Box::new(FakeLoginSession {
                url: format!("https://qoder.example/auth?region={}", region.as_str()),
                gate: Arc::clone(&self.gate),
                region,
                state_tx: Arc::clone(&self.state_tx),
            }))
        }

        async fn logout(&self) -> Result<bool, AuthError> {
            self.state_tx.send_replace(AuthState::Unauthenticated);
            Ok(true)
        }

        fn state(&self) -> AuthState {
            *self.state_tx.borrow()
        }

        fn subscribe(&self) -> watch::Receiver<AuthState> {
            self.state_tx.subscribe()
        }
    }

    impl BrowserOpener for FakeBrowser {
        fn open_url(&self, url: &str) -> Result<()> {
            if self.should_fail.load(Ordering::SeqCst) {
                return Err(anyhow!("cannot open browser"));
            }
            self.urls.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }

    impl Notifier for FakeNotifier {
        fn notify(&self, title: &str, body: &str) {
            self.messages.lock().unwrap().push((title.to_owned(), body.to_owned()));
        }
    }

    impl StateObserver<UiAuthState> for FakeAuthObserver {
        fn on_state_changed(&self, state: &UiAuthState) {
            self.states.lock().unwrap().push(*state);
        }
    }

    fn wait_for(mut cond: impl FnMut() -> bool) {
        for _ in 0..100 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cond(), "condition not satisfied in time");
    }

    #[test]
    fn test_auth_controller_login_cancel_browser_failure_and_logout() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (state_tx, _) = watch::channel(AuthState::Unauthenticated);
        let gate = Arc::new(Notify::new());
        let auth_svc = Arc::new(FakeAuthService {
            gate: Arc::clone(&gate),
            state_tx: Arc::new(state_tx),
            begin_gate: None,
        });
        let browser = Arc::new(FakeBrowser {
            urls: Mutex::new(Vec::new()),
            should_fail: AtomicBool::new(true),
        });
        let notifier = Arc::new(FakeNotifier {
            messages: Mutex::new(Vec::new()),
        });

        let controller = Arc::new(AuthController::new(
            rt.handle().clone(),
            Arc::clone(&auth_svc) as Arc<dyn AuthService>,
            Arc::clone(&browser) as Arc<dyn BrowserOpener>,
            Arc::clone(&notifier) as Arc<dyn Notifier>,
        ));
        let observer_a = Arc::new(FakeAuthObserver {
            states: Mutex::new(Vec::new()),
        });
        let observer_b = Arc::new(FakeAuthObserver {
            states: Mutex::new(Vec::new()),
        });
        controller.register_observer(Arc::clone(&observer_a) as Arc<dyn StateObserver<UiAuthState>>);
        controller.register_observer(Arc::clone(&observer_b) as Arc<dyn StateObserver<UiAuthState>>);

        // 浏览器打不开 -> 通知并退出 LoggingIn
        UiAuthController::begin_login(&*controller, UiRegion::International).unwrap();
        wait_for(|| !notifier.messages.lock().unwrap().is_empty());
        wait_for(|| AuthStateReader::auth_state(&*controller) == UiAuthState::Unauthenticated);

        // 发起登录并取消
        browser.should_fail.store(false, Ordering::SeqCst);
        UiAuthController::begin_login(&*controller, UiRegion::International).unwrap();
        wait_for(|| browser.urls.lock().unwrap().len() == 1);
        assert_eq!(AuthStateReader::auth_state(&*controller), UiAuthState::LoggingIn);
        UiAuthController::cancel_login(&*controller).unwrap();
        assert_eq!(AuthStateReader::auth_state(&*controller), UiAuthState::Unauthenticated);

        // 再次登录并完成，随后过期触发通知，最后登出
        UiAuthController::begin_login(&*controller, UiRegion::China).unwrap();
        wait_for(|| browser.urls.lock().unwrap().len() == 2);
        gate.notify_waiters();
        wait_for(|| AuthStateReader::auth_state(&*controller) == UiAuthState::Authenticated { region: UiRegion::China });

        auth_svc.state_tx.send_replace(AuthState::Expired);
        wait_for(|| notifier.messages.lock().unwrap().iter().any(|(_, body)| body.contains("登录已过期")));

        UiAuthController::logout(&*controller).unwrap();
        assert_eq!(AuthStateReader::auth_state(&*controller), UiAuthState::Unauthenticated);

        let expected = vec![
            UiAuthState::LoggingIn,
            UiAuthState::Unauthenticated,
            UiAuthState::LoggingIn,
            UiAuthState::Unauthenticated,
            UiAuthState::LoggingIn,
            UiAuthState::Authenticated { region: UiRegion::China },
            UiAuthState::Expired,
            UiAuthState::Unauthenticated,
        ];
        wait_for(|| *observer_a.states.lock().unwrap() == expected);
        assert_eq!(*observer_b.states.lock().unwrap(), expected);

        controller.shutdown();
        assert!(controller.tasks.is_empty());
    }

    #[test]
    fn test_auth_controller_cancel_during_begin_login_does_not_open_browser() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (state_tx, _) = watch::channel(AuthState::Unauthenticated);
        let begin_gate = Arc::new(Notify::new());
        let auth_svc = Arc::new(FakeAuthService {
            gate: Arc::new(Notify::new()),
            state_tx: Arc::new(state_tx),
            begin_gate: Some(Arc::clone(&begin_gate)),
        });
        let browser = Arc::new(FakeBrowser {
            urls: Mutex::new(Vec::new()),
            should_fail: AtomicBool::new(false),
        });
        let notifier = Arc::new(FakeNotifier {
            messages: Mutex::new(Vec::new()),
        });

        let controller = AuthController::new(
            rt.handle().clone(),
            Arc::clone(&auth_svc) as Arc<dyn AuthService>,
            Arc::clone(&browser) as Arc<dyn BrowserOpener>,
            Arc::clone(&notifier) as Arc<dyn Notifier>,
        );

        UiAuthController::begin_login(&controller, UiRegion::International).unwrap();
        assert_eq!(controller.auth_state(), UiAuthState::LoggingIn);

        controller.cancel_login();
        begin_gate.notify_waiters();
        controller.shutdown();

        assert!(controller.tasks.is_empty());
        assert!(browser.urls.lock().unwrap().is_empty());
        assert_eq!(controller.auth_state(), UiAuthState::Unauthenticated);
    }
}
