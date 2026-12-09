//! 独立配置窗口域：包含界面（[`ui`]）、本地通信接口（[`api`]）、业务服务（[`service`]）与子进程启动器（[`Launcher`]）

pub mod api;
pub mod launcher;
pub mod service;
pub mod ui;

use anyhow::Result;
pub use launcher::Launcher;

use crate::settings::AppSettings;

impl ui::SettingsEditor for api::Client {
    fn load(&self) -> AppSettings {
        api::SettingsService::load(self)
    }

    fn save(&self, updated: AppSettings) -> Result<()> {
        api::SettingsService::save(self, updated)
    }

    fn open_config_file(&self) -> Result<()> {
        api::SettingsService::open_config_file(self)
    }
}

impl ui::ModelCatalog for api::Client {
    fn list_models(&self) -> Result<Vec<ui::Model>> {
        let models = api::ModelCatalogService::list_models(self)?;
        Ok(models.into_iter().map(ui::Model::from).collect())
    }
}

impl From<api::Model> for ui::Model {
    fn from(model: api::Model) -> Self {
        let promotion = model.promotion.map(ui::ModelPromotion::from);
        Self {
            promotion,
            key: model.key,
            display_name: model.display_name,
            is_free: model.is_free,
            price_factor: model.price_factor,
            original_price_factor: model.original_price_factor,
        }
    }
}

impl From<api::ModelPromotion> for ui::ModelPromotion {
    fn from(promo: api::ModelPromotion) -> Self {
        Self {
            active: promo.active,
            badge: promo.badge,
            window_end: promo.window_end,
            description: promo.description,
            window_start: promo.window_start,
            discount_factor: promo.discount_factor,
            before_price_factor: promo.before_price_factor,
        }
    }
}
