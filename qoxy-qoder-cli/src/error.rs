//! `qoxy-qoder-cli` 统一错误定义及向 `qoxy_provider::ProviderError` 的映射

use qoxy_provider::ProviderError;

/// Qoder CLI 协议、认证、传输与存储错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to build HTTP client: {}", format_error_chain(.0.as_ref()))]
    BuildClient(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("HTTP request failed: {}", format_error_chain(.0.as_ref()))]
    Request(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("invalid header name `{name}`: {source}")]
    InvalidHeaderName {
        name: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("invalid header value for `{name}`: {source}")]
    InvalidHeaderValue {
        name: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("JSON serialization failed: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("JSON deserialization failed: {0}")]
    Deserialize(#[source] serde_json::Error),
    #[error("upstream HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("not authenticated")]
    NotAuthenticated,
    #[error("refresh token is invalid or revoked: {detail}")]
    InvalidGrant { detail: String },
    #[error("login timed out after {attempts} poll attempts")]
    LoginTimeout { attempts: usize },
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("invalid upstream response: {0}")]
    InvalidResponse(String),
}

impl From<Error> for ProviderError {
    fn from(err: Error) -> Self {
        match err {
            Error::NotAuthenticated => Self::Unauthenticated,
            Error::InvalidGrant { detail } => Self::InvalidGrant { detail },
            Error::LoginTimeout { .. } => Self::LoginTimeout,
            Error::Storage(msg) => Self::Storage(msg),
            Error::HttpStatus { body, status } => Self::HttpStatus { body, status },
            Error::BuildClient(e) | Error::Request(e) => Self::Transport(format_error_chain(e.as_ref())),
            Error::InvalidResponse(msg) => Self::InvalidResponse(msg),
            Error::Deserialize(e) => Self::InvalidResponse(e.to_string()),
            other => Self::Protocol(other.to_string()),
        }
    }
}

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut current = err.source();
    while let Some(source) = current {
        let detail = source.to_string();
        if !detail.is_empty() && !out.ends_with(&detail) {
            out.push_str(": ");
            out.push_str(&detail);
        }
        current = source.source();
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use super::*;

    #[derive(Debug)]
    struct ChainError {
        message: &'static str,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    }

    impl fmt::Display for ChainError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::error::Error for ChainError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.source.as_deref().map(|err| err as &(dyn std::error::Error + 'static))
        }
    }

    #[test]
    fn test_request_error_expands_and_deduplicates_source_chain() {
        let root = ChainError {
            message: "Connection refused (os error 61)",
            source: None,
        };
        let tcp = ChainError {
            message: "tcp connect error",
            source: Some(Box::new(root)),
        };
        let dup = ChainError {
            message: "client error (Connect)",
            source: Some(Box::new(tcp)),
        };
        let outer = ChainError {
            message: "error sending request for uri (https://api.qoder.sh/test): client error (Connect)",
            source: Some(Box::new(dup)),
        };

        let err = Error::Request(Box::new(outer));
        let expected_chain =
            "error sending request for uri (https://api.qoder.sh/test): client error (Connect): tcp connect error: Connection refused (os error 61)";
        assert_eq!(err.to_string(), format!("HTTP request failed: {expected_chain}"));

        let provider_err = ProviderError::from(err);
        assert!(matches!(provider_err, ProviderError::Transport(ref msg) if msg == expected_chain));
    }
}
