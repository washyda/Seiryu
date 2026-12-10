use std::path::{Component, Path};
use std::str::FromStr;
use std::sync::OnceLock;

use chrono::{DateTime, Local};
use cron::Schedule;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScriptMetadata {
    pub name: Option<String>,
    pub cron: Option<String>,
    pub timeout_secs: Option<i64>,
}

/// Scans the first 60 lines of a script for Qinglong & standard comment headers:
/// - `cron: 0 8 * * *` / `cron "0 8 * * *"` / `cron '0 8 * * *'` / `cron 0 8 * * *`
/// - `new Env('任务名称')` / `new Env("任务名称")`
/// - `# @cron ...` / `// @cron ...`
/// - `# @name ...` / `// @name ...`
/// - `# @timeout 120` / `// @timeout 120`
pub fn parse_script_metadata(content: &str) -> ScriptMetadata {
    static AT_NAME_RE: OnceLock<Regex> = OnceLock::new();
    static AT_CRON_RE: OnceLock<Regex> = OnceLock::new();
    static AT_TIMEOUT_RE: OnceLock<Regex> = OnceLock::new();
    static QL_ENV_RE: OnceLock<Regex> = OnceLock::new();
    static QL_CRON_QUOTED_RE: OnceLock<Regex> = OnceLock::new();
    static QL_CRON_BARE_RE: OnceLock<Regex> = OnceLock::new();

    let at_name = AT_NAME_RE
        .get_or_init(|| Regex::new(r"(?i)(?:^|\s)(?:#|//|\*)\s*@name\s*:?\s*(.+)$").unwrap());
    let at_cron = AT_CRON_RE
        .get_or_init(|| Regex::new(r"(?i)(?:^|\s)(?:#|//|\*)\s*@cron\s*:?\s*(.+)$").unwrap());
    let at_timeout = AT_TIMEOUT_RE
        .get_or_init(|| Regex::new(r"(?i)(?:^|\s)(?:#|//|\*)\s*@timeout\s*:?\s*(\d+)").unwrap());
    let ql_env =
        QL_ENV_RE.get_or_init(|| Regex::new(r#"new\s+Env\s*\(\s*['"]([^'"]+)['"]\s*\)"#).unwrap());
    let ql_cron_quoted = QL_CRON_QUOTED_RE
        .get_or_init(|| Regex::new(r#"(?i)\bcron\s*:?\s*['"]([^'"]+)['"]"#).unwrap());
    let ql_cron_bare = QL_CRON_BARE_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|\s)(?:#|//|\*|\s)*\bcron\s*:\s*([^\r\n;]+)$").unwrap()
    });

    let mut meta = ScriptMetadata::default();

    for line in content.lines().take(60) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if meta.name.is_none() {
            if let Some(cap) = at_name.captures(trimmed) {
                let val = cap[1].trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    meta.name = Some(val.to_string());
                }
            } else if let Some(cap) = ql_env.captures(trimmed) {
                let val = cap[1].trim();
                if !val.is_empty() {
                    meta.name = Some(val.to_string());
                }
            }
        }

        if meta.cron.is_none() {
            let candidate = at_cron
                .captures(trimmed)
                .map(|c| c[1].trim().to_string())
                .or_else(|| ql_cron_quoted.captures(trimmed).map(|c| c[1].trim().to_string()))
                .or_else(|| ql_cron_bare.captures(trimmed).map(|c| c[1].trim().to_string()));

            if let Some(raw_cron) = candidate {
                let cleaned = extract_cron_fields(&raw_cron);
                if normalize_cron_expr(&cleaned).is_ok() {
                    meta.cron = Some(cleaned);
                }
            }
        }

        if meta.timeout_secs.is_none() {
            if let Some(cap) = at_timeout.captures(trimmed) {
                if let Ok(secs) = cap[1].parse::<i64>() {
                    meta.timeout_secs = Some(secs);
                }
            }
        }
    }

    meta
}

/// Cleans trailing comments or extra tokens after a cron expression
/// (e.g. `0 8 * * * jd_sign.py` -> `0 8 * * *`).
fn extract_cron_fields(raw: &str) -> String {
    let stripped = raw.trim().trim_matches('"').trim_matches('\'');
    let parts: Vec<&str> = stripped.split_whitespace().collect();
    for count in [7, 6, 5] {
        if let Some(fields) = parts.get(..count) {
            let expr = fields.join(" ");
            if normalize_cron_expr(&expr).is_ok() {
                return expr;
            }
        }
    }
    stripped.to_string()
}

// Unix cron numbers Sunday as 0 or 7. Expand ranges before translating so
// Friday through Sunday (5-7) and stepped ranges keep their original meaning.
fn unix_weekdays(field: &str) -> AppResult<String> {
    if matches!(field, "*" | "?") {
        return Ok(field.to_owned());
    }
    let invalid = || AppError::BadRequest(format!("Invalid cron weekday field: {field}"));
    let weekday = |value: &str| -> AppResult<u8> {
        match value.to_ascii_lowercase().as_str() {
            "sun" | "sunday" => Ok(0),
            "mon" | "monday" => Ok(1),
            "tue" | "tues" | "tuesday" => Ok(2),
            "wed" | "wednesday" => Ok(3),
            "thu" | "thurs" | "thursday" => Ok(4),
            "fri" | "friday" => Ok(5),
            "sat" | "saturday" => Ok(6),
            _ => value.parse().ok().filter(|d| *d <= 7).ok_or_else(invalid),
        }
    };
    let mut days = std::collections::BTreeSet::new();
    for item in field.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => {
                let step = step.parse::<usize>().ok().filter(|s| *s > 0).ok_or_else(invalid)?;
                (range, Some(step))
            }
            None => (item, None),
        };
        let (start, end) = if matches!(range, "*" | "?") {
            (0, 6)
        } else if let Some((start, end)) = range.split_once('-') {
            (weekday(start)?, weekday(end)?)
        } else {
            let start = weekday(range)?;
            (start, if step.is_some() { 7 } else { start })
        };
        if start > end {
            return Err(invalid());
        }
        days.extend((start..=end).step_by(step.unwrap_or(1)).map(|d| d % 7 + 1));
    }
    Ok(days.into_iter().map(|d| d.to_string()).collect::<Vec<_>>().join(","))
}

/// Normalizes 5-field standard cron (`min hour dom month dow`) into 6-field (`0 min hour dom month dow`)
/// expected by the `cron` crate, while accepting 6-field (second-level) and 7-field expressions directly.
pub fn normalize_cron_expr(expr: &str) -> AppResult<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("Cron expression is empty".to_string()));
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let normalized = match parts.len() {
        5 => format!("0 {} {}", parts[..4].join(" "), unix_weekdays(parts[4])?),
        6 | 7 => trimmed.to_string(),
        n => {
            return Err(AppError::BadRequest(format!(
                "Invalid cron expression '{trimmed}': expected 5, 6 or 7 fields, got {n}"
            )));
        }
    };

    Schedule::from_str(&normalized)
        .map_err(|e| AppError::BadRequest(format!("Invalid cron expression '{trimmed}': {e}")))?;

    Ok(normalized)
}

pub fn parse_schedule(expr: &str) -> AppResult<Schedule> {
    let normalized = normalize_cron_expr(expr)?;
    Schedule::from_str(&normalized)
        .map_err(|e| AppError::BadRequest(format!("Invalid cron expression '{expr}': {e}")))
}

pub fn next_run_after(expr: &str, after: DateTime<Local>) -> AppResult<Option<DateTime<Local>>> {
    let parts: Vec<_> = expr.split_whitespace().collect();
    if let [minute, hour, dom, month, dow] = parts.as_slice() {
        // Vixie cron uses a union when neither day field starts with a wildcard.
        let restricted = |day: &str| !day.starts_with(['*', '?']);
        if restricted(dom) && restricted(dow) {
            let by_date = parse_schedule(&format!("{minute} {hour} {dom} {month} *"))?;
            let by_weekday = parse_schedule(&format!("{minute} {hour} * {month} {dow}"))?;
            return Ok(by_date.after(&after).next().into_iter()
                .chain(by_weekday.after(&after).next()).min());
        }
    }
    Ok(parse_schedule(expr)?.after(&after).next())
}

/// Validates and normalizes a relative script path so it stays strictly inside `data/scripts/`.
pub fn sanitize_script_path(input: &str) -> AppResult<String> {
    let rel = normalize_existing_script_path(input)?;
    if rel.split('/').any(|part| part.starts_with('.')) {
        return Err(AppError::BadRequest(format!("脚本路径不能包含隐藏文件或目录: {input}")));
    }
    Ok(rel)
}

// Existing installations may have hidden scripts. Allow reading, renaming and removing them.
pub fn normalize_existing_script_path(input: &str) -> AppResult<String> {
    let trimmed = input.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(AppError::BadRequest("Script path cannot be empty".to_string()));
    }
    if trimmed.starts_with('/') {
        return Err(AppError::BadRequest(
            "Script path must be relative".to_string(),
        ));
    }

    let mut clean_parts = Vec::new();
    for comp in Path::new(&trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() {
                    continue;
                }
                clean_parts.push(s.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::BadRequest(format!(
                    "Invalid script path (path traversal denied): '{input}'"
                )));
            }
        }
    }

    if clean_parts.is_empty() {
        return Err(AppError::BadRequest("Script path cannot be empty".to_string()));
    }

    // These internal directories can contain undo records while publication is in flight.
    let stage = clean_parts[0].strip_prefix(".seiryu-stage-").is_some_and(|suffix|
        suffix.len() == 6 && suffix.bytes().all(|c| c.is_ascii_alphanumeric()));
    if stage || [".seiryu-publish-", ".seiryu-gc-"].iter().any(|prefix|
        clean_parts[0].strip_prefix(prefix).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
    ) {
        return Err(AppError::BadRequest("脚本路径属于订阅发布工作目录".into()));
    }
    Ok(clean_parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_header_preserves_year() {
        let meta = parse_script_metadata("# @cron: 0 0 8 1 1 * 2028");
        assert_eq!(meta.cron.as_deref(), Some("0 0 8 1 1 * 2028"));
    }

    #[test]
    fn parses_qinglong_headers() {
        let src = r#"
/*
cron: 15 8 * * * jd_checkin.js
new Env('京东每日签到');
*/
console.log("hello");
"#;
        let meta = parse_script_metadata(src);
        assert_eq!(meta.name.as_deref(), Some("京东每日签到"));
        assert_eq!(meta.cron.as_deref(), Some("15 8 * * *"));
    }

    #[test]
    fn parses_standard_python_headers_and_timeout() {
        let src = r#"#!/usr/bin/env python3
# @name: Bilibili Auto Checkin
# @cron: */30 * * * * *
# @timeout: 120
# /// script
# dependencies = ["httpx"]
# ///
print("hi")
"#;
        let meta = parse_script_metadata(src);
        assert_eq!(meta.name.as_deref(), Some("Bilibili Auto Checkin"));
        assert_eq!(meta.cron.as_deref(), Some("*/30 * * * * *"));
        assert_eq!(meta.timeout_secs, Some(120));
    }

    #[test]
    fn normalizes_5_and_6_field_cron() {
        assert_eq!(normalize_cron_expr("0 8 * * *").unwrap(), "0 0 8 * * *");
        assert_eq!(
            normalize_cron_expr("*/10 * * * * *").unwrap(),
            "*/10 * * * * *"
        );
        assert!(normalize_cron_expr("invalid cron").is_err());
        assert!(normalize_cron_expr("* * *").is_err());
    }

    #[test]
    fn five_field_weekdays_use_unix_numbering() {
        use cron::TimeUnitSpec;
        for (field, expected) in [
            ("1", vec![2]),
            ("0,7", vec![1]),
            ("1-5", vec![2, 3, 4, 5, 6]),
            ("5-7", vec![1, 6, 7]),
            ("0-6/2", vec![1, 3, 5, 7]),
            ("MON-FRI/2", vec![2, 4, 6]),
        ] {
            let schedule = parse_schedule(&format!("0 8 * * {field}")).unwrap();
            assert_eq!(schedule.days_of_week().iter().collect::<Vec<_>>(), expected);
        }
        assert!(normalize_cron_expr("0 8 * * 8").is_err());
        assert_eq!(normalize_cron_expr("0 0 8 * * 1").unwrap(), "0 0 8 * * 1");
    }

    #[test]
    fn unix_day_fields_match_either_restricted_day() {
        use chrono::TimeZone;
        let at = |month, day| Local.with_ymd_and_hms(2026, month, day, 8, 0, 0).unwrap();
        assert_eq!(next_run_after("0 8 1 * 1", at(12, 10)).unwrap(), Some(at(12, 14)));
        assert_eq!(next_run_after("0 8 1 * 1", at(11, 30)).unwrap(), Some(at(12, 1)));
        assert_eq!(next_run_after("0 8 */2 * 1", at(12, 10)).unwrap(), Some(at(12, 21)));
        assert_eq!(next_run_after("0 0 8 1 * MON", at(5, 1)).unwrap(), Some(at(6, 1)));
    }

    #[test]
    fn rejects_path_traversal() {
        assert_eq!(sanitize_script_path("checkin/jd.py").unwrap(), "checkin/jd.py");
        assert_eq!(sanitize_script_path("./demo.sh").unwrap(), "demo.sh");
        assert!(sanitize_script_path(".hidden.sh").is_err());
        assert!(sanitize_script_path("daily/.private/test.ts").is_err());
        assert_eq!(normalize_existing_script_path(".hidden.sh").unwrap(), ".hidden.sh");
        assert!(sanitize_script_path("../etc/passwd").is_err());
        assert!(sanitize_script_path("/etc/passwd").is_err());
        assert!(sanitize_script_path("a/../../b.py").is_err());
    }
}
