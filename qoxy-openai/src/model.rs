//! 模型列表：`/v1/models` 的 DTO（标准 OpenAI `data` + Codex 扩展 `models`）与 service 契约

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Serialize;

use crate::ApiError;

/// 多语言文案映射（如 `{"en": "...", "zh": "..."}`）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LocalizedText {
    locales: BTreeMap<String, String>,
}

/// 模型促销/错峰活动信息
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ModelPromotion {
    /// 活动当前是否生效
    pub active: bool,
    /// 活动规则标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,

    /// 活动折扣系数（如 `0.2` 表示 2 折）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_factor: Option<f64>,
    /// 活动前原始倍率
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_promotion_price_factor: Option<f64>,

    /// 活动时段所属时区
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// 活动结束时间（如 `08:00`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_end: Option<String>,
    /// 活动开始时间（如 `22:00`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start: Option<String>,

    /// 活动角标多语言文案
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<LocalizedText>,
    /// 活动说明链接多语言映射
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_url: Option<LocalizedText>,
    /// 活动详细说明多语言文案
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalizedText>,
}

/// 单个思考档位（对齐 Codex `ReasoningEffortPreset`）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReasoningLevel {
    /// 档位值，即 `reasoning_effort` 的取值
    pub effort: String,
    /// 档位说明
    pub description: String,
}

/// Codex 扩展模型条目
#[derive(Debug, Clone, Serialize)]
pub struct CodexModel {
    /// 模型唯一标识
    pub slug: String,
    /// 模型说明（含倍率与活动摘要）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 模型展示名称
    pub display_name: String,

    /// 是否免费模型
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_free: bool,
    /// 当前计费倍率
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_factor: Option<f64>,
    /// 优惠前原计费倍率
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_price_factor: Option<f64>,

    /// 模型标签列表
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// 模型活动信息
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promotion: Option<ModelPromotion>,

    /// 默认上下文窗口 token 数
    pub context_window: u32,
    /// 是否支持视觉多模态
    pub supports_vision: bool,
    /// 是否支持思考推理
    pub supports_reasoning: bool,
    /// 默认思考档位
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_reasoning_level: Option<String>,
    /// 支持的思考档位列表
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supported_reasoning_levels: Vec<ReasoningLevel>,
}

/// 标准 OpenAI 模型条目
#[derive(Debug, Clone, Serialize)]
pub struct Model {
    /// 模型标识
    pub id: String,
    /// 固定 `"model"`
    pub object: &'static str,
    /// 创建时间戳（Unix 秒）
    pub created: i64,
    /// 所属提供方
    pub owned_by: String,
}

/// `/v1/models` 响应体（同时输出标准 OpenAI `data` 与 Codex 扩展 `models`）
#[derive(Debug, Clone, Serialize)]
pub struct ModelList {
    /// 标准 OpenAI 模型条目列表
    pub data: Vec<Model>,
    /// Codex 扩展模型条目列表（含思考档位、上下文窗口、倍率与活动信息）
    pub models: Vec<CodexModel>,
    /// 固定 `"list"`
    pub object: &'static str,
}

/// `/v1/models` 业务服务契约
#[async_trait]
pub trait ModelService: Send + Sync + 'static {
    /// 返回可供客户端选择的模型目录
    async fn models(&self) -> Result<ModelList, ApiError>;
}

impl LocalizedText {
    /// 构造多语言文案映射
    pub const fn new(locales: BTreeMap<String, String>) -> Self {
        Self { locales }
    }

    /// 是否不包含任何文案
    pub fn is_empty(&self) -> bool {
        self.locales.is_empty()
    }
}

pub(crate) async fn list_models<S: ModelService + ?Sized>(State(svc): State<Arc<S>>) -> Response {
    match svc.models().await {
        Ok(list) => Json(list).into_response(),
        Err(err) => err.into_response(),
    }
}

/// 注册 `/v1/models` 路由
pub fn register<S: ModelService + ?Sized>(router: Router, svc: Arc<S>) -> Router {
    let path = format!("{}/models", crate::BASE_PATH);
    let routes = Router::new().route(&path, axum::routing::get(list_models::<S>)).with_state(svc);
    router.merge(routes)
}
