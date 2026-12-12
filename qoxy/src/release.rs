//! 发布版本检查模块：通过 GitHub Releases `latest` 重定向检测新版本并返回 Release 页面链接

#![allow(clippy::module_name_repetitions)]

use std::time::Duration;

use semver::Version;
use thiserror::Error;
use wreq::header::LOCATION;
use wreq::redirect::Policy;

/// 官方 GitHub Releases 最新版本重定向入口（不走 REST API，免 60 次/小时限流）
pub const OFFICIAL_LATEST_RELEASE_URL: &str = "https://github.com/zen1f/qoxy/releases/latest";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const USER_AGENT: &str = concat!("qoxy/", env!("CARGO_PKG_VERSION"));
const TAG_PATH_SEGMENT: &str = "/releases/tag/";

/// 发布版本检查错误值对象
#[derive(Debug, Error)]
pub enum ReleaseError {
    #[error("构建 HTTP 客户端失败: {0}")]
    BuildHttpClient(String),

    #[error("请求最新版本失败 ({url}): {message}")]
    HttpRequest { url: String, message: String },

    #[error("发布源返回异常状态码 {status} ({url})")]
    UnexpectedStatus { url: String, status: u16 },

    #[error("重定向响应缺少有效的 Location 头 ({0})")]
    InvalidLocation(String),

    #[error("版本号格式无效 ({raw}): {message}")]
    InvalidVersion { raw: String, message: String },
}

/// 检测到可用新版本时的版本与下载页面值对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestRelease {
    pub version: Version,
    pub release_url: String,
}

/// 实体 ReleaseFetcher：通过不跟随重定向的 `HEAD` 请求解析 GitHub 最新正式版 tag 与页面链接
#[derive(Clone)]
pub struct ReleaseFetcher {
    http: wreq::Client,
    latest_url: String,
}

impl ReleaseFetcher {
    /// 使用官方 GitHub Releases 入口构造检查器
    ///
    /// # Errors
    ///
    /// 底层 HTTP 客户端初始化失败时返回错误。
    pub fn official() -> Result<Self, ReleaseError> {
        Self::with_url(OFFICIAL_LATEST_RELEASE_URL)
    }

    /// 使用自定义 `releases/latest` 地址构造检查器
    ///
    /// # Errors
    ///
    /// 底层 HTTP 客户端初始化失败时返回错误。
    pub fn with_url(latest_url: impl Into<String>) -> Result<Self, ReleaseError> {
        let http = wreq::Client::builder()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|err| ReleaseError::BuildHttpClient(err.to_string()))?;

        let fetcher = Self {
            http,
            latest_url: latest_url.into(),
        };
        Ok(fetcher)
    }

    /// 检查是否存在比 `current_version` 更新的正式版本
    ///
    /// # Errors
    ///
    /// 版本号无效、网络失败、状态码异常或重定向头缺失时返回错误。
    pub async fn check_latest(&self, current_version: &str) -> Result<Option<LatestRelease>, ReleaseError> {
        let current = parse_version(current_version)?;

        let response = self.http.head(&self.latest_url).send().await.map_err(|err| ReleaseError::HttpRequest {
            url: self.latest_url.clone(),
            message: err.to_string(),
        })?;

        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }

        if !status.is_redirection() {
            let status_err = ReleaseError::UnexpectedStatus {
                status: status.as_u16(),
                url: self.latest_url.clone(),
            };
            return Err(status_err);
        }

        let location =
            response.headers().get(LOCATION).and_then(|value| value.to_str().ok()).ok_or_else(|| ReleaseError::InvalidLocation(self.latest_url.clone()))?;

        let release_url = resolve_location_url(&self.latest_url, location);
        let Some(tag) = extract_tag_from_url(&release_url) else {
            return Ok(None);
        };

        let latest = parse_version(tag)?;
        if latest <= current {
            return Ok(None);
        }

        let release = LatestRelease { release_url, version: latest };
        Ok(Some(release))
    }
}

impl std::fmt::Debug for ReleaseFetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseFetcher").field("latest_url", &self.latest_url).finish_non_exhaustive()
    }
}

fn parse_version(raw: &str) -> Result<Version, ReleaseError> {
    let trimmed = raw.trim().trim_start_matches('v');
    Version::parse(trimmed).map_err(|err| ReleaseError::InvalidVersion {
        raw: raw.to_owned(),
        message: err.to_string(),
    })
}

fn resolve_location_url(base_url: &str, location: &str) -> String {
    let trimmed = location.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return trimmed.to_owned();
    }

    let Some((scheme, rest)) = base_url.split_once("://") else {
        return trimmed.to_owned();
    };
    let origin_host = rest.split('/').next().unwrap_or(rest);
    let path = trimmed.trim_start_matches('/');
    format!("{scheme}://{origin_host}/{path}")
}

fn extract_tag_from_url(url: &str) -> Option<&str> {
    let (_, after_tag) = url.split_once(TAG_PATH_SEGMENT)?;
    let tag = after_tag.split(['?', '#', '/']).next().unwrap_or_default().trim();
    if tag.is_empty() { None } else { Some(tag) }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::{HeaderValue, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::head;
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_redirect_server(status: StatusCode, location: Option<&'static str>) -> String {
        let route = head(move || async move {
            let mut resp = status.into_response();
            if let Some(loc) = location {
                resp.headers_mut().insert(LOCATION, HeaderValue::from_static(loc));
            }
            resp
        });
        let app = Router::new().route("/zen1f/qoxy/releases/latest", route);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        format!("http://{addr}/zen1f/qoxy/releases/latest")
    }

    #[tokio::test]
    async fn test_check_latest_parses_absolute_redirect_and_compares_semver() {
        let url = spawn_redirect_server(StatusCode::FOUND, Some("https://github.com/zen1f/qoxy/releases/tag/v2.0.0")).await;
        let fetcher = ReleaseFetcher::with_url(url).unwrap();

        let update = fetcher.check_latest("1.0.1").await.unwrap().unwrap();
        assert_eq!(update.version, Version::new(2, 0, 0));
        assert_eq!(update.release_url, "https://github.com/zen1f/qoxy/releases/tag/v2.0.0");

        assert!(fetcher.check_latest("2.0.0").await.unwrap().is_none());
        assert!(fetcher.check_latest("2.1.0").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_check_latest_resolves_relative_redirect() {
        let url = spawn_redirect_server(StatusCode::FOUND, Some("/zen1f/qoxy/releases/tag/v1.5.0")).await;
        let fetcher = ReleaseFetcher::with_url(&url).unwrap();

        let update = fetcher.check_latest("1.0.1").await.unwrap().unwrap();
        assert_eq!(update.version, Version::new(1, 5, 0));
        assert!(update.release_url.ends_with("/zen1f/qoxy/releases/tag/v1.5.0"));
    }

    #[tokio::test]
    async fn test_check_latest_returns_none_when_repo_has_no_releases() {
        let url_no_tag = spawn_redirect_server(StatusCode::FOUND, Some("https://github.com/zen1f/qoxy/releases")).await;
        let fetcher = ReleaseFetcher::with_url(url_no_tag).unwrap();
        assert!(fetcher.check_latest("1.0.1").await.unwrap().is_none());

        let url_404 = spawn_redirect_server(StatusCode::NOT_FOUND, None).await;
        let fetcher_404 = ReleaseFetcher::with_url(url_404).unwrap();
        assert!(fetcher_404.check_latest("1.0.1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_check_latest_errors_on_server_failure() {
        let url = spawn_redirect_server(StatusCode::INTERNAL_SERVER_ERROR, None).await;
        let fetcher = ReleaseFetcher::with_url(url).unwrap();
        let err = fetcher.check_latest("1.0.1").await.unwrap_err();
        assert!(matches!(err, ReleaseError::UnexpectedStatus { status: 500, .. }));
    }
}
