//! 基于本地文件的 `0600` 原子 JSON 凭证存储实现（实现 [`CredentialStore`]）

use std::path::PathBuf;

use async_trait::async_trait;
use uuid::Uuid;

use super::credentials::Credentials;
use super::session::CredentialStore;
use crate::Error;

/// 本地 `0600` 原子 JSON 凭证文件存储
///
/// 所有文件 I/O 均通过 `tokio::task::spawn_blocking` 执行，不阻塞异步工作线程。
#[derive(Debug, Clone)]
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// 以指定凭证文件路径构造文件存储
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn load_sync(&self) -> Result<Option<Credentials>, Error> {
        let content = match std::fs::read_to_string(&self.path) {
            Ok(content) => content,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(Error::Storage(format!("read credentials from {}: {err}", self.path.display()))),
        };
        let creds = serde_json::from_str(&content).map_err(|err| Error::Storage(format!("parse credentials from {}: {err}", self.path.display())))?;
        Ok(Some(creds))
    }

    fn remove_sync(&self) -> Result<bool, Error> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(Error::Storage(format!("remove credentials at {}: {err}", self.path.display()))),
        }
    }

    fn write_atomic_owner_only(&self, bytes: &[u8]) -> Result<(), Error> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| Error::Storage(format!("create directory {}: {err}", parent.display())))?;
        }

        let tmp_name = format!(".{}.{}.tmp", self.path.file_name().and_then(|n| n.to_str()).unwrap_or("qoxy"), Uuid::new_v4().simple());
        let tmp_path = self.path.with_file_name(tmp_name);

        let write_res = (|| -> std::io::Result<()> {
            std::fs::write(&tmp_path, bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&tmp_path, &self.path)?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(Error::Storage(format!("save credentials to {}: {err}", self.path.display())));
        }

        Ok(())
    }
}

#[async_trait]
impl CredentialStore for FileStore {
    async fn load(&self) -> Result<Option<Credentials>, Error> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.load_sync()).await.map_err(|err| Error::Storage(format!("credential load task panicked: {err}")))?
    }

    async fn save(&self, creds: &Credentials) -> Result<(), Error> {
        let this = self.clone();
        let mut json = serde_json::to_string_pretty(creds).map_err(Error::Serialize)?;
        json.push('\n');
        tokio::task::spawn_blocking(move || this.write_atomic_owner_only(json.as_bytes()))
            .await
            .map_err(|err| Error::Storage(format!("credential save task panicked: {err}")))?
    }

    async fn remove(&self) -> Result<bool, Error> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.remove_sync()).await.map_err(|err| Error::Storage(format!("credential remove task panicked: {err}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Region;

    #[tokio::test]
    async fn test_file_store_atomic_save_load_remove_and_0600_permissions() {
        let dir = std::env::temp_dir().join(format!("qoxy-filestore-{}", Uuid::new_v4()));
        let path = dir.join("credentials.json");
        let store = FileStore::new(&path);

        assert!(store.load().await.unwrap().is_none());

        let creds: Credentials = serde_json::from_str(
            r#"{
                "region": "intl",
                "device_token": "dt-initial",
                "refresh_token": "rt-initial",
                "expires_at": 2000000000,
                "uid": "uid-42",
                "data_policy_agreed": true
            }"#,
        )
        .unwrap();

        store.save(&creds).await.expect("save should succeed");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "credentials.json must have 0600 permissions");
        }

        let loaded = store.load().await.unwrap().expect("credentials should exist");
        assert_eq!(loaded.region(), Region::Intl);
        assert_eq!(loaded.device_token(), "dt-initial");

        assert!(store.remove().await.unwrap());
        assert!(!store.remove().await.unwrap());
        assert!(store.load().await.unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
