//! `qoxy-anthropic`：Anthropic Messages 入口协议契约层
//!
//! 仅包含 Anthropic Messages 兼容协议的 DTO、入站 Service Trait、Axum 路由注册、SSE 编码与原始请求落盘；
//! 不感知 Qoder、模型别名、会话池、鉴权、`/usage` 或 `/health`。

#![allow(clippy::module_name_repetitions)]

pub mod message;

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Serialize;

/// Anthropic Messages 协议路径前缀
pub const BASE_PATH: &str = "/v1";

/// 入口协议统一错误（映射为 HTTP 400 / 502 / 500 Anthropic JSON 错误体与 SSE `error` 帧）
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// 客户端请求参数非法（HTTP 400）
    #[error("bad request: {0}")]
    BadRequest(String),
    /// 上游服务错误（HTTP 502）
    #[error("upstream error: {0}")]
    Upstream(String),
    /// 服务端内部错误（HTTP 500）
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Serialize)]
struct ErrorDetail<'a> {
    message: &'a str,
    #[serde(rename = "type")]
    error_type: &'static str,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    error: ErrorDetail<'a>,
}

impl ApiError {
    pub(crate) fn status_and_type(&self) -> (StatusCode, &'static str, &str) {
        match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, "invalid_request_error", msg.as_str()),
            Self::Upstream(msg) => (StatusCode::BAD_GATEWAY, "api_error", msg.as_str()),
            Self::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, "api_error", msg.as_str()),
        }
    }

    pub(crate) fn to_error_json(&self) -> String {
        serde_json::to_string(&ErrorBody::from(self))
            .unwrap_or_else(|_| r#"{"type":"error","error":{"type":"api_error","message":"internal error"}}"#.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, _, _) = self.status_and_type();
        (status, Json(ErrorBody::from(&self))).into_response()
    }
}

impl<'a> From<&'a ApiError> for ErrorBody<'a> {
    fn from(err: &'a ApiError) -> Self {
        let (_, error_type, message) = err.status_and_type();
        let error = ErrorDetail { message, error_type };
        Self { error, kind: "error" }
    }
}

/// 注册全部 Anthropic Messages 路由（便捷入口，内部调 `message::register`）
pub fn register<S: message::MessageService + ?Sized>(router: Router, svc: Arc<S>) -> Router {
    message::register(router, svc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_error_status_mapping_and_json() {
        assert_eq!(ApiError::BadRequest(String::from("bad")).into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(ApiError::Upstream(String::from("up")).into_response().status(), StatusCode::BAD_GATEWAY);
        assert_eq!(ApiError::Internal(String::from("boom")).into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);

        let bad: serde_json::Value = serde_json::from_str(&ApiError::BadRequest(String::from("missing model")).to_error_json()).unwrap();
        assert_eq!(bad["type"], "error");
        assert_eq!(bad["error"]["type"], "invalid_request_error");
        assert_eq!(bad["error"]["message"], "missing model");

        let upstream: serde_json::Value = serde_json::from_str(&ApiError::Upstream(String::from("gateway timeout")).to_error_json()).unwrap();
        assert_eq!(upstream["type"], "error");
        assert_eq!(upstream["error"]["type"], "api_error");
        assert_eq!(upstream["error"]["message"], "gateway timeout");

        let internal: serde_json::Value = serde_json::from_str(&ApiError::Internal(String::from("boom")).to_error_json()).unwrap();
        assert_eq!(internal["type"], "error");
        assert_eq!(internal["error"]["type"], "api_error");
        assert_eq!(internal["error"]["message"], "boom");
    }
}
