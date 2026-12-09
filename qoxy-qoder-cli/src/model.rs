//! 模型目录提供者（[`ModelProvider`]）
//!
//! 封装 `GET <infer>/algo/api/v2/model/list` 与双格式响应解包（外层 `outputs.external_model_config` 或平铺映射），
//! 并将上游原始 `context_config` / `thinking_config` 归一化为 [`provider::Model`]。

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use qoxy_provider as provider;
use serde::Deserialize;

use crate::client::{Client, CosyRequest};
use crate::endpoint::EndpointResolver;
use crate::{Error, b64};

const MODEL_LIST_PATH: &str = "/algo/api/v2/model/list";

/// Qoder CLI 模型目录提供者
#[derive(Debug, Clone)]
pub struct ModelProvider {
    client: Arc<Client>,
    endpoints: Arc<EndpointResolver>,
}

#[derive(Deserialize)]
struct ContextOption {
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    token_count: u32,
}

#[derive(Deserialize)]
struct EffortOption {
    #[serde(default)]
    is_default: bool,
}

#[derive(Deserialize)]
struct ThinkingEnabledConfig {
    #[serde(default)]
    efforts: HashMap<String, EffortOption>,
    #[serde(default)]
    is_default: bool,
}

#[derive(Deserialize)]
struct ThinkingDisabledConfig {
    #[serde(default)]
    is_default: bool,
}

#[derive(Deserialize)]
struct ThinkingConfig {
    #[serde(default)]
    enabled: Option<ThinkingEnabledConfig>,
    #[serde(default)]
    disabled: Option<ThinkingDisabledConfig>,
}

#[derive(Deserialize)]
struct Promotion {
    #[serde(default)]
    active: bool,
    #[serde(default)]
    rule_id: Option<String>,

    #[serde(default)]
    discount_factor: Option<f64>,
    #[serde(default)]
    before_promotion_price_factor: Option<f64>,

    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    window_end: Option<String>,
    #[serde(default)]
    window_start: Option<String>,

    #[serde(default)]
    badge: Option<BTreeMap<String, String>>,
    #[serde(default)]
    link_url: Option<BTreeMap<String, String>>,
    #[serde(default)]
    description: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Model {
    key: String,
    #[serde(default = "default_format")]
    format: String,
    #[serde(default = "default_source")]
    source: String,
    #[serde(default)]
    display_name: String,

    #[serde(default)]
    is_vl: bool,
    #[serde(default = "default_true")]
    enable: bool,
    #[serde(default)]
    is_free: bool,
    #[serde(default)]
    is_reasoning: bool,

    #[serde(default)]
    price_factor: Option<f64>,
    #[serde(default)]
    original_price_factor: Option<f64>,

    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    promotion: Option<Promotion>,

    #[serde(default)]
    context_config: HashMap<String, ContextOption>,
    #[serde(default)]
    thinking_config: Option<ThinkingConfig>,
    #[serde(default)]
    max_input_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct ListModelOutputs {
    external_model_config: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ListModelReply {
    Wrapped { outputs: ListModelOutputs },
    Plain(HashMap<String, serde_json::Value>),
}

impl ModelProvider {
    /// 基于共享 [`Client`] 与 [`EndpointResolver`] 构造 [`ModelProvider`]
    pub const fn new(client: Arc<Client>, endpoints: Arc<EndpointResolver>) -> Self {
        Self { client, endpoints }
    }
}

#[async_trait]
impl provider::ModelProvider for ModelProvider {
    async fn list_models(&self) -> Result<provider::ModelCatalog, provider::ProviderError> {
        let req = CosyRequest::get(self.endpoints.infer().await?, MODEL_LIST_PATH).accept_json().build();

        let raw = self.client.send(&req).await?.text_if_success().await?;

        Ok(provider::ModelCatalog::from(serde_json::from_str::<ListModelReply>(&b64::decode_or_passthrough(&raw)).map_err(Error::Deserialize)?))
    }
}

impl ThinkingConfig {
    fn supported_reasoning_efforts(&self) -> Vec<String> {
        let has_none = self.disabled.is_some();
        let mut efforts = Vec::new();
        if has_none {
            efforts.push("none".to_string());
        }

        if let Some(enabled) = &self.enabled {
            efforts.extend(enabled.efforts.keys().filter(|key| !has_none || key.as_str() != "none").cloned());
        }

        efforts.sort_by(|a, b| effort_rank(a).cmp(&effort_rank(b)).then_with(|| a.cmp(b)));
        efforts
    }

    fn default_reasoning_effort(&self) -> Option<String> {
        if let Some(enabled) = &self.enabled
            && enabled.is_default
            && let Some(key) = enabled.default_effort()
        {
            return Some(key.to_string());
        }

        if let Some(disabled) = &self.disabled
            && disabled.is_default
        {
            return Some("none".to_string());
        }

        self.enabled.as_ref().and_then(ThinkingEnabledConfig::default_effort).map(str::to_string)
    }
}

impl ThinkingEnabledConfig {
    fn default_effort(&self) -> Option<&str> {
        self.efforts.iter().find_map(|(key, opt)| opt.is_default.then_some(key.as_str()))
    }
}

impl From<ListModelReply> for provider::ModelCatalog {
    fn from(reply: ListModelReply) -> Self {
        let raw_map = match reply {
            ListModelReply::Wrapped { outputs } => outputs.external_model_config,
            ListModelReply::Plain(map) => map,
        };
        let mut groups = HashMap::with_capacity(raw_map.len());
        for (group, val) in raw_map {
            if let Ok(list) = serde_json::from_value::<Vec<Model>>(val) {
                groups.insert(group, list.into_iter().map(provider::Model::from).collect());
            }
        }
        Self { groups }
    }
}

impl From<Model> for provider::Model {
    fn from(model: Model) -> Self {
        let tags = model
            .tags
            .into_iter()
            .filter_map(|tag| {
                let trimmed = tag.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
            .collect();
        let promotion = model.promotion.map(provider::ModelPromotion::from);
        let default_context_window = model.context_config.values().find(|opt| opt.is_default && opt.token_count > 0).map(|opt| opt.token_count);
        let supported_reasoning_efforts = model.thinking_config.as_ref().map(ThinkingConfig::supported_reasoning_efforts).unwrap_or_default();
        let default_reasoning_effort = model.thinking_config.as_ref().and_then(ThinkingConfig::default_reasoning_effort);

        Self {
            tags,
            promotion,
            default_context_window,
            default_reasoning_effort,
            supported_reasoning_efforts,
            key: model.key,
            format: model.format,
            source: model.source,
            display_name: model.display_name,
            is_vl: model.is_vl,
            enable: model.enable,
            is_free: model.is_free,
            is_reasoning: model.is_reasoning,
            price_factor: non_negative_factor(model.price_factor),
            original_price_factor: non_negative_factor(model.original_price_factor),
            max_input_tokens: model.max_input_tokens.filter(|&n| n > 0),
        }
    }
}

impl From<Promotion> for provider::ModelPromotion {
    fn from(promo: Promotion) -> Self {
        Self {
            active: promo.active,
            rule_id: non_empty_trimmed(promo.rule_id),
            discount_factor: non_negative_factor(promo.discount_factor),
            before_promotion_price_factor: non_negative_factor(promo.before_promotion_price_factor),
            timezone: non_empty_trimmed(promo.timezone),
            window_end: non_empty_trimmed(promo.window_end),
            window_start: non_empty_trimmed(promo.window_start),
            badge: localized_text(promo.badge),
            link_url: localized_text(promo.link_url),
            description: localized_text(promo.description),
        }
    }
}

fn non_negative_factor(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn localized_text(value: Option<BTreeMap<String, String>>) -> Option<provider::LocalizedText> {
    value.map(provider::LocalizedText::new).filter(|text| !text.is_empty())
}

fn default_source() -> String {
    "system".to_string()
}

fn default_format() -> String {
    "openai".to_string()
}

const fn default_true() -> bool {
    true
}

fn effort_rank(effort: &str) -> u8 {
    match effort {
        "none" => 0,
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        _ => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_wrapped_external_model_config_reply() {
        let raw = r#"{
            "outputs": {
                "external_model_config": {
                    "assistant": [
                        {"key": "fast", "display_name": "Fast", "source": "system", "format": "openai", "is_vl": true, "is_reasoning": false, "max_input_tokens": 200000, "enable": true},
                        {"key": "disabled-m", "display_name": "Off", "enable": false}
                    ]
                }
            }
        }"#;
        let catalog = provider::ModelCatalog::from(serde_json::from_str::<ListModelReply>(raw).unwrap());
        let assistant = &catalog.groups["assistant"];
        assert_eq!(assistant.len(), 2);
        assert_eq!(assistant[0].key, "fast");
        assert!(assistant[0].enable);
        assert_eq!(assistant[0].max_input_tokens, Some(200_000));
        assert_eq!(assistant[1].key, "disabled-m");
        assert!(!assistant[1].enable);
    }

    #[test]
    fn test_parse_plain_reply_normalizes_context_and_thinking_capabilities() {
        let raw = r#"{
            "assistant": [
                {
                    "key": "ultimate",
                    "display_name": "Ultimate",
                    "source": "system",
                    "format": "openai",
                    "is_vl": true,
                    "is_reasoning": true,
                    "max_input_tokens": 1000000,
                    "enable": true,
                    "context_config": {
                        "200K": {"token_count": 200000, "is_default": true},
                        "1M": {"token_count": 1000000, "is_default": false}
                    },
                    "thinking_config": {
                        "enabled": {
                            "is_default": true,
                            "efforts": {
                                "low": {},
                                "medium": {},
                                "high": {"is_default": true},
                                "xhigh": {},
                                "max": {}
                            }
                        }
                    }
                },
                {
                    "key": "qmodel_latest",
                    "display_name": "QModel Latest",
                    "enable": true,
                    "thinking_config": {
                        "disabled": {},
                        "enabled": {
                            "is_default": true,
                            "efforts": {
                                "low": {},
                                "high": {"is_default": true},
                                "xhigh": {}
                            }
                        }
                    }
                },
                {
                    "key": "kmodel",
                    "display_name": "KModel",
                    "enable": true
                }
            ]
        }"#;

        let catalog = provider::ModelCatalog::from(serde_json::from_str::<ListModelReply>(raw).unwrap());
        let by_key: HashMap<&str, &provider::Model> = catalog.groups["assistant"].iter().map(|m| (m.key.as_str(), m)).collect();

        assert_eq!(by_key["ultimate"].default_context_window, Some(200_000));
        assert_eq!(by_key["ultimate"].supported_reasoning_efforts, vec!["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(by_key["ultimate"].default_reasoning_effort.as_deref(), Some("high"));

        assert_eq!(by_key["qmodel_latest"].supported_reasoning_efforts, vec!["none", "low", "high", "xhigh"]);
        assert_eq!(by_key["qmodel_latest"].default_reasoning_effort.as_deref(), Some("high"));

        assert_eq!(by_key["kmodel"].source, "system");
        assert_eq!(by_key["kmodel"].format, "openai");
        assert_eq!(by_key["kmodel"].max_input_tokens, None);
        assert_eq!(by_key["kmodel"].default_context_window, None);
    }

    #[test]
    fn test_parse_pricing_tags_and_promotion_fields() {
        let raw = r#"{
            "chat": [
                {
                    "key": "ultimate",
                    "display_name": "Ultimate",
                    "enable": true,
                    "price_factor": 2.0,
                    "promotion": {
                        "active": false,
                        "badge": {"en": "Off-Peak 80% off", "zh": "错峰2折"},
                        "description": {"en": "Off-Peak 80% off (10 PM-8 AM UTC+8)", "zh": "错峰时段2折优惠（10 PM-8 AM UTC+8）"},
                        "timezone": "Asia/Singapore",
                        "rule_id": "idle_time_model_credit_discount",
                        "discount_factor": 0.2,
                        "before_promotion_price_factor": 2.0,
                        "link_url": {"en": "https://docs.qoder.com/events/offpeakrate", "zh": "https://docs.qoder.com/zh/events/offpeakrate"},
                        "window_start": "22:00",
                        "window_end": "08:00"
                    }
                },
                {
                    "key": "efficient",
                    "display_name": "Efficient",
                    "enable": true,
                    "price_factor": 0.0,
                    "original_price_factor": 0.1,
                    "is_free": true,
                    "tags": ["free", "  "]
                }
            ]
        }"#;

        let catalog = provider::ModelCatalog::from(serde_json::from_str::<ListModelReply>(raw).unwrap());
        let by_key: HashMap<&str, &provider::Model> = catalog.groups["chat"].iter().map(|m| (m.key.as_str(), m)).collect();

        let ult = by_key["ultimate"];
        assert_eq!(ult.price_factor, Some(2.0));
        assert!(!ult.is_free);
        let promo = ult.promotion.as_ref().unwrap();
        assert!(!promo.active);
        assert_eq!(promo.rule_id.as_deref(), Some("idle_time_model_credit_discount"));
        assert_eq!(promo.discount_factor, Some(0.2));
        assert_eq!(promo.before_promotion_price_factor, Some(2.0));
        assert_eq!(promo.timezone.as_deref(), Some("Asia/Singapore"));
        assert_eq!(promo.window_start.as_deref(), Some("22:00"));
        assert_eq!(promo.window_end.as_deref(), Some("08:00"));
        assert_eq!(promo.badge_text(), Some("错峰2折"));
        assert_eq!(promo.description_text(), Some("错峰时段2折优惠（10 PM-8 AM UTC+8）"));
        assert_eq!(promo.link_url.as_ref().and_then(|l| l.get("en")), Some("https://docs.qoder.com/events/offpeakrate"));

        let eff = by_key["efficient"];
        assert!(eff.is_free);
        assert_eq!(eff.price_factor, Some(0.0));
        assert_eq!(eff.original_price_factor, Some(0.1));
        assert_eq!(eff.tags, vec!["free"]);
        assert!(eff.promotion.is_none());
    }
}
