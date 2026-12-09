//! 配置服务实体（[`ConfigService`]）：委托 [`SettingsStore`] 读写配置，触发保存回调并打开配置文件

use std::sync::Arc;

use anyhow::Result;

use crate::settings::AppSettings;
use crate::settings_window::api::SettingsService;
use crate::{FileOpener, SettingsStore};

/// 配置落盘后的通知观察者端口（由主进程注入，用于更新共享配置并按需重启代理）
pub trait SettingsSavedObserver: Send + Sync {
    fn on_settings_saved(&self, settings: AppSettings);
}

/// 配置服务实体：编排配置读写、落盘后观察者通知与打开配置文件
pub struct ConfigService {
    store: Arc<dyn SettingsStore>,
    opener: Arc<dyn FileOpener>,
    observer: Option<Arc<dyn SettingsSavedObserver>>,
}

impl ConfigService {
    /// 使用配置存储端口与文件打开端口构造服务
    pub fn new(store: Arc<dyn SettingsStore>, opener: Arc<dyn FileOpener>) -> Self {
        Self { store, opener, observer: None }
    }

    /// 注入保存完成后的观察者回调
    pub fn with_saved_observer(mut self, observer: Arc<dyn SettingsSavedObserver>) -> Self {
        self.observer = Some(observer);
        self
    }
}

impl SettingsService for ConfigService {
    fn load(&self) -> AppSettings {
        self.store.load_or_init().unwrap_or_default()
    }

    fn save(&self, updated: AppSettings) -> Result<()> {
        self.store.save(&updated)?;
        if let Some(observer) = &self.observer {
            observer.on_settings_saved(updated);
        }
        Ok(())
    }

    fn open_config_file(&self) -> Result<()> {
        self.opener.open_path(self.store.path())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::*;

    struct FakeStore {
        path: PathBuf,
        current: Mutex<AppSettings>,
    }

    struct FakeOpener {
        opened: Mutex<Vec<PathBuf>>,
    }

    struct FakeObserver {
        saved: Mutex<Vec<AppSettings>>,
    }

    impl SettingsStore for FakeStore {
        fn load_or_init(&self) -> Result<AppSettings> {
            Ok(self.current.lock().unwrap().clone())
        }

        fn save(&self, settings: &AppSettings) -> Result<()> {
            *self.current.lock().unwrap() = settings.clone();
            Ok(())
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl FileOpener for FakeOpener {
        fn open_path(&self, path: &Path) -> Result<()> {
            self.opened.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
    }

    impl SettingsSavedObserver for FakeObserver {
        fn on_settings_saved(&self, settings: AppSettings) {
            self.saved.lock().unwrap().push(settings);
        }
    }

    #[test]
    fn test_config_service_delegates_store_observer_and_opener() {
        let path = PathBuf::from("fake-config.yaml");
        let store = Arc::new(FakeStore {
            path: path.clone(),
            current: Mutex::new(AppSettings::default()),
        });
        let opener = Arc::new(FakeOpener {
            opened: Mutex::new(Vec::new()),
        });
        let observer = Arc::new(FakeObserver { saved: Mutex::new(Vec::new()) });
        let service = ConfigService::new(Arc::clone(&store) as Arc<dyn SettingsStore>, Arc::clone(&opener) as Arc<dyn FileOpener>)
            .with_saved_observer(Arc::clone(&observer) as Arc<dyn SettingsSavedObserver>);

        let mut updated = SettingsService::load(&service);
        updated.addr = "127.0.0.1:9090".to_owned();
        updated.debug_enabled = true;
        SettingsService::save(&service, updated.clone()).unwrap();

        assert_eq!(SettingsService::load(&service), updated);
        assert_eq!(observer.saved.lock().unwrap().as_slice(), &[updated]);

        SettingsService::open_config_file(&service).unwrap();
        assert_eq!(opener.opened.lock().unwrap().as_slice(), &[path]);
    }
}
