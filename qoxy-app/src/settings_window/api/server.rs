//! 配置窗口父进程侧本地套接字服务端实体（[`Server`]）

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use interprocess::local_socket::prelude::*;

use super::addr::Addr;
use super::message::{Error, FrameChannel, ModelRecord, Request, Response, SettingsRecord};
use super::{ModelCatalogService, SettingsService};
use crate::settings::AppSettings;

/// 实体 Server：监听本地套接字、校验令牌并将请求分发给主进程服务，`Drop` 时停机并回收套接字
pub struct Server {
    addr: Addr,
    worker: Option<JoinHandle<()>>,
    shutdown: Arc<AtomicBool>,
}

impl Server {
    /// 启动本地套接字服务端并在后台线程接受连接
    ///
    /// # Errors
    ///
    /// 绑定本地套接字失败时返回错误。
    pub fn start(settings: Arc<dyn SettingsService>, models: Arc<dyn ModelCatalogService>) -> Result<Self, Error> {
        let addr = Addr::generate();
        let listener = addr.bind()?;
        let shutdown = Arc::new(AtomicBool::new(false));

        let worker_addr = addr.clone();
        let worker_shutdown = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            run_accept_loop(&listener, &worker_addr, settings.as_ref(), models.as_ref(), &worker_shutdown);
        });

        Ok(Self {
            addr,
            shutdown,
            worker: Some(worker),
        })
    }

    pub fn addr(&self) -> &Addr {
        &self.addr
    }

    pub fn stop(&mut self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }

        let _ = self.addr.connect();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_accept_loop(listener: &LocalSocketListener, addr: &Addr, settings: &dyn SettingsService, models: &dyn ModelCatalogService, shutdown: &AtomicBool) {
    loop {
        let Ok(conn) = listener.accept() else {
            return;
        };

        if shutdown.load(Ordering::Acquire) {
            return;
        }

        serve_connection(FrameChannel::new(conn), addr, settings, models, shutdown);
    }
}

fn serve_connection(mut channel: FrameChannel, addr: &Addr, settings: &dyn SettingsService, models: &dyn ModelCatalogService, shutdown: &AtomicBool) {
    let Ok(Some(Request::Authenticate { token })) = channel.recv::<Request>() else {
        return;
    };

    if !addr.verify_token(&token) {
        let err_resp = Response::Error {
            message: "通信认证失败".to_owned(),
        };
        let _ = channel.send(&err_resp);
        return;
    }

    if channel.send(&Response::Authenticated).is_err() {
        return;
    }

    while !shutdown.load(Ordering::Acquire) {
        let Ok(Some(request)) = channel.recv::<Request>() else {
            return;
        };

        let response = dispatch(request, settings, models);
        if channel.send(&response).is_err() {
            return;
        }
    }
}

fn dispatch(request: Request, settings: &dyn SettingsService, models: &dyn ModelCatalogService) -> Response {
    match request {
        Request::Authenticate { .. } => Response::Error {
            message: "重复认证".to_owned(),
        },
        Request::LoadSettings => Response::Settings {
            settings: SettingsRecord::from(settings.load()),
        },
        Request::SaveSettings { settings: incoming } => match settings.save(AppSettings::from(incoming)) {
            Ok(()) => Response::Accepted,
            Err(err) => Response::Error { message: err.to_string() },
        },
        Request::OpenConfigFile => match settings.open_config_file() {
            Ok(()) => Response::Accepted,
            Err(err) => Response::Error { message: err.to_string() },
        },
        Request::ListModels => match models.list_models() {
            Ok(list) => Response::Models {
                models: list.into_iter().map(ModelRecord::from).collect(),
            },
            Err(err) => Response::Error { message: err.to_string() },
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::{Result, anyhow};

    use super::super::{Client, Model, ModelPromotion};
    use super::*;

    struct StubSettings {
        saved: Mutex<Option<AppSettings>>,
        opened: AtomicBool,
    }

    struct StubModels {
        result: fn() -> Result<Vec<Model>>,
    }

    impl SettingsService for StubSettings {
        fn load(&self) -> AppSettings {
            self.saved.lock().unwrap().clone().unwrap_or_default()
        }

        fn save(&self, updated: AppSettings) -> Result<()> {
            *self.saved.lock().unwrap() = Some(updated);
            Ok(())
        }

        fn open_config_file(&self) -> Result<()> {
            self.opened.store(true, Ordering::Release);
            Ok(())
        }
    }

    impl ModelCatalogService for StubModels {
        fn list_models(&self) -> Result<Vec<Model>> {
            (self.result)()
        }
    }

    #[test]
    fn test_local_socket_roundtrip_and_unauthorized_rejection() {
        let stub_settings = Arc::new(StubSettings {
            saved: Mutex::new(None),
            opened: AtomicBool::new(false),
        });
        let stub_models = Arc::new(StubModels {
            result: || {
                Ok(vec![Model {
                    key: "ultimate".to_owned(),
                    display_name: "Ultimate".to_owned(),
                    price_factor: Some(2.0),
                    promotion: Some(ModelPromotion {
                        active: false,
                        badge: Some("错峰2折".to_owned()),
                        window_start: Some("22:00".to_owned()),
                        window_end: Some("08:00".to_owned()),
                        discount_factor: Some(0.2),
                        before_price_factor: Some(2.0),
                        description: Some("错峰时段2折优惠（10 PM-8 AM UTC+8）".to_owned()),
                    }),
                    ..Model::default()
                }])
            },
        });

        let mut server = Server::start(Arc::clone(&stub_settings) as Arc<dyn SettingsService>, stub_models as Arc<dyn ModelCatalogService>).unwrap();

        let encoded = server.addr().encode();
        let bad_encoded = encoded.replace(server.addr().token(), "00000000000000000000000000000000");
        let bad_addr = Addr::parse(&bad_encoded).unwrap();
        assert!(matches!(Client::connect(&bad_addr), Err(Error::Unauthorized)));

        let parsed_addr = Addr::parse(&encoded).unwrap();
        let client = Client::connect(&parsed_addr).unwrap();

        let mut updated = client.load();
        updated.addr = "127.0.0.1:9090".to_owned();
        client.save(updated).unwrap();
        assert_eq!(client.load().addr, "127.0.0.1:9090");

        client.open_config_file().unwrap();
        assert!(stub_settings.opened.load(Ordering::Acquire));

        let models = client.list_models().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].key, "ultimate");
        assert_eq!(models[0].price_factor, Some(2.0));
        assert_eq!(models[0].promotion.as_ref().and_then(|p| p.badge.as_deref()), Some("错峰2折"));
        assert_eq!(models[0].display_name, "Ultimate");

        drop(client);
        server.stop();
    }

    #[test]
    fn test_local_socket_propagates_remote_error() {
        let stub_settings = Arc::new(StubSettings {
            saved: Mutex::new(None),
            opened: AtomicBool::new(false),
        });
        let stub_models = Arc::new(StubModels {
            result: || Err(anyhow!("upstream unavailable")),
        });

        let mut server = Server::start(stub_settings, stub_models).unwrap();
        let client = Client::connect(server.addr()).unwrap();

        let err = client.list_models().unwrap_err();
        assert!(err.to_string().contains("upstream unavailable"));

        drop(client);
        server.stop();
    }
}
