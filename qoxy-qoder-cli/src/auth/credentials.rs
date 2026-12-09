//! 账号凭证值对象（[`Credentials`]）与 Cosy 加密材料派生
//!
//! 1:1 复现 CLI `qoder_auth_wasm` `generate_runtime_auth_fields`：
//! 1. 构造 5 字段 JSON（`organization_id`、`organization_tags` 为空时省略）；
//! 2. 生成 16 字节随机 ASCII 临时密钥 `temp_key = uuid_v4_simple[..16]`；
//! 3. 内置 1024-bit PKIX RSA 公钥 `RSA-PKCS1v15` 加密 `temp_key` → Base64 → `Cosy-Key`；
//! 4. `AES-128-CBC(key=temp_key, iv=temp_key, PKCS7)` 加密 JSON → Base64 → `encrypt_user_info`。

use std::sync::OnceLock;
use std::time::Duration;

use aes::Aes128;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, PublicKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use super::token::DeviceToken;
use crate::{Error, Region};

// 内置 1024-bit PKIX RSA 公钥（与 Qoder CLI WASM / Desktop 100% 一致）
const RSA_PUBKEY_PEM: &str = "\
-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDA8iMH5c02LilrsERw9t6Pv5Nc
4k6Pz1EaDicBMpdpxKduSZu5OANqUq8er4GM95omAGIOPOh+Nx0spthYA2BqGz+l
6HRkPJ7S236FZz73In/KVuLnwI8JJ2CbuJap8kvheCCZpmAWpb/cPx/3Vr/J6I17
XcW+ML9FoCI6AOvOzwIDAQAB
-----END PUBLIC KEY-----";

static PUBLIC_KEY: OnceLock<Result<PublicKey, String>> = OnceLock::new();

type Aes128CbcEnc = cbc::Encryptor<Aes128>;

#[derive(Clone, Serialize, Deserialize)]
struct CredentialsRecord {
    uid: String,
    region: Region,
    #[serde(default)]
    organization_id: Option<String>,
    #[serde(default)]
    organization_tags: Vec<String>,
    #[serde(default = "default_true")]
    data_policy_agreed: bool,

    #[serde(default)]
    expires_at: Option<i64>,
    device_token: String,
    refresh_token: String,
    #[serde(default)]
    refresh_token_expires_at: Option<i64>,
}

#[derive(Serialize)]
struct UserInfoPlaintext<'a> {
    uid: &'a str,
    security_oauth_token: &'a str,
    data_policy_agreed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization_tags: Option<&'a [String]>,
}

#[derive(Clone, PartialEq, Eq)]
struct CosyMaterial {
    cosy_key: String,
    encrypted_user_info: String,
}

/// 已认证的 Qoder CLI 账号凭证（不可变不透明句柄）
#[derive(Clone)]
pub struct Credentials {
    record: CredentialsRecord,
    cosy_key: String,
    encrypted_user_info: String,
}

impl Credentials {
    /// 返回凭证归属区域
    pub const fn region(&self) -> Region {
        self.record.region
    }

    /// `refresh_token` 缺失或已到达本地记录的过期时间时返回 `true`
    pub fn is_refresh_token_expired(&self, now_unix: i64) -> bool {
        !self.has_refresh_token() || self.record.refresh_token_expires_at.is_some_and(|exp| now_unix >= exp)
    }

    pub(super) fn new(
        region: Region,
        token: &DeviceToken,
        uid: String,
        organization_id: Option<String>,
        organization_tags: Vec<String>,
        data_policy_agreed: bool,
    ) -> Result<Self, Error> {
        let record = CredentialsRecord {
            uid,
            region,
            organization_id,
            organization_tags,
            data_policy_agreed,
            expires_at: token.expires_at(),
            device_token: token.token().to_string(),
            refresh_token: token.refresh_token().unwrap_or_default().to_string(),
            refresh_token_expires_at: token.refresh_token_expires_at(),
        };
        Self::try_from(record)
    }

    pub(super) fn with_refreshed_token(&self, token: &DeviceToken) -> Result<Self, Error> {
        let mut next = self.record.clone();
        next.device_token = token.token().to_string();
        if let Some(rt) = token.refresh_token() {
            next.refresh_token = rt.to_string();
        }
        if let Some(expires_at) = token.expires_at() {
            next.expires_at = Some(expires_at);
        }
        if let Some(refresh_expires_at) = token.refresh_token_expires_at() {
            next.refresh_token_expires_at = Some(refresh_expires_at);
        }
        Self::try_from(next)
    }

    pub(super) fn with_data_policy_agreed(&self, agreed: bool) -> Result<Self, Error> {
        let mut next = self.record.clone();
        next.data_policy_agreed = agreed;
        Self::try_from(next)
    }

    pub(crate) fn is_expired(&self, now_unix: i64) -> bool {
        self.record.expires_at.is_some_and(|exp| now_unix >= exp)
    }

    pub(crate) fn needs_refresh(&self, now_unix: i64, refresh_before: Duration) -> bool {
        let window = i64::try_from(refresh_before.as_secs()).unwrap_or(i64::MAX);
        self.record.expires_at.is_some_and(|exp| exp.saturating_sub(now_unix) < window)
    }

    pub(crate) fn has_refresh_token(&self) -> bool {
        !self.record.refresh_token.is_empty()
    }

    pub(crate) fn device_token(&self) -> &str {
        &self.record.device_token
    }

    pub(crate) fn refresh_token(&self) -> &str {
        &self.record.refresh_token
    }

    pub(crate) fn uid(&self) -> &str {
        &self.record.uid
    }

    pub(crate) const fn data_policy_agreed(&self) -> bool {
        self.record.data_policy_agreed
    }

    pub(crate) fn cosy_key(&self) -> &str {
        &self.cosy_key
    }

    pub(crate) fn encrypted_user_info(&self) -> &str {
        &self.encrypted_user_info
    }

    pub(crate) fn organization_id(&self) -> Option<&str> {
        self.record.organization_id.as_deref()
    }

    pub(crate) fn organization_tags(&self) -> &[String] {
        &self.record.organization_tags
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("region", &self.record.region)
            .field("uid", &self.record.uid)
            .field("expires_at", &self.record.expires_at)
            .field("refresh_token_expires_at", &self.record.refresh_token_expires_at)
            .field("organization_id", &self.record.organization_id)
            .field("organization_tags", &self.record.organization_tags)
            .field("data_policy_agreed", &self.record.data_policy_agreed)
            .field("device_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl Serialize for Credentials {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.record.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Credentials {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let record = CredentialsRecord::deserialize(deserializer)?;
        Self::try_from(record).map_err(serde::de::Error::custom)
    }
}

impl CosyMaterial {
    fn derive(record: &CredentialsRecord) -> Result<Self, Error> {
        let temp_key_str = Uuid::new_v4().simple().to_string();
        let temp_key = &temp_key_str.as_bytes()[..16];

        let payload = UserInfoPlaintext::from(record);
        let plaintext = serde_json::to_vec(&payload).map_err(|e| Error::Crypto(format!("serialize encrypt_user_info: {e}")))?;

        let rsa_pub = public_key()?;
        let mut rng = rand::rng();
        let rsa_cipher = rsa_pub.encrypt(&mut rng, Pkcs1v15Encrypt, temp_key).map_err(|e| Error::Crypto(format!("RSA encrypt temp_key: {e}")))?;
        let cosy_key = STANDARD.encode(rsa_cipher);

        let mut buf = vec![0u8; plaintext.len() + 16];
        buf[..plaintext.len()].copy_from_slice(&plaintext);
        let cipher = Aes128CbcEnc::new_from_slices(temp_key, temp_key).map_err(|e| Error::Crypto(format!("init AES-128-CBC: {e}")))?;
        let encrypted = cipher.encrypt_padded::<Pkcs7>(&mut buf, plaintext.len()).map_err(|e| Error::Crypto(format!("AES-128-CBC encrypt: {e}")))?;
        let encrypted_user_info = STANDARD.encode(encrypted);

        Ok(Self { cosy_key, encrypted_user_info })
    }
}

impl TryFrom<CredentialsRecord> for Credentials {
    type Error = Error;

    fn try_from(mut record: CredentialsRecord) -> Result<Self, Self::Error> {
        record.organization_id = record.organization_id.filter(|s| !s.is_empty());
        record.organization_tags.retain(|s| !s.is_empty());
        let derived = CosyMaterial::derive(&record)?;
        Ok(Self {
            record,
            cosy_key: derived.cosy_key,
            encrypted_user_info: derived.encrypted_user_info,
        })
    }
}

impl<'a> From<&'a CredentialsRecord> for UserInfoPlaintext<'a> {
    fn from(record: &'a CredentialsRecord) -> Self {
        Self {
            uid: &record.uid,
            security_oauth_token: &record.device_token,
            data_policy_agreed: record.data_policy_agreed,
            organization_id: record.organization_id.as_deref().filter(|s| !s.is_empty()),
            organization_tags: (!record.organization_tags.is_empty()).then_some(record.organization_tags.as_slice()),
        }
    }
}

fn default_true() -> bool {
    true
}

fn public_key() -> Result<&'static PublicKey, Error> {
    let res = PUBLIC_KEY.get_or_init(|| PublicKey::from_public_key_pem(RSA_PUBKEY_PEM).map_err(|e| e.to_string()));
    res.as_ref().map_err(|e| Error::Crypto(format!("parse built-in RSA public key: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_derive_cosy_material_outputs_valid_base64() {
        let record = CredentialsRecord {
            region: Region::Intl,
            device_token: "dt-secret".to_string(),
            refresh_token: String::new(),
            expires_at: None,
            refresh_token_expires_at: None,
            uid: "uid-123".to_string(),
            organization_id: Some("org-1".to_string()),
            organization_tags: vec!["tag-a".to_string()],
            data_policy_agreed: true,
        };
        let derived = CosyMaterial::derive(&record).expect("derive should succeed");

        let rsa_bytes = STANDARD.decode(&derived.cosy_key).expect("valid base64 cosy_key");
        assert_eq!(rsa_bytes.len(), 128, "1024-bit RSA ciphertext must be 128 bytes");

        let aes_bytes = STANDARD.decode(&derived.encrypted_user_info).expect("valid base64 encrypted_user_info");
        assert!(!aes_bytes.is_empty());
        assert_eq!(aes_bytes.len() % 16, 0, "AES-128-CBC output must be a multiple of 16 bytes");
    }

    #[test]
    fn test_credentials_serde_roundtrip_and_redacted_debug() {
        let token = DeviceToken::new("dt-secret-value".to_string(), Some("rt-secret-value".to_string()), Some(2_000_000_000), Some(2_005_000_000)).unwrap();
        let creds = Credentials::new(Region::Intl, &token, "uid-42".to_string(), Some(String::new()), vec![String::new(), "pro".to_string()], true).unwrap();

        let debug_str = format!("{creds:?}");
        assert!(!debug_str.contains("dt-secret-value"));
        assert!(!debug_str.contains("rt-secret-value"));
        assert!(debug_str.contains("[REDACTED]"));

        let json = serde_json::to_string(&creds).unwrap();
        assert!(!json.contains("cosy_key"));
        assert!(!json.contains("encrypt_user_info"));

        let restored: Credentials = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.region(), Region::Intl);
        assert_eq!(restored.device_token(), "dt-secret-value");
        assert_eq!(restored.refresh_token(), "rt-secret-value");
        assert_eq!(restored.uid(), "uid-42");
        assert_eq!(restored.organization_id(), None);
        assert_eq!(restored.organization_tags(), &["pro".to_string()]);
    }

    #[test]
    fn test_credentials_expiry_and_refresh_recomputes_crypto_and_preserves_missing_fields() {
        let initial_token = DeviceToken::new("dt-old".to_string(), Some("rt-old".to_string()), Some(1_000), Some(9_000)).unwrap();
        let creds = Credentials::new(Region::Cn, &initial_token, "uid-1".to_string(), None, vec![], true).unwrap();

        assert!(!creds.is_expired(999));
        assert!(creds.is_expired(1_000));
        assert!(creds.needs_refresh(701, Duration::from_secs(300)));
        assert!(!creds.needs_refresh(700, Duration::from_secs(300)));

        let refreshed_token = DeviceToken::new("dt-new".to_string(), None, Some(5_000), None).unwrap();
        let updated = creds.with_refreshed_token(&refreshed_token).unwrap();
        assert_eq!(updated.device_token(), "dt-new");
        assert_eq!(updated.refresh_token(), "rt-old");
        assert!(!updated.is_expired(4_999));
        assert!(updated.is_expired(5_000));
        assert_eq!(updated.record.refresh_token_expires_at, Some(9_000));
        assert_ne!(updated.cosy_key(), creds.cosy_key());

        let policy_updated = updated.with_data_policy_agreed(false).unwrap();
        assert!(!policy_updated.data_policy_agreed());
        assert_ne!(policy_updated.cosy_key(), updated.cosy_key());
    }

    #[test]
    fn test_is_refresh_token_expired_checks_missing_and_timestamp() {
        let missing_rt = DeviceToken::new("dt-1".to_string(), None, Some(5_000), Some(9_000)).unwrap();
        let creds_missing = Credentials::new(Region::Intl, &missing_rt, "uid-1".to_string(), None, vec![], true).unwrap();
        assert!(creds_missing.is_refresh_token_expired(1_000));

        let with_exp = DeviceToken::new("dt-1".to_string(), Some("rt-1".to_string()), Some(5_000), Some(9_000)).unwrap();
        let creds_exp = Credentials::new(Region::Intl, &with_exp, "uid-1".to_string(), None, vec![], true).unwrap();
        assert!(!creds_exp.is_refresh_token_expired(8_999));
        assert!(creds_exp.is_refresh_token_expired(9_000));
        assert!(creds_exp.is_refresh_token_expired(9_001));

        let no_exp = DeviceToken::new("dt-1".to_string(), Some("rt-1".to_string()), Some(5_000), None).unwrap();
        let creds_no_exp = Credentials::new(Region::Cn, &no_exp, "uid-1".to_string(), None, vec![], true).unwrap();
        assert!(!creds_no_exp.is_refresh_token_expired(9_999_999_999));
    }
}
