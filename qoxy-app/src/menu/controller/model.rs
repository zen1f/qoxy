//! 可用模型域托盘控制器（[`ModelController`]）：提供单次/定时模型拉取、活跃目录切换同步、重置与状态广播能力

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use super::{StateObserver, StateTracker};
use crate::menu::ui::{ModelController as UiModelController, ModelListState, ModelView, PromotionSummary};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

struct ModelFetcher {
    rt: Handle,
    models: watch::Receiver<Arc<dyn qoxy_core::ModelService>>,

    state: Arc<StateTracker<ModelListState>>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    fetch_guard: Mutex<Option<DropGuard>>,
}

/// 可用模型域控制器实体：跟踪当前生效的 `ModelService`，负责异步拉取、目录切换同步、定时静默刷新、重置与状态广播
pub struct ModelController {
    fetcher: Arc<ModelFetcher>,

    _shutdown: DropGuard,
    periodic_guard: Mutex<Option<DropGuard>>,
}

impl ModelController {
    pub fn new(rt: Handle, models: watch::Receiver<Arc<dyn qoxy_core::ModelService>>) -> Self {
        let cancel = CancellationToken::new();
        let _shutdown = cancel.clone().drop_guard();
        let fetcher = Arc::new(ModelFetcher {
            rt,
            models,
            cancel,
            state: Arc::new(StateTracker::new(ModelListState::Loading)),
            tasks: TaskTracker::new(),
            fetch_guard: Mutex::new(None),
        });

        Self {
            fetcher,
            _shutdown,
            periodic_guard: Mutex::new(None),
        }
    }

    /// 注册模型列表状态变更观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<ModelListState>>) {
        self.fetcher.state.register_observer(observer);
    }

    /// 立即拉取一次模型列表，并启动目录切换监听与定时静默刷新
    pub fn start_periodic_refresh(&self, interval: Duration) {
        let periodic_cancel = self.fetcher.cancel.child_token();
        if let Ok(mut slot) = self.periodic_guard.lock() {
            *slot = Some(periodic_cancel.clone().drop_guard());
        }

        let mut source_rx = self.fetcher.models.clone();
        let _ = source_rx.borrow_and_update();

        self.refresh(true);

        let fetcher = Arc::clone(&self.fetcher);
        self.fetcher.tasks.spawn_on(
            async move {
                let mut ticker = tokio::time::interval(interval);
                ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
                ticker.tick().await;

                let mut watch_open = true;
                loop {
                    tokio::select! {
                        biased;
                        () = periodic_cancel.cancelled() => break,
                        changed = source_rx.changed(), if watch_open => {
                            if changed.is_err() {
                                watch_open = false;
                                continue;
                            }
                            let _ = source_rx.borrow_and_update();
                            fetcher.trigger(false);
                        }
                        _ = ticker.tick() => fetcher.trigger(false),
                    }
                }
            },
            &self.fetcher.rt,
        );
    }

    /// 发起一次异步模型拉取；`show_loading = false` 时不将已有 `Loaded` 态闪回 `Loading`
    pub fn refresh(&self, show_loading: bool) {
        self.fetcher.trigger(show_loading);
    }

    /// 停止监听与定时刷新、取消在途拉取并重置状态为 [`ModelListState::Loading`]
    pub fn reset(&self) {
        if let Ok(mut slot) = self.periodic_guard.lock() {
            slot.take();
        }
        self.fetcher.cancel_inflight();
        self.fetcher.state.set(ModelListState::Loading);
    }

    /// 取消全部后台拉取与监听任务并在超时内等待退出
    pub fn shutdown(&self) {
        self.fetcher.cancel.cancel();
        self.fetcher.tasks.close();
        if self.fetcher.rt.block_on(async { tokio::time::timeout(SHUTDOWN_TIMEOUT, self.fetcher.tasks.wait()).await }).is_err() {
            tracing::warn!("模型控制器后台任务退出超时");
        }
    }
}

impl UiModelController for Arc<ModelController> {
    fn model_list_state(&self) -> ModelListState {
        self.fetcher.state.current()
    }

    fn refresh_models(&mut self) -> Result<()> {
        self.refresh(true);
        Ok(())
    }
}

impl ModelFetcher {
    fn trigger(&self, show_loading: bool) {
        let fetch_cancel = self.cancel.child_token();
        if let Ok(mut slot) = self.fetch_guard.lock() {
            *slot = Some(fetch_cancel.clone().drop_guard());
        }

        if show_loading {
            self.state.set(ModelListState::Loading);
        }

        let models = self.models.borrow().clone();
        let state = Arc::clone(&self.state);
        self.tasks.spawn_on(
            async move {
                let fetched = tokio::select! {
                    biased;
                    () = fetch_cancel.cancelled() => return,
                    result = fetch_models(models.as_ref()) => result,
                };

                state.update(|current| {
                    if fetch_cancel.is_cancelled() {
                        return None;
                    }

                    if let Some(list) = fetched {
                        return Some(ModelListState::Loaded(list));
                    }

                    if show_loading || !matches!(current, ModelListState::Loaded(_)) {
                        return Some(ModelListState::Failed);
                    }

                    None
                });
            },
            &self.rt,
        );
    }

    fn cancel_inflight(&self) {
        if let Ok(mut slot) = self.fetch_guard.lock() {
            slot.take();
        }
    }
}

impl From<qoxy_core::Model> for ModelView {
    fn from(model: qoxy_core::Model) -> Self {
        let promotion = model.promotion.map(PromotionSummary::from);
        Self {
            promotion,
            key: model.key,
            display_name: model.display_name,
            is_free: model.is_free,
            price_factor: model.price_factor,
            original_price_factor: model.original_price_factor,
        }
    }
}

impl From<qoxy_core::ModelPromotion> for PromotionSummary {
    fn from(promo: qoxy_core::ModelPromotion) -> Self {
        let badge = promo.badge_text().map(str::to_owned);
        Self {
            badge,
            active: promo.active,
            before_price_factor: promo.before_promotion_price_factor,
        }
    }
}

async fn fetch_models(models: &dyn qoxy_core::ModelService) -> Option<Vec<ModelView>> {
    match models.list().await {
        Ok(entries) => Some(entries.into_iter().map(ModelView::from).collect()),
        Err(err) => {
            tracing::warn!(%err, "拉取可用模型列表失败");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use qoxy_core::{Model, ModelError, ModelService};

    use super::*;

    struct StubModelService {
        responses: Mutex<Vec<Result<Vec<Model>, ModelError>>>,
    }

    struct FakeModelObserver {
        states: Mutex<Vec<ModelListState>>,
    }

    #[async_trait]
    impl ModelService for StubModelService {
        async fn list(&self) -> Result<Vec<Model>, ModelError> {
            let mut guard = self.responses.lock().unwrap();
            if guard.is_empty() {
                return Err(ModelError::Upstream("empty".to_owned()));
            }
            guard.remove(0)
        }
    }

    impl StateObserver<ModelListState> for FakeModelObserver {
        fn on_state_changed(&self, state: &ModelListState) {
            self.states.lock().unwrap().push(state.clone());
        }
    }

    fn make_model(key: &str, display_name: &str) -> Model {
        Model {
            key: key.to_owned(),
            display_name: display_name.to_owned(),
            enable: true,
            ..Model::default()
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
    fn test_model_controller_refresh_silent_failure_and_reset() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let service: Arc<dyn ModelService> = Arc::new(StubModelService {
            responses: Mutex::new(vec![
                Ok(vec![make_model("ultimate", "Ultimate")]),
                Err(ModelError::Upstream("transient blip".to_owned())),
                Err(ModelError::Upstream("manual failure".to_owned())),
            ]),
        });
        let (_tx, rx) = watch::channel(service);

        let mut controller = Arc::new(ModelController::new(rt.handle().clone(), rx));
        let observer = Arc::new(FakeModelObserver {
            states: Mutex::new(Vec::new()),
        });
        controller.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<ModelListState>>);
        assert_eq!(UiModelController::model_list_state(&controller), ModelListState::Loading);

        // 手动刷新加载成功
        UiModelController::refresh_models(&mut controller).unwrap();
        let loaded = ModelListState::Loaded(vec![ModelView {
            key: "ultimate".to_owned(),
            display_name: "Ultimate".to_owned(),
            ..ModelView::default()
        }]);
        wait_for(|| UiModelController::model_list_state(&controller) == loaded);

        // 静默刷新遇到瞬时失败时保留已有 Loaded 列表
        controller.refresh(false);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(UiModelController::model_list_state(&controller), loaded);

        // 手动刷新失败进入 Failed
        controller.refresh(true);
        wait_for(|| UiModelController::model_list_state(&controller) == ModelListState::Failed);

        // 重置恢复 Loading
        controller.reset();
        assert_eq!(UiModelController::model_list_state(&controller), ModelListState::Loading);

        let expected = vec![loaded, ModelListState::Loading, ModelListState::Failed, ModelListState::Loading];
        assert_eq!(*observer.states.lock().unwrap(), expected);

        controller.shutdown();
        assert!(controller.fetcher.tasks.is_empty());
    }

    #[test]
    fn test_model_controller_follows_active_service_changes() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let fallback: Arc<dyn ModelService> = Arc::new(StubModelService {
            responses: Mutex::new(vec![Ok(vec![make_model("ultimate", "Ultimate")]), Ok(vec![make_model("ultimate", "Ultimate")])]),
        });
        let running: Arc<dyn ModelService> = Arc::new(StubModelService {
            responses: Mutex::new(vec![Ok(vec![make_model("claude", "Claude (via Ultimate)"), make_model("ultimate", "Ultimate")])]),
        });
        let (tx, rx) = watch::channel(Arc::clone(&fallback));

        let controller = Arc::new(ModelController::new(rt.handle().clone(), rx));
        controller.start_periodic_refresh(Duration::from_secs(60));

        let fallback_state = ModelListState::Loaded(vec![ModelView {
            key: "ultimate".to_owned(),
            display_name: "Ultimate".to_owned(),
            ..ModelView::default()
        }]);
        wait_for(|| UiModelController::model_list_state(&controller) == fallback_state);

        // 代理启动切换至包含 claude 的 ModelService 后自动同步
        tx.send_replace(running);
        let running_state = ModelListState::Loaded(vec![
            ModelView {
                key: "claude".to_owned(),
                display_name: "Claude (via Ultimate)".to_owned(),
                ..ModelView::default()
            },
            ModelView {
                key: "ultimate".to_owned(),
                display_name: "Ultimate".to_owned(),
                ..ModelView::default()
            },
        ]);
        wait_for(|| UiModelController::model_list_state(&controller) == running_state);

        // 代理停止回退至 fallback 后自动同步
        tx.send_replace(fallback);
        wait_for(|| UiModelController::model_list_state(&controller) == fallback_state);

        controller.reset();
        controller.shutdown();
        assert!(controller.fetcher.tasks.is_empty());
    }
}
