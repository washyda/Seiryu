use std::path::PathBuf;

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
        let base_loopback_url = format!("http://127.0.0.1:{port}");
        let cors_origins = std::env::var("SEIRYU_CORS_ORIGINS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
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
