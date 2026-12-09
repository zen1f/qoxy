//! `qoxy-core` 统一业务错误（与 `qoxy_openai::ApiError` 彻底解耦）

use qoxy_provider::ProviderError;

/// 代理业务核心统一错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// 客户端请求参数不合法
    #[error("{0}")]
    InvalidInput(String),
    /// 目标模型或别名不存在
    #[error("unknown model: {0}")]
    ModelNotFound(String),
    /// 目标模型不支持指定的思考强度档位
    #[error("unsupported reasoning_effort `{effort}` for model `{model}`; supported: [{supported}]")]
    UnsupportedReasoningEffort { effort: String, model: String, supported: String },
    /// 上游凭证缺失或已失效
    #[error("upstream not authenticated: {0}")]
    NotAuthenticated(String),
    /// 上游服务调用失败
    #[error("upstream error: {0}")]
    Upstream(String),
    /// 服务端内部错误
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<ProviderError> for Error {
    fn from(err: ProviderError) -> Self {
        match err {
            ProviderError::Unauthenticated => Self::NotAuthenticated("please run `qoxy login`".to_string()),
            ProviderError::InvalidGrant { detail } => Self::NotAuthenticated(detail),
            other => Self::Upstream(other.to_string()),
        }
    }
}
