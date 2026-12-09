//! 运行期共享模型目录（[`ModelCatalog`]）、模型元信息（[`Model`]）、活动信息（[`ModelPromotion`]）与提供者契约（[`ModelProvider`]）

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use serde::Serialize;

use crate::ProviderError;

/// 值对象 LocalizedText：多语言文案映射（如 `{"en": "...", "zh": "..."}`）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LocalizedText {
    locales: BTreeMap<String, String>,
}

/// 值对象 ModelPromotion：上游模型促销/错峰活动信息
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

    /// 活动时段所属时区（如 `Asia/Singapore`）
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

/// 单个模型的完整元信息
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Model {
    /// 模型唯一标识
    pub key: String,
    /// 协议格式（如 `openai`）
    pub format: String,
    /// 模型来源（如 `system`）
    pub source: String,
    /// 模型展示名
    pub display_name: String,

    /// 是否支持视觉多模态
    pub is_vl: bool,
    /// 是否启用
    pub enable: bool,
    /// 是否免费模型
    pub is_free: bool,
    /// 是否支持思考推理
    pub is_reasoning: bool,

    /// 当前计费倍率（如 `2.0`、`0.3`、`0.0`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_factor: Option<f64>,
    /// 优惠前原计费倍率
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_price_factor: Option<f64>,

    /// 模型标签列表（如 `["free"]`、`["new"]`）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// 模型活动信息
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promotion: Option<ModelPromotion>,

    /// 最大输入 token 数
    pub max_input_tokens: Option<u32>,
    /// 默认上下文窗口 token 数
    pub default_context_window: Option<u32>,
    /// 默认思考档位
    pub default_reasoning_effort: Option<String>,
    /// 支持的思考档位列表（按强度升序）
    pub supported_reasoning_efforts: Vec<String>,
}

/// 按场景分组的模型目录
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ModelCatalog {
    /// 按分组名称索引的模型列表
    pub groups: HashMap<String, Vec<Model>>,
}

/// 运行期模型目录提供者契约
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// 拉取上游完整分组模型目录
    async fn list_models(&self) -> Result<ModelCatalog, ProviderError>;
}

impl ModelPromotion {
    /// 返回优先展示语言的活动角标文案
    pub fn badge_text(&self) -> Option<&str> {
        self.badge.as_ref().and_then(LocalizedText::preferred)
    }

    /// 返回优先展示语言的活动说明文案
    pub fn description_text(&self) -> Option<&str> {
        self.description.as_ref().and_then(LocalizedText::preferred)
    }
}

impl LocalizedText {
    /// 构造多语言文案映射，自动剔除空白键或空白值
    pub fn new(locales: BTreeMap<String, String>) -> Self {
        let locales = locales
            .into_iter()
            .filter_map(|(k, v)| {
                let key = k.trim();
                let val = v.trim();
                (!key.is_empty() && !val.is_empty()).then(|| (key.to_owned(), val.to_owned()))
            })
            .collect();
        Self { locales }
    }

    /// 是否不包含任何非空文案
    pub fn is_empty(&self) -> bool {
        self.locales.is_empty()
    }

    /// 按语言键精确读取文案
    pub fn get(&self, locale: &str) -> Option<&str> {
        self.locales.get(locale).map(String::as_str).filter(|s| !s.is_empty())
    }

    /// 优先返回 `"zh"`，次选 `"en"`，再退回首个非空文案
    pub fn preferred(&self) -> Option<&str> {
        if let Some(zh) = self.get("zh") {
            return Some(zh);
        }

        if let Some(en) = self.get("en") {
            return Some(en);
        }

        self.locales.values().map(String::as_str).find(|s| !s.is_empty())
    }

    /// 返回底层语言映射只读引用
    pub const fn locales(&self) -> &BTreeMap<String, String> {
        &self.locales
    }

    /// 消费自身并返回底层语言映射
    pub fn into_locales(self) -> BTreeMap<String, String> {
        self.locales
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_localized_text_preferred_order_and_filtering() {
        let text = LocalizedText::new(BTreeMap::from([
            ("en".to_owned(), "Off-Peak 80% off".to_owned()),
            ("zh".to_owned(), "错峰2折".to_owned()),
            ("ja".to_owned(), "   ".to_owned()),
        ]));
        assert_eq!(text.preferred(), Some("错峰2折"));
        assert_eq!(text.get("en"), Some("Off-Peak 80% off"));
        assert_eq!(text.get("ja"), None);

        let en_only = LocalizedText::new(BTreeMap::from([("en".to_owned(), "Promo".to_owned())]));
        assert_eq!(en_only.preferred(), Some("Promo"));

        let empty = LocalizedText::new(BTreeMap::from([("zh".to_owned(), "  ".to_owned())]));
        assert!(empty.is_empty());
        assert_eq!(empty.preferred(), None);
    }
}
