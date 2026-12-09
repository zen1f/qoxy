//! Qoder 上游适配器（封装 `qoxy-qoder-cli` 会话并对外暴露 `qoxy-provider` 能力）

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use qoxy_provider::{AuthProvider, ChatProvider, ModelProvider, UsageProvider};

/// 实体 QoderBackend：持有上游 Qoder 会话与客户端，对外暴露 `qoxy-provider` 能力对象
pub struct QoderBackend {
    client: Arc<qoxy_qoder_cli::Client>,
    session: Arc<qoxy_qoder_cli::Session>,
    endpoints: Arc<qoxy_qoder_cli::EndpointResolver>,

    model_provider: Arc<qoxy_qoder_cli::ModelProvider>,
    usage_provider: Arc<qoxy_qoder_cli::UsageProvider>,
}

impl QoderBackend {
    /// 按指定本地状态路径打开 Qoder 会话并初始化上游客户端
    ///
    /// # Errors
    ///
    /// 初始化传输层、设备标识或凭证会话失败时返回错误。
    pub async fn open(machine_id_path: &Path, credentials_path: &Path) -> Result<Self> {
        let transport = qoxy_qoder_cli::HttpTransport::new()?;
        let device = qoxy_qoder_cli::Device::load_or_create(machine_id_path)?;
        let store = Arc::new(qoxy_qoder_cli::FileStore::new(credentials_path));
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

    pub fn auth_provider(&self) -> Arc<dyn AuthProvider> {
        Arc::clone(&self.session) as _
    }

    pub fn model_provider(&self) -> Arc<dyn ModelProvider> {
        Arc::clone(&self.model_provider) as _
    }

    pub fn usage_provider(&self) -> Arc<dyn UsageProvider> {
        Arc::clone(&self.usage_provider) as _
    }

    pub fn chat_provider(&self, report_turn_completion: bool) -> Arc<dyn ChatProvider> {
        let chat = qoxy_qoder_cli::ChatProvider::new(Arc::clone(&self.client), Arc::clone(&self.endpoints)).report_turn_completion(report_turn_completion);
        Arc::new(chat)
    }
}
