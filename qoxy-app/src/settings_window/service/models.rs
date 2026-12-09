//! 模型目录服务实体（[`ModelCatalog`]）：复用 `qoxy_core::ModelService` 拉取上游模型列表

use std::sync::Arc;

use anyhow::Result;
use tokio::runtime::Handle;

use crate::settings_window::api::{Model, ModelCatalogService, ModelPromotion};

/// 模型目录服务实体：复用唯一 `ModelService` 的缓存
pub struct ModelCatalog {
    rt: Handle,
    models: Arc<dyn qoxy_core::ModelService>,
}

impl ModelCatalog {
    pub fn new(rt: Handle, models: Arc<dyn qoxy_core::ModelService>) -> Self {
        Self { rt, models }
    }
}

impl ModelCatalogService for ModelCatalog {
    fn list_models(&self) -> Result<Vec<Model>> {
        let entries = self.rt.block_on(self.models.list())?;
        Ok(entries.into_iter().map(Model::from).collect())
    }
}

impl From<qoxy_core::Model> for Model {
    fn from(model: qoxy_core::Model) -> Self {
        let promotion = model.promotion.map(ModelPromotion::from);
        let display_name = if model.display_name.is_empty() {
            model.key.clone()
        } else {
            model.display_name
        };
        Self {
            promotion,
            display_name,
            key: model.key,
            is_free: model.is_free,
            price_factor: model.price_factor,
            original_price_factor: model.original_price_factor,
        }
    }
}

impl From<qoxy_core::ModelPromotion> for ModelPromotion {
    fn from(promo: qoxy_core::ModelPromotion) -> Self {
        let badge = promo.badge_text().map(str::to_owned);
        let description = promo.description_text().map(str::to_owned);
        Self {
            badge,
            description,
            active: promo.active,
            window_end: promo.window_end,
            window_start: promo.window_start,
            discount_factor: promo.discount_factor,
            before_price_factor: promo.before_promotion_price_factor,
        }
    }
}
