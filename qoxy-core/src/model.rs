//! 可用模型域：目录提供者抽象、上游 TTL 缓存、别名映射与注册表聚合（[`ModelRegistry`]）
//!
//! - [`UpstreamModelProvider`] 封装 `qoxy_provider::ModelProvider`，以单写者 `RwLock` 维护 5 分钟 TTL 缓存与 `InvalidGrant` 过期推进；
//! - [`AliasModelProvider`] 仅做请求名称到下游 `targets` 的映射，不向 `/v1/models` 暴露虚拟条目；
//! - [`ModelRegistry`] 聚合一组 [`ModelProvider`]，提供统一的 `list_models` 与 `resolve`。

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
pub use qoxy_provider::{LocalizedText, Model, ModelPromotion};
use qoxy_provider::{ModelCatalog, ProviderError};
use tokio::sync::RwLock;
use tokio::time::Instant;

use crate::Error;
use crate::auth::AccountAuth;

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// 模型目录域错误
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    /// 上游凭证缺失或已失效
    #[error("upstream not authenticated: {0}")]
    NotAuthenticated(String),
    /// 上游模型目录调用失败
    #[error("upstream model error: {0}")]
    Upstream(String),
}

/// 值对象 ModelEntry：模型目录中的单条记录
#[derive(Debug, Clone)]
pub struct ModelEntry {
    /// 对外模型元信息（如 `key = "claude"`）
    pub model: Model,
    /// 发往上游的模型配置（如 `key = "ultimate"`）
    pub upstream: Model,
}

/// 模型目录域入站领域服务 Trait
#[async_trait]
pub trait ModelService: Send + Sync + 'static {
    /// 返回过滤、排序、去重后的可用模型列表
    async fn list(&self) -> Result<Vec<Model>, ModelError>;
}

/// 契约 ModelProvider：`qoxy-core` 模型域统一提供者（纯目录，无 `stream_chat`）
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// 返回对外可见模型条目（`AliasModelProvider` 返回空 Vec，不污染 `/v1/models`）
    async fn list(&self) -> Result<Vec<ModelEntry>, Error>;

    /// 按请求模型名解析；不归本提供者管辖返回 `Ok(None)`
    async fn resolve(&self, requested: &str) -> Result<Option<ModelEntry>, Error>;
}

#[derive(Debug, Clone)]
struct CachedModels {
    models: Arc<BTreeMap<String, Model>>,
    loaded_at: Instant,
}

/// 实体 UpstreamModelProvider：包装 `qoxy_provider::ModelProvider`，持有 5 分钟 TTL 缓存与 `InvalidGrant` 过期推进
pub struct UpstreamModelProvider {
    auth: Arc<AccountAuth>,
    cache: RwLock<Option<CachedModels>>,
    catalog: Arc<dyn qoxy_provider::ModelProvider>,
}

/// 实体 AliasModelProvider：纯名称映射，引用下游 `targets`（不含自身，无递归与循环引用）
pub struct AliasModelProvider {
    aliases: HashMap<String, String>,
    targets: Vec<Arc<dyn ModelProvider>>,
}

/// 聚合根 ModelRegistry：仅保存 `Vec<Arc<dyn ModelProvider>>`，实现 [`ModelService`]
pub struct ModelRegistry {
    providers: Vec<Arc<dyn ModelProvider>>,
}

impl ModelRegistry {
    pub fn new(providers: Vec<Arc<dyn ModelProvider>>) -> Self {
        Self { providers }
    }

    /// 顺序查询各 provider，返回首个命中的 [`ModelEntry`]；均未命中返回 [`Error::ModelNotFound`]
    pub(crate) async fn resolve(&self, requested: &str) -> Result<ModelEntry, Error> {
        for provider in &self.providers {
            if let Some(entry) = provider.resolve(requested).await? {
                return Ok(entry);
            }
        }
        Err(Error::ModelNotFound(requested.to_string()))
    }

    /// 合并全部 provider 的 `list()`，按 `model.key` 去重排序
    pub(crate) async fn list_models(&self) -> Result<Vec<Model>, Error> {
        let mut merged = BTreeMap::new();
        for provider in &self.providers {
            for entry in provider.list().await? {
                merged.entry(entry.model.key.clone()).or_insert(entry.model);
            }
        }
        Ok(merged.into_values().collect())
    }
}

#[async_trait]
impl ModelService for ModelRegistry {
    async fn list(&self) -> Result<Vec<Model>, ModelError> {
        self.list_models().await.map_err(map_model_error)
    }
}

impl UpstreamModelProvider {
    pub fn new(catalog: Arc<dyn qoxy_provider::ModelProvider>, auth: Arc<AccountAuth>) -> Self {
        Self {
            auth,
            catalog,
            cache: RwLock::new(None),
        }
    }

    /// 过滤未启用或空标识模型，并按 `key` 去重合并为有序映射
    pub(crate) fn collect_enabled_models(catalog: ModelCatalog) -> BTreeMap<String, Model> {
        let mut out = BTreeMap::new();
        for model in catalog.groups.into_values().flatten().filter(|m| m.enable && !m.key.is_empty()) {
            out.entry(model.key.clone()).or_insert(model);
        }
        out
    }

    async fn load_models(&self) -> Result<Arc<BTreeMap<String, Model>>, Error> {
        let now = Instant::now();
        if let Some(cached) = self.cache.read().await.as_ref()
            && now.saturating_duration_since(cached.loaded_at) < REFRESH_INTERVAL
        {
            return Ok(Arc::clone(&cached.models));
        }

        let mut guard = self.cache.write().await;
        let now = Instant::now();
        if let Some(cached) = guard.as_ref()
            && now.saturating_duration_since(cached.loaded_at) < REFRESH_INTERVAL
        {
            return Ok(Arc::clone(&cached.models));
        }

        let catalog = match self.catalog.list_models().await {
            Ok(catalog) => catalog,
            Err(err @ ProviderError::InvalidGrant { .. }) => {
                self.auth.mark_expired();
                return Err(Error::from(err));
            }
            Err(err) => {
                let Some(cached) = guard.as_mut() else {
                    return Err(Error::from(err));
                };

                tracing::warn!(error = %err, "failed to refresh models; keeping existing cache");
                cached.loaded_at = now;
                return Ok(Arc::clone(&cached.models));
            }
        };

        let selected = Self::collect_enabled_models(catalog);
        tracing::info!(model_count = selected.len(), "loaded upstream models");
        let models = Arc::new(selected);
        *guard = Some(CachedModels {
            models: Arc::clone(&models),
            loaded_at: now,
        });
        Ok(models)
    }
}

#[async_trait]
impl ModelProvider for UpstreamModelProvider {
    async fn list(&self) -> Result<Vec<ModelEntry>, Error> {
        let models = self.load_models().await?;
        Ok(models
            .values()
            .cloned()
            .map(|model| ModelEntry {
                upstream: model.clone(),
                model,
            })
            .collect())
    }

    async fn resolve(&self, requested: &str) -> Result<Option<ModelEntry>, Error> {
        let models = self.load_models().await?;
        Ok(models.get(requested).cloned().map(|model| ModelEntry {
            upstream: model.clone(),
            model,
        }))
    }
}

impl AliasModelProvider {
    pub fn new(aliases: HashMap<String, String>, targets: Vec<Arc<dyn ModelProvider>>) -> Self {
        Self { aliases, targets }
    }
}

#[async_trait]
impl ModelProvider for AliasModelProvider {
    async fn list(&self) -> Result<Vec<ModelEntry>, Error> {
        Ok(Vec::new())
    }

    async fn resolve(&self, requested: &str) -> Result<Option<ModelEntry>, Error> {
        let Some(target_key) = self.aliases.get(requested) else {
            return Ok(None);
        };

        for target in &self.targets {
            if let Some(entry) = target.resolve(target_key).await? {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }
}

fn map_model_error(err: Error) -> ModelError {
    match err {
        Error::NotAuthenticated(msg) => ModelError::NotAuthenticated(msg),
        other => ModelError::Upstream(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use qoxy_provider::{AuthProvider, LoginSession};

    use super::*;
    use crate::auth::{AccountRegion, AuthService, AuthState};

    struct FixedAuthProvider(AuthState);

    struct StubModelProvider {
        responses: Mutex<Vec<Result<ModelCatalog, ProviderError>>>,
        calls: AtomicUsize,
    }

    impl StubModelProvider {
        fn new(responses: Vec<Result<ModelCatalog, ProviderError>>) -> Self {
            Self {
                responses: Mutex::new(responses),
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl AuthProvider for FixedAuthProvider {
        async fn state(&self) -> AuthState {
            self.0
        }

        async fn begin_login(&self, _region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
            Err(ProviderError::Unauthenticated)
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            Ok(false)
        }
    }

    #[async_trait]
    impl qoxy_provider::ModelProvider for StubModelProvider {
        async fn list_models(&self) -> Result<ModelCatalog, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.responses.lock().unwrap().remove(0)
        }
    }

    fn sample_catalog() -> ModelCatalog {
        let model = Model {
            key: "ultimate".to_string(),
            display_name: "Ultimate".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            is_vl: true,
            is_reasoning: true,
            enable: true,
            max_input_tokens: Some(1_000_000),
            default_context_window: Some(200_000),
            supported_reasoning_efforts: vec!["low".to_string(), "high".to_string()],
            default_reasoning_effort: Some("high".to_string()),
            ..Model::default()
        };
        let mut groups = HashMap::new();
        groups.insert("assistant".to_string(), vec![model]);
        ModelCatalog { groups }
    }

    #[test]
    fn test_collect_enabled_models_deduplicates_and_filters_disabled_or_empty() {
        let mut groups = HashMap::new();
        let assistant_models = vec![
            Model {
                key: "ultimate".to_string(),
                display_name: "Ultimate".to_string(),
                enable: true,
                ..Model::default()
            },
            Model {
                key: String::new(),
                display_name: "EmptyKey".to_string(),
                enable: true,
                ..Model::default()
            },
        ];
        groups.insert("assistant".to_string(), assistant_models);
        let expert_models = vec![
            Model {
                key: "ultimate".to_string(),
                display_name: "Duplicate".to_string(),
                enable: true,
                ..Model::default()
            },
            Model {
                key: "cmodel".to_string(),
                display_name: "Cantus".to_string(),
                enable: true,
                ..Model::default()
            },
            Model {
                key: "disabled-m".to_string(),
                display_name: "Off".to_string(),
                enable: false,
                ..Model::default()
            },
        ];
        groups.insert("experts".to_string(), expert_models);
        let catalog = ModelCatalog { groups };
        let selected = UpstreamModelProvider::collect_enabled_models(catalog);
        let keys: Vec<&str> = selected.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["cmodel", "ultimate"]);
    }

    #[tokio::test(start_paused = true)]
    async fn test_model_registry_resolves_aliases_caches_and_falls_back_on_refresh_failure() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let stub = Arc::new(StubModelProvider::new(vec![
            Ok(sample_catalog()),
            Err(ProviderError::Transport("temporary outage".to_string())),
            Err(ProviderError::InvalidGrant { detail: "revoked".to_string() }),
        ]));
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(stub.clone(), Arc::clone(&auth)));
        let mut aliases = HashMap::new();
        aliases.insert("qoder-ult".to_string(), "ultimate".to_string());

        let alias_provider: Arc<dyn ModelProvider> = Arc::new(AliasModelProvider::new(aliases, vec![Arc::clone(&upstream)]));
        let model_registry = ModelRegistry::new(vec![alias_provider, upstream]);

        let resolved = model_registry.resolve("qoder-ult").await.unwrap();
        assert_eq!(resolved.model.key, "ultimate");
        assert_eq!(resolved.upstream.key, "ultimate");
        assert_eq!(stub.calls.load(Ordering::SeqCst), 1);

        // TTL 内命中缓存
        tokio::time::advance(Duration::from_secs(120)).await;
        let direct = model_registry.resolve("ultimate").await.unwrap();
        assert_eq!(direct.model.key, "ultimate");
        assert_eq!(ModelService::list(&model_registry).await.unwrap().len(), 1);
        assert_eq!(stub.calls.load(Ordering::SeqCst), 1);

        // 过期遇到瞬时网络故障时降级保留旧缓存
        tokio::time::advance(Duration::from_secs(200)).await;
        let fallback = model_registry.resolve("ultimate").await.unwrap();
        assert_eq!(fallback.model.key, "ultimate");
        assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

        // 未知模型返回 ModelNotFound
        let err = model_registry.resolve("does-not-exist").await.unwrap_err();
        assert!(matches!(err, Error::ModelNotFound(_)));

        // 过期刷新遇 InvalidGrant 推进认证过期状态并报错
        tokio::time::advance(Duration::from_secs(301)).await;
        let expired_err = ModelService::list(&model_registry).await.unwrap_err();
        assert!(matches!(expired_err, ModelError::NotAuthenticated(_)));
        assert_eq!(auth.state(), AuthState::Expired);
    }
}
