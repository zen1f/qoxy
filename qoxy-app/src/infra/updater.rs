//! 桌面端版本检查出站适配器：封装 `qoxy::release::ReleaseFetcher` 实现 `ReleaseChecker`

use anyhow::{Context, Result};
use async_trait::async_trait;
use qoxy::release::{LatestRelease, ReleaseFetcher};

use crate::menu::controller::{ReleaseCandidate, ReleaseChecker};

/// 基于 GitHub Releases 重定向的桌面端版本检查适配器
pub struct GitHubReleaseChecker {
    current_version: String,
}

impl GitHubReleaseChecker {
    pub fn official(current_version: impl Into<String>) -> Self {
        Self {
            current_version: current_version.into(),
        }
    }
}

#[async_trait]
impl ReleaseChecker for GitHubReleaseChecker {
    async fn check_latest(&self) -> Result<Option<ReleaseCandidate>> {
        let fetcher = ReleaseFetcher::official().context("初始化版本检查器失败")?;
        let latest = fetcher.check_latest(&self.current_version).await?;
        Ok(latest.map(ReleaseCandidate::from))
    }
}

impl From<LatestRelease> for ReleaseCandidate {
    fn from(latest: LatestRelease) -> Self {
        Self {
            version: latest.version.to_string(),
            release_url: latest.release_url,
        }
    }
}
