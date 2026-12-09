//! Data that may be saved or displayed by the Linux desktop host. The publisher's
//! authentication, per-share identity and grants deliberately do not belong in Config.
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureTarget {
    /// The real source is selected by the system portal, never enumerated by this app.
    PortalMonitor,
    PortalWindow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPeer {
    pub session: u64,
    pub id: String,
    /// The publisher reports admission, not connection quality or even a delivered frame.
    pub admitted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// None means 127.0.0.1, never an unspecified/wildcard listener.
    pub lan_ip: Option<Ipv4Addr>,
    pub port: u16,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub tls_ca: Option<PathBuf>,
    pub cursor: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lan_ip: None,
            port: ss_protocol::DEFAULT_PORT,
            tls_cert: None,
            tls_key: None,
            tls_ca: None,
            cursor: false,
        }
    }
}

impl Config {
    /// Only syntax/policy is checked here. Binding, TLS key matching, certificate trust
    /// and the exact IP SAN must be verified by the running host before opening the picker.
    pub fn validate(&self) -> Result<(), String> {
        if self.lan_ip.is_some_and(|ip| !ip.is_private()) {
            return Err("Enter one RFC1918 IPv4 interface address, not a public, loopback or wildcard address.".into());
        }
        if self.lan_ip.is_some() && (self.tls_cert.is_none() || self.tls_key.is_none()) {
            return Err("Private LAN needs a trusted certificate and its private key for the selected IP.".into());
        }
        if self.tls_cert.is_some() != self.tls_key.is_some() || (self.tls_ca.is_some() && self.tls_cert.is_none()) {
            return Err("Supply the certificate and private key together; an issuing CA is optional.".into());
        }
        for (label, path) in [
            ("Certificate", &self.tls_cert),
            ("Private key", &self.tls_key),
            ("Issuing CA", &self.tls_ca),
        ] {
            if path.as_ref().is_some_and(|p| !p.is_absolute()) {
                return Err(format!("{label}: choose a file or enter its full absolute path."));
            }
        }
        Ok(())
    }

    pub fn default_path() -> PathBuf {
        let dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".config"))
            })
            // No user-specific directory: disable persistence rather than load somebody else's
            // settings from a shared temporary/current directory.
            .unwrap_or_else(|| PathBuf::from("/dev/null"));
        dir.join("screen-share").join("screen-share.config.json")
    }

    pub fn load_or_default(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(config) => config,
            Err(_) => {
                tracing::warn!("unreadable screen-share settings; using local-only defaults");
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        self.validate().map_err(anyhow::Error::msg)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_only_has_no_private_paths_or_control_options() {
        let cfg = Config::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.lan_ip, None);
        assert_eq!(cfg.tls_cert, None);
        assert!(!cfg.cursor);
        assert!(serde_json::from_str::<Config>(r#"{"publisher_token":"not a GUI setting"}"#).is_err());
    }

    #[test]
    fn only_exact_rfc1918_addresses_and_tls_pairs_are_accepted() {
        let mut c = Config {
            tls_cert: Some("/tmp/cert.pem".into()),
            tls_key: Some("/tmp/key.pem".into()),
            ..Config::default()
        };
        for ip in ["10.0.0.1", "172.16.1.1", "172.31.254.1", "192.168.1.10"] {
            c.lan_ip = Some(ip.parse().unwrap());
            assert!(c.validate().is_ok(), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "172.15.1.1",
            "172.32.0.1",
            "8.8.8.8",
            "169.254.0.1",
            "100.64.0.1",
        ] {
            c.lan_ip = Some(ip.parse().unwrap());
            assert!(c.validate().is_err(), "{ip}");
        }
        c.lan_ip = Some("10.1.2.3".parse().unwrap());
        c.tls_key = None;
        assert!(c.validate().is_err());
        c.lan_ip = None;
        c.tls_cert = None;
        c.tls_ca = Some("/tmp/ca.pem".into());
        assert!(c.validate().is_err());
        c.tls_cert = Some("relative/cert.pem".into());
        c.tls_key = Some("/tmp/key.pem".into());
        assert!(c.validate().is_err());
    }
}
