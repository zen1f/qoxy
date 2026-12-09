//! 设备令牌值对象（[`DeviceToken`]）与上游令牌响应载荷（[`DeviceTokenPayload`]）

use serde::{Deserialize, Deserializer};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::Error;

const UNIX_MILLIS_THRESHOLD: i64 = 10_000_000_000;

/// 已校验的设备令牌值对象（保证 `token` 非空、`refresh_token` 不含空串、过期时间为 Unix 秒）
#[derive(Clone, PartialEq, Eq)]
pub(super) struct DeviceToken {
    token: String,
    refresh_token: Option<String>,

    expires_at: Option<i64>,
    refresh_token_expires_at: Option<i64>,
}

/// 上游令牌接口共用响应载荷（供 `/api/v1/deviceToken/poll` 与 `/api/v1/deviceToken/refresh` 嵌入）
///
/// 上游可能同时返回 `token` 与 `access_token`，保留独立字段按优先级收口，避免 `serde(alias)` 触发 `duplicate field`。
#[derive(Deserialize)]
pub(super) struct DeviceTokenPayload {
    token: Option<String>,
    access_token: Option<String>,
    device_token: Option<String>,
    refresh_token: Option<String>,

    #[serde(default, deserialize_with = "deserialize_optional_timestamp_unix")]
    expires_at: Option<i64>,
    expires_in: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_optional_timestamp_unix")]
    refresh_token_expires_at: Option<i64>,
    refresh_token_expires_in: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawTimestamp {
    Int(i64),
    Str(String),
    Other(serde::de::IgnoredAny),
}

impl DeviceToken {
    pub(super) fn new(token: String, refresh_token: Option<String>, expires_at: Option<i64>, refresh_token_expires_at: Option<i64>) -> Result<Self, Error> {
        if token.is_empty() {
            return Err(Error::InvalidResponse("device token must not be empty".to_string()));
        }

        Ok(Self {
            token,
            expires_at,
            refresh_token_expires_at,
            refresh_token: refresh_token.filter(|s| !s.is_empty()),
        })
    }

    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    pub(super) const fn expires_at(&self) -> Option<i64> {
        self.expires_at
    }

    pub(super) const fn refresh_token_expires_at(&self) -> Option<i64> {
        self.refresh_token_expires_at
    }
}

impl DeviceTokenPayload {
    /// 提取并校验设备令牌；三个令牌字段均为空时返回 `None`
    pub(super) fn into_token(self, now_unix: i64) -> Option<DeviceToken> {
        let token = [self.device_token, self.token, self.access_token].into_iter().flatten().find(|s| !s.is_empty())?;
        let expires_at = self.expires_at.or_else(|| self.expires_in.map(|secs| now_unix.saturating_add(secs)));
        let refresh_token_expires_at = self.refresh_token_expires_at.or_else(|| self.refresh_token_expires_in.map(|secs| now_unix.saturating_add(secs)));

        DeviceToken::new(token, self.refresh_token, expires_at, refresh_token_expires_at).ok()
    }
}

fn deserialize_optional_timestamp_unix<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let s = match Option::<RawTimestamp>::deserialize(deserializer)? {
        None | Some(RawTimestamp::Other(_)) => return Ok(None),
        Some(RawTimestamp::Int(n)) => return Ok(Some(normalize_epoch_secs(n))),
        Some(RawTimestamp::Str(s)) => s,
    };

    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    if let Ok(dt) = OffsetDateTime::parse(trimmed, &Rfc3339) {
        return Ok(Some(dt.unix_timestamp()));
    }

    Ok(trimmed.parse::<i64>().ok().map(normalize_epoch_secs))
}

const fn normalize_epoch_secs(raw: i64) -> i64 {
    if raw > UNIX_MILLIS_THRESHOLD { raw / 1000 } else { raw }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_device_token_rejects_empty_and_normalizes_refresh_token() {
        assert!(DeviceToken::new(String::new(), None, None, None).is_err());

        let token = DeviceToken::new("dt-1".to_string(), Some(String::new()), Some(1_800_000_000), None).unwrap();
        assert_eq!(token.token(), "dt-1");
        assert_eq!(token.refresh_token(), None);
        assert_eq!(token.expires_at(), Some(1_800_000_000));
        assert_eq!(token.refresh_token_expires_at(), None);
    }

    #[test]
    fn test_payload_resolves_priority_and_coexisting_token_fields() {
        let both: DeviceTokenPayload = serde_json::from_str(r#"{"token":"from-token","access_token":"from-access","refresh_token":"rt-1"}"#).unwrap();
        let resolved = both.into_token(1_000).unwrap();
        assert_eq!(resolved.token(), "from-token");
        assert_eq!(resolved.refresh_token(), Some("rt-1"));

        let dt_wins: DeviceTokenPayload = serde_json::from_str(r#"{"device_token":"from-dt","token":"from-token","access_token":"from-access"}"#).unwrap();
        assert_eq!(dt_wins.into_token(1_000).unwrap().token(), "from-dt");

        let empty_first: DeviceTokenPayload = serde_json::from_str(r#"{"device_token":"","token":"","access_token":"from-access"}"#).unwrap();
        assert_eq!(empty_first.into_token(1_000).unwrap().token(), "from-access");

        let none: DeviceTokenPayload = serde_json::from_str(r#"{"device_token":"","refresh_token":"rt-only"}"#).unwrap();
        assert!(none.into_token(1_000).is_none());
    }

    #[test]
    fn test_payload_parses_rfc3339_millis_secs_relative_and_invalid_timestamps() {
        let rfc3339: DeviceTokenPayload =
            serde_json::from_str(r#"{"token":"dt","expires_at":"2026-12-25T07:00:00Z","refresh_token_expires_at":1798182000000}"#).unwrap();
        let resolved = rfc3339.into_token(1_000).unwrap();
        assert_eq!(resolved.expires_at(), Some(1_798_182_000));
        assert_eq!(resolved.refresh_token_expires_at(), Some(1_798_182_000));

        let relative: DeviceTokenPayload = serde_json::from_str(r#"{"token":"dt","expires_in":3600,"refresh_token_expires_in":7200}"#).unwrap();
        let resolved = relative.into_token(1_000).unwrap();
        assert_eq!(resolved.expires_at(), Some(4_600));
        assert_eq!(resolved.refresh_token_expires_at(), Some(8_200));

        let tolerant: DeviceTokenPayload = serde_json::from_str(r#"{"token":"dt","expires_at":"","refresh_token_expires_at":{"unexpected":true}}"#).unwrap();
        let resolved = tolerant.into_token(1_000).unwrap();
        assert_eq!(resolved.expires_at(), None);
        assert_eq!(resolved.refresh_token_expires_at(), None);
    }
}
