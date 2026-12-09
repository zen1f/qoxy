//! Qoder 自定义 Base64 + 前后 1/3 字节互换编解码器
//!
//! 1:1 复现上游 `cosy/encrypt.(*encoding)` 与 `qoder_auth_wasm`：
//! - 编码：标准 Base64 字符表映射到自定义 64 字符表（`$` 填充），随后执行前后 1/3 字节互换；
//! - 解码：先执行逆 1/3 互换，再映射回标准 Base64 并解码。

use std::borrow::Cow;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use thiserror::Error;

const FORWARD_TABLE: [u8; 256] = build_forward_table();
const REVERSE_TABLE: [u8; 256] = build_reverse_table();

const STD_ALPHABET: &[u8; 65] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
const QODER_ALPHABET: &[u8; 65] = b"_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!$";

/// Qoder 自定义 Base64 解码错误
#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error("invalid character in qoder base64 payload: 0x{0:02x}")]
    InvalidChar(u8),
    #[error("base64 decode failed: {0}")]
    Base64(#[from] base64::DecodeError),
}

/// 将原始字节编码为 Qoder 自定义 Base64 + 1/3 置换格式
pub(crate) fn encode(plaintext: &[u8]) -> Vec<u8> {
    let std_b64 = STANDARD.encode(plaintext);
    let translated: Vec<u8> = std_b64.bytes().map(|b| FORWARD_TABLE[b as usize]).collect();
    swap_thirds(&translated)
}

/// 将 Qoder 自定义 Base64 字节解码回原始字节
pub(crate) fn decode(encoded: &[u8]) -> Result<Vec<u8>, Error> {
    let unswapped = swap_thirds(encoded);
    let mut std_b64 = Vec::with_capacity(unswapped.len());
    for b in unswapped {
        let mapped = REVERSE_TABLE[b as usize];
        if mapped == 0 {
            return Err(Error::InvalidChar(b));
        }
        std_b64.push(mapped);
    }
    Ok(STANDARD.decode(&std_b64)?)
}

/// 响应体兜底解码：先尝试 Qoder 自定义 Base64 解码并按 UTF-8 解析，若已是明文则零拷贝原样返回
pub(crate) fn decode_or_passthrough(raw: &str) -> Cow<'_, str> {
    if raw.is_empty() {
        return Cow::Borrowed(raw);
    }

    if let Ok(decoded) = decode(raw.as_bytes())
        && let Ok(text) = String::from_utf8(decoded)
    {
        return Cow::Owned(text);
    }

    Cow::Borrowed(raw)
}

const fn build_forward_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 65 {
        table[STD_ALPHABET[i] as usize] = QODER_ALPHABET[i];
        i += 1;
    }
    table
}

const fn build_reverse_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 65 {
        table[QODER_ALPHABET[i] as usize] = STD_ALPHABET[i];
        i += 1;
    }
    table
}

// 前后 1/3 字节互换（对称变换：`swap_thirds(swap_thirds(x)) == x`）
fn swap_thirds(buf: &[u8]) -> Vec<u8> {
    let n = buf.len();
    let k = n / 3;
    if k == 0 {
        return buf.to_vec();
    }
    let mut out = Vec::with_capacity(n);
    out.extend_from_slice(&buf[n - k..]);
    out.extend_from_slice(&buf[k..n - k]);
    out.extend_from_slice(&buf[..k]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_decode_roundtrip() {
        for sample in [b"".as_slice(), b"a", b"ab", b"abc", r#"{"uid":"123","ok":true,"msg":"你好Qoder"}"#.as_bytes()] {
            let encoded = encode(sample);
            let decoded = decode(&encoded).expect("decode should succeed");
            assert_eq!(decoded, sample);
        }
    }

    #[test]
    fn test_decode_rejects_invalid_character() {
        let err = decode(br#"{"plain":"json"}"#).unwrap_err();
        assert!(matches!(err, Error::InvalidChar(_)));
    }

    #[test]
    fn test_decode_or_passthrough_handles_encoded_and_plaintext() {
        let json = r#"{"id":"u-1","name":"alice"}"#;
        let encoded = String::from_utf8(encode(json.as_bytes())).unwrap();
        assert_eq!(decode_or_passthrough(&encoded), json);
        assert_eq!(decode_or_passthrough(json), json);
        assert_eq!(decode_or_passthrough(""), "");
    }
}
