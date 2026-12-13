//! `qoxy-openai`：OpenAI 入口协议契约层（对齐 `kiroxy-openai`）
//!
//! 仅包含 OpenAI 兼容协议的 DTO、入站 Service Traits、Axum 路由注册、SSE 编码与原始请求落盘；
//! 不感知 Qoder、模型别名、`session_id`、鉴权、`/usage` 或 `/health`。

#![allow(clippy::module_name_repetitions)]

pub mod chat;
pub mod model;

use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Serialize;

/// OpenAI 兼容协议路径前缀
pub const BASE_PATH: &str = "/v1";

/// 入口协议统一错误（映射为 HTTP 400 / 502 / 500 JSON 错误体与 SSE 错误帧）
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
    code: Option<&'static str>,
    message: &'a str,
    #[serde(rename = "type")]
    error_type: &'static str,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: ErrorDetail<'a>,
}

impl ApiError {
    pub(crate) fn status_and_type(&self) -> (StatusCode, &'static str, &str) {
        match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, "invalid_request_error", msg.as_str()),
            Self::Upstream(msg) => (StatusCode::BAD_GATEWAY, "upstream_error", msg.as_str()),
            Self::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", msg.as_str()),
        }
    }

    pub(crate) fn to_error_json(&self) -> String {
        serde_json::to_string(&ErrorBody::from(self))
            .unwrap_or_else(|_| r#"{"error":{"message":"internal error","type":"internal_error","code":null}}"#.to_string())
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
        Self {
            error: ErrorDetail {
                message,
                error_type,
                code: None,
            },
        }
    }
}

/// 从 OpenAI 请求头提取 API Key（`Authorization: Bearer <key>`）
pub fn extract_api_key(headers: &HeaderMap) -> Option<&str> {
    headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
}

/// 注册全部 OpenAI 路由（便捷入口，内部调 `chat::register` + `model::register`）
pub fn register<S: chat::ChatService + model::ModelService>(router: Router, svc: Arc<S>) -> Router {
    let router = chat::register(router, Arc::clone(&svc));
    model::register(router, svc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_error_status_mapping_and_json() {
        assert_eq!(ApiError::BadRequest(String::from("x")).into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(ApiError::Upstream(String::from("x")).into_response().status(), StatusCode::BAD_GATEWAY);
        assert_eq!(ApiError::Internal(String::from("x")).into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);

        let bad: serde_json::Value = serde_json::from_str(&ApiError::BadRequest(String::from("bad")).to_error_json()).unwrap();
        assert_eq!(bad["error"]["type"], "invalid_request_error");
        let internal: serde_json::Value = serde_json::from_str(&ApiError::Internal(String::from("boom")).to_error_json()).unwrap();
        assert_eq!(internal["error"]["type"], "internal_error");
    }

    #[test]
    fn test_extract_api_key() {
        let mut headers = HeaderMap::new();
        assert_eq!(extract_api_key(&headers), None);

        headers.insert("x-api-key", "sk-other".parse().unwrap());
        assert_eq!(extract_api_key(&headers), None);

        headers.insert(axum::http::header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(extract_api_key(&headers), None);

        headers.insert(axum::http::header::AUTHORIZATION, "Bearer sk-test".parse().unwrap());
        assert_eq!(extract_api_key(&headers), Some("sk-test"));
    }
}
