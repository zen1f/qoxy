use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Router;
use clap::Args;
use qoxy::Server;
use qoxy_core::{
    AccountAuth, AccountUsage, AliasModelProvider, AuthService, AuthState, ChatSessionPool, ClaudeProvider, ModelProvider, ModelRegistry, SessionPool,
    SessionRouter, TracingChatProvider, UpstreamModelProvider, openai,
};
use qoxy_provider as provider;

use super::{QoderBackend, shutdown_signal};
use crate::config::AppConfig;

#[derive(Args)]
pub struct Serve;

impl Serve {
    /// 启动代理 HTTP 服务并监听退出信号
    pub async fn run(&self, app_config: AppConfig, conf_path: &Path) -> Result<()> {
        tracing::info!("config loaded from {}", conf_path.display());

        let runtime = app_config.into_runtime_parts()?;
        let backend = QoderBackend::open(&runtime.cli_opts).await?;
        let auth = Arc::new(AccountAuth::new(backend.auth_provider()).await);

        match auth.state() {
            AuthState::Authenticated { .. } => {}
            AuthState::Unauthenticated => {
                bail!(
                    "credentials not found at {}; please run `qoxy login` (or `qoxy login --cn` for China accounts)",
                    runtime.cli_opts.paths.credentials_path.display()
                );
            }
            AuthState::Expired => {
                bail!(
                    "credentials expired at {}; please run `qoxy login` (or `qoxy login --cn` for China accounts)",
                    runtime.cli_opts.paths.credentials_path.display()
                );
            }
        }

        let trace_writer = Arc::new(qoxy_debug::TraceWriter::new(runtime.debug_output_dir));
        let raw_models = backend.model_provider();
        let usage_provider = backend.usage_provider();
        let raw_chat = backend.chat_provider(runtime.cli_opts.report_turn_completion);

        let usage = Arc::new(AccountUsage::new(usage_provider, Arc::clone(&auth)));
        let chat_provider: Arc<dyn provider::ChatProvider> = if trace_writer.enabled() {
            Arc::new(TracingChatProvider::new(raw_chat, Arc::clone(&trace_writer)))
        } else {
            raw_chat
        };

        let upstream_models = Arc::new(UpstreamModelProvider::new(raw_models, Arc::clone(&auth)));
        let fallback_pool: Arc<dyn SessionPool> = Arc::new(ChatSessionPool::new(runtime.sticky_session, Arc::clone(&chat_provider)));

        let mut base_models: Vec<Arc<dyn ModelProvider>> = vec![Arc::clone(&upstream_models) as _];
        let mut pools: Vec<Arc<dyn SessionPool>> = Vec::new();

        if runtime.claude.effective_model_name().is_some() {
            let claude = Arc::new(ClaudeProvider::new(runtime.claude, Arc::clone(&upstream_models) as _, Arc::clone(&auth), Arc::clone(&chat_provider)));
            base_models.push(Arc::clone(&claude) as _);
            pools.push(claude as _);
        }

        let mut providers: Vec<Arc<dyn ModelProvider>> = Vec::new();
        if !runtime.model_aliases.is_empty() {
            providers.push(Arc::new(AliasModelProvider::new(runtime.model_aliases, base_models.clone())));
        }
        providers.extend(base_models);

        let models = Arc::new(ModelRegistry::new(providers));
        let sessions = Arc::new(SessionRouter::new(fallback_pool, pools));
        let openai_chat = Arc::new(openai::ChatService::new(auth, Arc::clone(&models), sessions));
        let openai_models = Arc::new(openai::ModelService::new(models));

        let openai_routes = qoxy_openai::chat::register(Router::new(), openai_chat);
        let openai_routes = qoxy_openai::model::register(openai_routes, openai_models);
        let server = Server::new(runtime.server_config, usage, trace_writer)
            .context("initialize server")?
            .mount(openai_routes, qoxy_openai::extract_api_key);

        let start_fut = server.start();
        tokio::pin!(start_fut);

        tokio::select! {
            result = &mut start_fut => {
                return result;
            }
            _ = shutdown_signal() => {
                tracing::info!("shutdown signal received, draining connections...");
            }
        }

        server.shutdown();
        match tokio::time::timeout(Duration::from_secs(5), &mut start_fut).await {
            Ok(result) => result?,
            Err(_) => {
                tracing::warn!("shutdown timeout (5s), force exit");
                std::process::exit(1);
            }
        }

        Ok(())
    }
}
