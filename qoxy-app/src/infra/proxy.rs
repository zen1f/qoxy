//! 本地 HTTP 代理服务适配器（实现 [`ProxyServer`]，按配置组装路由与 [`qoxy::Server`] 并响应退出信号）

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::Router;
use qoxy_core::{
    AccountAuth, AccountUsage, AliasModelProvider, ChatSessionPool, ClaudeProvider, InFlightRequestTracker, ModelProvider, ModelRegistry, ModelService,
    SessionPool, SessionRouter, TracingChatProvider, UpstreamModelProvider, openai,
};
use qoxy_provider as provider;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::QoderBackend;
use crate::menu::controller::ProxyServer;
use crate::settings::AppSettings;

struct ActiveModelGuard {
    active: Arc<watch::Sender<Arc<dyn ModelService>>>,
    fallback: Arc<dyn ModelService>,
}

/// 实体 HttpProxyServer：持有代理运行所需的常驻核心服务与上游后端，按每次启动配置构造并运行 [`qoxy::Server`]
pub struct HttpProxyServer {
    auth: Arc<AccountAuth>,
    usage: Arc<AccountUsage>,
    in_flight: Arc<InFlightRequestTracker>,

    backend: Arc<QoderBackend>,
    active_models: Arc<watch::Sender<Arc<dyn ModelService>>>,
    fallback_models: Arc<dyn ModelService>,
    upstream_models: Arc<UpstreamModelProvider>,
}

impl HttpProxyServer {
    pub fn new(
        auth: Arc<AccountAuth>,
        usage: Arc<AccountUsage>,
        in_flight: Arc<InFlightRequestTracker>,
        backend: Arc<QoderBackend>,
        upstream_models: Arc<UpstreamModelProvider>,
        fallback_models: Arc<dyn ModelService>,
    ) -> Self {
        let (tx, _) = watch::channel(Arc::clone(&fallback_models));
        Self {
            auth,
            usage,
            backend,
            in_flight,
            fallback_models,
            upstream_models,
            active_models: Arc::new(tx),
        }
    }

    /// 订阅当前生效的模型目录服务（代理运行时为代理的 [`ModelRegistry`]，停止时回退至默认上游目录）
    pub fn subscribe_models(&self) -> watch::Receiver<Arc<dyn ModelService>> {
        self.active_models.subscribe()
    }

    fn build_server(&self, settings: &AppSettings) -> Result<(qoxy::Server, Arc<dyn ModelService>)> {
        let server_config = qoxy::ServerConfig::try_from(settings)?;
        let trace_writer = Arc::new(qoxy_debug::TraceWriter::new(settings.debug_output_dir_if_enabled()));
        let aliases: HashMap<String, String> = settings.model_aliases.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

        let raw_chat = self.backend.chat_provider(settings.report_turn_completion);
        let chat_provider: Arc<dyn provider::ChatProvider> = if trace_writer.enabled() {
            Arc::new(TracingChatProvider::new(raw_chat, Arc::clone(&trace_writer)))
        } else {
            raw_chat
        };

        let upstream_models = Arc::clone(&self.upstream_models);
        let fallback_pool: Arc<dyn SessionPool> = Arc::new(ChatSessionPool::new(settings.sticky, Arc::clone(&chat_provider)));

        let mut base_models: Vec<Arc<dyn ModelProvider>> = vec![Arc::clone(&upstream_models) as _];
        let mut pools: Vec<Arc<dyn SessionPool>> = Vec::new();

        if settings.claude.effective_model_name().is_some() {
            let claude_cfg = settings.claude.clone();
            let claude_source: Arc<dyn ModelProvider> = Arc::clone(&upstream_models) as _;
            let claude_auth = Arc::clone(&self.auth);
            let claude_chat = Arc::clone(&chat_provider);
            let claude = Arc::new(ClaudeProvider::new(claude_cfg, claude_source, claude_auth, claude_chat));
            base_models.push(Arc::clone(&claude) as _);
            pools.push(claude as _);
        }

        let mut providers: Vec<Arc<dyn ModelProvider>> = Vec::new();
        if !aliases.is_empty() {
            providers.push(Arc::new(AliasModelProvider::new(aliases, base_models.clone())));
        }
        providers.extend(base_models);

        let models = Arc::new(ModelRegistry::new(providers));
        let sessions = Arc::new(SessionRouter::new(fallback_pool, pools));
        let chat_service = openai::ChatService::new(Arc::clone(&self.auth), Arc::clone(&models), sessions).with_in_flight_tracker(Arc::clone(&self.in_flight));
        let openai_chat = Arc::new(chat_service);
        let openai_models = Arc::new(openai::ModelService::new(Arc::clone(&models)));

        let openai_routes = qoxy_openai::chat::register(Router::new(), openai_chat);
        let openai_routes = qoxy_openai::model::register(openai_routes, openai_models);
        let usage = Arc::clone(&self.usage);
        let server = qoxy::Server::new(server_config, usage, trace_writer)
            .context("初始化本地 HTTP 服务失败")?
            .mount(openai_routes, qoxy_openai::extract_api_key);
        let active_models: Arc<dyn ModelService> = models;
        Ok((server, active_models))
    }
}

#[async_trait]
impl ProxyServer for HttpProxyServer {
    async fn serve(&self, settings: &AppSettings, shutdown: CancellationToken) -> Result<()> {
        if shutdown.is_cancelled() {
            return Ok(());
        }

        let (server, models) = self.build_server(settings)?;
        let _active_models = ActiveModelGuard::activate(&self.active_models, models, &self.fallback_models);
        let start_fut = server.start();
        tokio::pin!(start_fut);

        tokio::select! {
            result = &mut start_fut => result,
            () = shutdown.cancelled() => {
                server.shutdown();
                start_fut.await
            }
        }
    }
}

impl ActiveModelGuard {
    fn activate(active: &Arc<watch::Sender<Arc<dyn ModelService>>>, current: Arc<dyn ModelService>, fallback: &Arc<dyn ModelService>) -> Self {
        active.send_replace(current);
        Self {
            active: Arc::clone(active),
            fallback: Arc::clone(fallback),
        }
    }
}

impl Drop for ActiveModelGuard {
    fn drop(&mut self) {
        self.active.send_replace(Arc::clone(&self.fallback));
    }
}
