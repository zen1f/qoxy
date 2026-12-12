mod login;
mod logout;
mod serve;
mod update;

use std::sync::Arc;

use anyhow::Result;
use clap::Subcommand;
pub use login::Login;
pub use logout::Logout;
use qoxy_provider::{AuthProvider, ChatProvider, ModelProvider, UsageProvider};
pub use serve::Serve;
pub use update::Update;

use crate::config::QoderCliOptions;

#[derive(Subcommand)]
pub enum Command {
    /// 执行独立 Qoder PKCE 登录并落盘凭证
    Login(Login),
    /// 吊销并删除本地凭证
    Logout(Logout),
    /// 启动服务
    Serve(Serve),
    /// 检查最新 GitHub Release 版本
    Update(Update),
}

/// 上游 Qoder 后端装配对象（持有 `qoxy-qoder-cli` 会话与客户端，对外只暴露 `qoxy-provider` 契约）
pub(crate) struct QoderBackend {
    client: Arc<qoxy_qoder_cli::Client>,
    session: Arc<qoxy_qoder_cli::Session>,
    endpoints: Arc<qoxy_qoder_cli::EndpointResolver>,

    model_provider: Arc<qoxy_qoder_cli::ModelProvider>,
    usage_provider: Arc<qoxy_qoder_cli::UsageProvider>,
}

impl QoderBackend {
    pub(crate) async fn open(opts: &QoderCliOptions) -> Result<Self> {
        let transport = qoxy_qoder_cli::HttpTransport::new()?;
        let device = qoxy_qoder_cli::Device::load_or_create(&opts.paths.machine_id_path)?;
        let store = Arc::new(qoxy_qoder_cli::FileStore::new(&opts.paths.credentials_path));
        let session = Arc::new(qoxy_qoder_cli::Session::builder(transport.clone(), device.clone(), store).open().await?);
        let endpoints = Arc::new(qoxy_qoder_cli::EndpointResolver::new(transport.clone(), device.clone(), Arc::clone(&session), true));
        let client = Arc::new(qoxy_qoder_cli::Client::new(transport, device, Arc::clone(&session)));
        let model_provider = Arc::new(qoxy_qoder_cli::ModelProvider::new(Arc::clone(&client), Arc::clone(&endpoints)));
        let usage_provider = Arc::new(qoxy_qoder_cli::UsageProvider::new(Arc::clone(&client), Arc::clone(&endpoints)));
        Ok(Self {
            client,
            session,
            endpoints,
            model_provider,
            usage_provider,
        })
    }

    pub(crate) fn auth_provider(&self) -> Arc<dyn AuthProvider> {
        Arc::clone(&self.session) as _
    }

    pub(crate) fn model_provider(&self) -> Arc<dyn ModelProvider> {
        Arc::clone(&self.model_provider) as _
    }

    pub(crate) fn usage_provider(&self) -> Arc<dyn UsageProvider> {
        Arc::clone(&self.usage_provider) as _
    }

    pub(crate) fn chat_provider(&self, report_turn_completion: bool) -> Arc<dyn ChatProvider> {
        let chat = qoxy_qoder_cli::ChatProvider::new(Arc::clone(&self.client), Arc::clone(&self.endpoints)).report_turn_completion(report_turn_completion);
        Arc::new(chat)
    }
}

pub(crate) async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::error!("failed to install SIGTERM handler: {e}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => { tracing::info!("received SIGINT"); }
        _ = terminate => { tracing::info!("received SIGTERM"); }
    }
}
