//! Explicit opt-in web listener and HTTPS configuration (disabled on fresh installs).

use crate::error::SharingError;
use std::net::SocketAddr;
use std::path::PathBuf;

/// HTTPS termination mode required before the web listener may start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpsConfig {
    /// Terminate TLS directly with configured certificate and key files.
    DirectTls {
        cert_path: PathBuf,
        key_path: PathBuf,
    },
    /// Behind an explicitly trusted reverse proxy serving `https://`.
    TrustedProxy { public_origin: String },
}

/// Optional shared web listener settings (default: disabled).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebListenerConfig {
    pub enabled: bool,
    pub bind_addr: Option<SocketAddr>,
    pub https: Option<HttpsConfig>,
}

/// Validated listener startup state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenerDecision {
    Disabled,
    Enabled {
        bind_addr: SocketAddr,
        https: HttpsConfig,
    },
}

/// Ensure fresh installs stay disabled and enabled listeners specify bind address + HTTPS.
pub fn validate_listener_config(cfg: &WebListenerConfig) -> Result<ListenerDecision, SharingError> {
    if !cfg.enabled {
        return Ok(ListenerDecision::Disabled);
    }
    let bind_addr = cfg.bind_addr.ok_or(SharingError::MissingBindAddress)?;
    let https = cfg.https.clone().ok_or(SharingError::MissingHttpsConfig)?;
    match &https {
        HttpsConfig::DirectTls {
            cert_path,
            key_path,
        } => {
            if cert_path.as_os_str().is_empty() || key_path.as_os_str().is_empty() {
                return Err(SharingError::InvalidHttpsConfig(
                    "TLS cert_path and key_path must be non-empty".to_owned(),
                ));
            }
        }
        HttpsConfig::TrustedProxy { public_origin } => {
            if !public_origin.starts_with("https://") {
                return Err(SharingError::InvalidHttpsConfig(
                    "public_origin must use https://".to_owned(),
                ));
            }
        }
    }
    Ok(ListenerDecision::Enabled { bind_addr, https })
}
