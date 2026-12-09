//! OpenAI `/v1/models` 服务实现（[`ModelService`]）

use std::sync::Arc;

use async_trait::async_trait;
use qoxy_openai::ApiError;
use qoxy_openai::model as oai;

use crate::model::ModelRegistry;

const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;

/// 实现 `qoxy_openai::model::ModelService`，将 `provider::Model` 投影为标准 OpenAI + Codex 模型列表
pub struct ModelService {
    model_registry: Arc<ModelRegistry>,
}

impl ModelService {
    pub const fn new(model_registry: Arc<ModelRegistry>) -> Self {
        Self { model_registry }
    }
}

#[async_trait]
impl oai::ModelService for ModelService {
    async fn models(&self) -> Result<oai::ModelList, ApiError> {
        let entries = self.model_registry.list_models().await.inspect_err(|err| {
            tracing::error!(error = %err, "failed to list models");
        })?;
        let mut openai_models = Vec::with_capacity(entries.len());
        let mut models = Vec::with_capacity(entries.len());

        for entry in entries {
            let default_context = resolve_context_window(&entry);
            let description = format_model_description(&entry);
            let promotion = entry.promotion.map(map_promotion);
            let supported_reasoning_levels = entry
                .supported_reasoning_efforts
                .into_iter()
                .map(|effort| {
                    let description = reasoning_effort_description(&effort).to_string();
                    oai::ReasoningLevel { effort, description }
                })
                .collect();
            let default_reasoning_level = entry.default_reasoning_effort;
            let display_name = if entry.display_name.is_empty() {
                entry.key.clone()
            } else {
                entry.display_name.clone()
            };

            let openai_model = oai::Model {
                id: entry.key.clone(),
                object: "model",
                created: 0,
                owned_by: "qoder".to_string(),
            };
            openai_models.push(openai_model);

            let codex_model = oai::CodexModel {
                promotion,
                description,
                display_name,
                default_reasoning_level,
                supported_reasoning_levels,
                slug: entry.key,
                tags: entry.tags,
                is_free: entry.is_free,
                price_factor: entry.price_factor,
                original_price_factor: entry.original_price_factor,
                context_window: default_context,
                supports_vision: entry.is_vl,
                supports_reasoning: entry.is_reasoning,
            };
            models.push(codex_model);
        }

        Ok(oai::ModelList {
            models,
            data: openai_models,
            object: "list",
        })
    }
}

/// 对外展示的有效上下文窗口（优先默认挡位，其次最大输入 token，兜底 `128000`）
fn resolve_context_window(model: &qoxy_provider::Model) -> u32 {
    model.default_context_window.filter(|&n| n > 0).or_else(|| model.max_input_tokens.filter(|&n| n > 0)).unwrap_or(DEFAULT_CONTEXT_WINDOW)
}

fn map_localized_text(text: qoxy_provider::LocalizedText) -> Option<oai::LocalizedText> {
    let mapped = oai::LocalizedText::new(text.into_locales());
    (!mapped.is_empty()).then_some(mapped)
}

fn map_promotion(promo: qoxy_provider::ModelPromotion) -> oai::ModelPromotion {
    oai::ModelPromotion {
        active: promo.active,
        rule_id: promo.rule_id,
        discount_factor: promo.discount_factor,
        before_promotion_price_factor: promo.before_promotion_price_factor,
        timezone: promo.timezone,
        window_end: promo.window_end,
        window_start: promo.window_start,
        badge: promo.badge.and_then(map_localized_text),
        link_url: promo.link_url.and_then(map_localized_text),
        description: promo.description.and_then(map_localized_text),
    }
}

fn format_price_factor(factor: f64) -> String {
    let formatted = format!("{factor:.2}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}x")
}

fn format_model_description(model: &qoxy_provider::Model) -> Option<String> {
    let mut parts = Vec::new();

    if let Some(price_part) = format_pricing_summary(model) {
        parts.push(price_part);
    }

    if let Some(promo) = &model.promotion
        && let Some(promo_part) = format_promotion_summary(promo)
    {
        parts.push(promo_part);
    }

    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_pricing_summary(model: &qoxy_provider::Model) -> Option<String> {
    if model.is_free {
        let base = model.price_factor.map(format_price_factor);
        let original = model.original_price_factor.filter(|&v| v > 0.0).map(format_price_factor);
        return match (base, original) {
            (Some(curr), Some(orig)) => Some(format!("{curr} (免费, 原 {orig})")),
            (Some(curr), None) => Some(format!("{curr} (免费)")),
            (None, Some(orig)) => Some(format!("免费 (原 {orig})")),
            (None, None) => Some("免费".to_string()),
        };
    }

    let current = model.price_factor?;
    let current_text = format_price_factor(current);
    let before = model
        .promotion
        .as_ref()
        .filter(|promo| promo.active)
        .and_then(|promo| promo.before_promotion_price_factor)
        .or(model.original_price_factor)
        .filter(|&orig| (orig - current).abs() > f64::EPSILON);

    match before {
        Some(orig) => Some(format!("{current_text} (原 {})", format_price_factor(orig))),
        None => Some(current_text),
    }
}

fn format_promotion_summary(promo: &qoxy_provider::ModelPromotion) -> Option<String> {
    let text = promo.description_text().or_else(|| promo.badge_text())?;
    if promo.active {
        return Some(format!("{text}（生效中）"));
    }

    Some(text.to_string())
}

fn reasoning_effort_description(effort: &str) -> &'static str {
    match effort {
        "none" => "Disable extended reasoning",
        "minimal" => "Minimal reasoning effort",
        "low" => "Fast responses with light reasoning",
        "medium" => "Balanced reasoning depth and speed",
        "high" => "Deep reasoning for complex tasks",
        "xhigh" => "Extra-high reasoning depth",
        "max" => "Maximum reasoning depth",
        _ => "Custom reasoning effort",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use oai::ModelService as _;
    use qoxy_provider::{
        AuthProvider, LocalizedText, LoginSession, Model, ModelCatalog, ModelPromotion, ModelProvider as UpstreamModelProvider, ProviderError,
    };

    use super::*;
    use crate::auth::{AccountAuth, AccountRegion, AuthState};
    use crate::model::UpstreamModelProvider as CoreUpstreamModelProvider;

    struct FixedAuthProvider;

    struct StubModelProvider(Vec<Model>);

    #[async_trait]
    impl AuthProvider for FixedAuthProvider {
        async fn state(&self) -> AuthState {
            AuthState::Authenticated { region: AccountRegion::Intl }
        }

        async fn begin_login(&self, _region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
            Err(ProviderError::Unauthenticated)
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            Ok(false)
        }
    }

    #[async_trait]
    impl UpstreamModelProvider for StubModelProvider {
        async fn list_models(&self) -> Result<ModelCatalog, ProviderError> {
            let mut groups = HashMap::new();
            groups.insert("assistant".to_string(), self.0.clone());
            Ok(ModelCatalog { groups })
        }
    }

    #[tokio::test]
    async fn test_models_outputs_openai_data_and_codex_model_info() {
        let model = Model {
            key: "ultimate".to_string(),
            display_name: "Ultimate".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            is_vl: true,
            is_reasoning: true,
            enable: true,
            price_factor: Some(2.0),
            promotion: Some(ModelPromotion {
                active: false,
                rule_id: Some("idle_time_model_credit_discount".to_string()),
                discount_factor: Some(0.2),
                before_promotion_price_factor: Some(2.0),
                timezone: Some("Asia/Singapore".to_string()),
                window_start: Some("22:00".to_string()),
                window_end: Some("08:00".to_string()),
                badge: Some(LocalizedText::new(BTreeMap::from([
                    ("en".to_string(), "Off-Peak 80% off".to_string()),
                    ("zh".to_string(), "错峰2折".to_string()),
                ]))),
                description: Some(LocalizedText::new(BTreeMap::from([("zh".to_string(), "错峰时段2折优惠（10 PM-8 AM UTC+8）".to_string())]))),
                link_url: None,
            }),
            max_input_tokens: Some(1_000_000),
            default_context_window: Some(200_000),
            supported_reasoning_efforts: vec!["low".to_string(), "high".to_string()],
            default_reasoning_effort: Some("high".to_string()),
            ..Model::default()
        };

        let free_model = Model {
            key: "efficient".to_string(),
            display_name: "Efficient".to_string(),
            enable: true,
            is_free: true,
            price_factor: Some(0.0),
            original_price_factor: Some(0.1),
            tags: vec!["free".to_string()],
            ..Model::default()
        };

        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let upstream = Arc::new(CoreUpstreamModelProvider::new(Arc::new(StubModelProvider(vec![model, free_model])), auth));
        let model_registry = Arc::new(ModelRegistry::new(vec![upstream]));
        let service = ModelService::new(model_registry);

        let list = service.models().await.unwrap();
        assert_eq!(list.object, "list");
        assert_eq!(list.data.len(), 2);
        assert_eq!(list.data[0].id, "efficient");
        assert_eq!(list.data[1].id, "ultimate");

        // 标准 OpenAI data[] 仅保留四个官方字段
        let data_json = serde_json::to_value(&list.data[1]).unwrap();
        let data_obj = data_json.as_object().unwrap();
        assert_eq!(data_obj.len(), 4);
        assert!(!data_obj.contains_key("promotion"));
        assert!(!data_obj.contains_key("price_factor"));

        let eff = &list.models[0];
        assert_eq!(eff.slug, "efficient");
        assert!(eff.is_free);
        assert_eq!(eff.price_factor, Some(0.0));
        assert_eq!(eff.original_price_factor, Some(0.1));
        assert_eq!(eff.tags, vec!["free"]);
        assert_eq!(eff.description.as_deref(), Some("0x (免费, 原 0.1x)"));

        let ult = &list.models[1];
        assert_eq!(ult.slug, "ultimate");
        assert_eq!(ult.context_window, 200_000);
        assert_eq!(ult.price_factor, Some(2.0));
        assert_eq!(ult.description.as_deref(), Some("2x · 错峰时段2折优惠（10 PM-8 AM UTC+8）"));
        assert_eq!(ult.promotion.as_ref().and_then(|p| p.discount_factor), Some(0.2));
        assert_eq!(resolve_context_window(&Model::default()), DEFAULT_CONTEXT_WINDOW);
        assert_eq!(ult.default_reasoning_level.as_deref(), Some("high"));
        assert_eq!(ult.supported_reasoning_levels.len(), 2);
        assert_eq!(ult.supported_reasoning_levels[0].effort, "low");
        assert_eq!(ult.supported_reasoning_levels[1].effort, "high");
    }
}
