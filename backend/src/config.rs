use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpNet {
    network: IpAddr,
    prefix_len: u8,
}

impl IpNet {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (addr_str, prefix_opt) = match trimmed.split_once('/') {
            Some((a, p)) => (a.trim(), Some(p.trim())),
            None => (trimmed, None),
        };
        let ip = canonicalize_ip(addr_str.parse::<IpAddr>().ok()?);
        let max_prefix = match ip {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        let prefix_len = match prefix_opt {
            Some(p) => {
                let parsed = p.parse::<u8>().ok()?;
                if parsed > max_prefix {
                    return None;
                }
                parsed
            }
            None => max_prefix,
        };
        let network = mask_ip(ip, prefix_len);
        Some(Self {
            network,
            prefix_len,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonicalize_ip(ip);
        match (self.network, ip) {
            (IpAddr::V4(net), IpAddr::V4(addr)) => mask_v4(addr, self.prefix_len) == net,
            (IpAddr::V6(net), IpAddr::V6(addr)) => mask_v6(addr, self.prefix_len) == net,
            _ => false,
        }
    }
}

pub fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

fn mask_ip(ip: IpAddr, prefix_len: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(mask_v4(v4, prefix_len)),
        IpAddr::V6(v6) => IpAddr::V6(mask_v6(v6, prefix_len)),
    }
}

fn mask_v4(addr: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 {
        return Ipv4Addr::UNSPECIFIED;
    }
    let mask = !0u32 << (32 - prefix_len);
    Ipv4Addr::from(u32::from(addr) & mask)
}

fn mask_v6(addr: Ipv6Addr, prefix_len: u8) -> Ipv6Addr {
    if prefix_len == 0 {
        return Ipv6Addr::UNSPECIFIED;
    }
    let mask = !0u128 << (128 - prefix_len);
    Ipv6Addr::from(u128::from(addr) & mask)
}

pub fn parse_trusted_proxies(raw: &str) -> Vec<IpNet> {
    raw.split(',')
        .filter_map(|entry| {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                return None;
            }
            let parsed = IpNet::parse(trimmed);
            if parsed.is_none() {
                tracing::warn!(entry = trimmed, "Ignoring invalid SEIRYU_TRUSTED_PROXIES entry");
            }
            parsed
        })
        .collect()
}

pub fn is_trusted_proxy(ip: IpAddr, trusted_proxies: &[IpNet]) -> bool {
    let ip = canonicalize_ip(ip);
    trusted_proxies.iter().any(|net| net.contains(ip))
}

pub fn derive_loopback_url(host: &str, port: u16) -> String {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() {
        return format!("http://127.0.0.1:{port}");
    }
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) if v4.is_unspecified() => format!("http://127.0.0.1:{port}"),
        Ok(IpAddr::V4(v4)) => format!("http://{v4}:{port}"),
        Ok(IpAddr::V6(v6)) if v6.is_unspecified() => format!("http://[::1]:{port}"),
        Ok(IpAddr::V6(v6)) => format!("http://[{v6}]:{port}"),
        Err(_) => format!("http://{trimmed}:{port}"),
    }
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub jwt_secret: Option<String>,
    pub bun_cache_dir: Option<PathBuf>,
    pub notify_internal_token: String,
    pub base_loopback_url: String,
    pub cors_origins: Vec<String>,
    pub trusted_proxies: Vec<IpNet>,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let host = std::env::var("SEIRYU_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port = std::env::var("SEIRYU_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(5700);
        let data_dir = std::env::var("SEIRYU_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("./data"));
        let jwt_secret = std::env::var("SEIRYU_JWT_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let bun_cache_dir = std::env::var("BUN_INSTALL_CACHE_DIR")
            .or_else(|_| std::env::var("SEIRYU_BUN_CACHE_DIR"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let notify_internal_token = uuid::Uuid::new_v4().to_string();
        let base_loopback_url = derive_loopback_url(&host, port);
        let cors_origins = std::env::var("SEIRYU_CORS_ORIGINS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let trusted_proxies = std::env::var("SEIRYU_TRUSTED_PROXIES")
            .ok()
            .map(|raw| parse_trusted_proxies(&raw))
            .unwrap_or_default();

        Self {
            host,
            port,
            data_dir,
            jwt_secret,
            bun_cache_dir,
            notify_internal_token,
            base_loopback_url,
            cors_origins,
            trusted_proxies,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("seiryu.db")
    }

    pub fn scripts_dir(&self) -> PathBuf {
        self.data_dir.join("scripts")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn repos_dir(&self) -> PathBuf {
        self.data_dir.join("repos")
    }

    pub fn config_file_path(&self) -> PathBuf {
        self.data_dir.join("config.sh")
    }

    pub fn effective_bun_cache_dir(&self) -> PathBuf {
        if let Some(dir) = &self.bun_cache_dir {
            return dir.clone();
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".bun").join("install").join("cache");
        }
        self.data_dir.join("cache").join("bun")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_net_matches_ipv4_ipv6_and_mapped() {
        let nets = parse_trusted_proxies("127.0.0.1/8, ::1, 10.20.0.0/16");
        assert!(is_trusted_proxy("127.0.0.42".parse().unwrap(), &nets));
        assert!(is_trusted_proxy("::ffff:127.0.0.1".parse().unwrap(), &nets));
        assert!(is_trusted_proxy("::1".parse().unwrap(), &nets));
        assert!(is_trusted_proxy("10.20.99.1".parse().unwrap(), &nets));
        assert!(!is_trusted_proxy("10.21.0.1".parse().unwrap(), &nets));
        assert!(!is_trusted_proxy("203.0.113.5".parse().unwrap(), &nets));
        assert!(IpNet::parse("127.0.0.1/33").is_none());
        assert!(IpNet::parse("::1/129").is_none());
    }

    #[test]
    fn derives_loopback_url_from_bind_host() {
        assert_eq!(derive_loopback_url("0.0.0.0", 5700), "http://127.0.0.1:5700");
        assert_eq!(derive_loopback_url("127.0.0.1", 5700), "http://127.0.0.1:5700");
        assert_eq!(derive_loopback_url("192.168.1.10", 5701), "http://192.168.1.10:5701");
        assert_eq!(derive_loopback_url("::", 5700), "http://[::1]:5700");
        assert_eq!(derive_loopback_url("::1", 5700), "http://[::1]:5700");
        assert_eq!(derive_loopback_url("[fd00::2]", 5702), "http://[fd00::2]:5702");
    }
}
