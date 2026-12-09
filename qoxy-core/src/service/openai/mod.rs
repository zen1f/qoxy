//! OpenAI 入站协议服务实现（实现 `qoxy-openai` 的 `ChatService` 与 `ModelService`）

mod chat;
mod model;
mod stream;

pub use chat::ChatService;
pub use model::ModelService;
use qoxy_openai::ApiError;

use crate::Error;

/// [`Error`] 到 `qoxy_openai::ApiError` 的唯一映射边界
impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        match err {
            Error::InvalidInput(msg) => Self::BadRequest(msg),
            Error::ModelNotFound(_) | Error::UnsupportedReasoningEffort { .. } => Self::BadRequest(err.to_string()),
            Error::NotAuthenticated(msg) | Error::Upstream(msg) => Self::Upstream(msg),
            Error::Internal(msg) => Self::Internal(msg),
        }
    }
}
