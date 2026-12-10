use std::collections::BTreeMap;

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::error::AppResult;

const DEFAULT_CONFIG_SH: &str = r#"# ==========================================================
# Seiryu 全局配置文件 (config.sh) — 兼容青龙配置习惯
# ==========================================================
# 在此使用 `export KEY="VALUE"` 定义的全局变量，会在每次脚本运行前
# 自动注入到子进程环境中（同名变量会被「环境变量」池中的值覆盖）。
#
# 示例：
# export HTTP_PROXY="http://127.0.0.1:7890"
# export HTTPS_PROXY="http://127.0.0.1:7890"
# export NPM_CONFIG_REGISTRY="https://registry.npmmirror.com"
# export CustomTag="seiryu"
"#;

#[derive(Serialize)]
pub struct ConfigFileResponse {
    pub path: String,
    pub content: String,
    pub parsed_exports: usize,
}

#[derive(Deserialize)]
pub struct SaveConfigFileRequest {
    pub content: String,
}

pub async fn get_config_file(State(state): State<AppState>) -> AppResult<Json<ConfigFileResponse>> {
    let path = state.config.config_file_path();
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&path, DEFAULT_CONFIG_SH).await?;
            DEFAULT_CONFIG_SH.to_string()
        }
        Err(e) => return Err(e.into()),
    };

    let parsed = parse_config_sh_exports(&content);
    Ok(Json(ConfigFileResponse {
        path: "data/config.sh".to_string(),
        content,
        parsed_exports: parsed.len(),
    }))
}

pub async fn save_config_file(
    State(state): State<AppState>,
    Json(req): Json<SaveConfigFileRequest>,
) -> AppResult<Json<ConfigFileResponse>> {
    let path = state.config.config_file_path();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, req.content.as_bytes()).await?;
    let parsed = parse_config_sh_exports(&req.content);
    Ok(Json(ConfigFileResponse {
        path: "data/config.sh".to_string(),
        content: req.content,
        parsed_exports: parsed.len(),
    }))
}

/// Parses active `export KEY="VALUE"` or `export KEY=VALUE` statements from `config.sh`.
pub fn parse_config_sh_exports(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let body = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some((k, v)) = body.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let val = strip_quotes(v.trim());
        map.insert(key.to_string(), val);
    }
    map
}

fn strip_quotes(s: &str) -> String {
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '"' => return out,
                other => out.push(other),
            }
        }
        out
    } else if let Some(rest) = s.strip_prefix('\'') {
        rest.split('\'').next().unwrap_or(rest).to_string()
    } else {
        // strip trailing inline comment if unquoted
        s.split(" #").next().unwrap_or(s).trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_export_lines_from_config_sh() {
        let src = r#"
# comment
export NPM_CONFIG_REGISTRY="https://registry.npmmirror.com" # inline comment after double quotes
export FOO='bar # kept inside quotes' # trailing comment
export PLAIN=123 # inline comment
# export DISABLED=1
"#;
        let map = parse_config_sh_exports(src);
        assert_eq!(
            map.get("NPM_CONFIG_REGISTRY").map(String::as_str),
            Some("https://registry.npmmirror.com")
        );
        assert_eq!(
            map.get("FOO").map(String::as_str),
            Some("bar # kept inside quotes")
        );
        assert_eq!(map.get("PLAIN").map(String::as_str), Some("123"));
        assert!(!map.contains_key("DISABLED"));
    }
}
