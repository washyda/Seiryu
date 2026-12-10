use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::RwLock;

const RUNTIME_PROBE_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeProbe {
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
}

/// Resolves the `bun` executable from `SEIRYU_BUN_BIN`, `PATH`, or common user install locations
/// (`~/.bun/bin/bun`, `~/.local/bin/bun`, `/usr/local/bin/bun`).
pub fn resolve_bun_bin() -> String {
    if let Ok(explicit) = std::env::var("SEIRYU_BUN_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("bun");
            if candidate.is_file() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        for rel in [".bun/bin/bun", ".local/bin/bun"] {
            let candidate = PathBuf::from(&home).join(rel);
            if candidate.is_file() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    let usr_local = Path::new("/usr/local/bin/bun");
    if usr_local.is_file() {
        return usr_local.to_string_lossy().to_string();
    }
    "bun".to_string()
}

/// Infers runtime identifier from script extension (Bun for JS/TS, Shell for .sh/.bash).
pub fn detect_runtime(script_path: &str) -> String {
    let ext = Path::new(script_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "sh" | "bash" => "shell".to_string(),
        _ => "bun".to_string(),
    }
}

const BUN_PRECACHE_JS: &str = r#"
import fs from "node:fs";
import path from "node:path";
import { builtinModules } from "node:module";
const builtins = new Set([...builtinModules, ...builtinModules.map((m) => "node:" + m), "bun"]);
const visited = new Set();
const pkgs = new Set();
const exts = ["", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", "/index.ts", "/index.js"];
function resolveLocal(fromFile, spec) {
  const base = path.resolve(path.dirname(fromFile), spec);
  for (const e of exts) {
    const p = base + e;
    if (fs.existsSync(p) && fs.statSync(p).isFile()) return p;
  }
  return null;
}
function loaderFor(file) {
  const ext = path.extname(file).slice(1).toLowerCase();
  if (ext === "tsx") return "tsx";
  if (ext === "jsx") return "jsx";
  if (ext === "js" || ext === "mjs" || ext === "cjs") return "js";
  return "ts";
}
function scan(file) {
  const abs = path.resolve(file);
  if (path.extname(abs).toLowerCase() === ".json") return;
  if (visited.has(abs) || !fs.existsSync(abs)) return;
  visited.add(abs);
  const tr = new Bun.Transpiler({ loader: loaderFor(abs) });
  for (const imp of tr.scanImports(fs.readFileSync(abs, "utf8"))) {
    const s = imp.path;
    if (s.startsWith(".") || s.startsWith("/")) {
      const next = resolveLocal(abs, s);
      if (next) scan(next);
    } else if (!builtins.has(s) && !s.startsWith("node:") && !s.startsWith("bun:")) {
      pkgs.add(s);
    }
  }
}
scan(process.argv[1]);
for (const pkg of pkgs) {
  await import(pkg);
}
"#;

/// Builds execution command delegating JS/TS directly to Bun (`bun --install=fallback run <path>`).
pub fn build_exec_command(runtime: &str, abs_script_path: &Path) -> CommandSpec {
    let path_str = abs_script_path.to_string_lossy().to_string();
    match runtime {
        "shell" => {
            let shell = if Path::new("/bin/bash").exists() || Path::new("/usr/bin/bash").exists() {
                "bash"
            } else {
                "sh"
            };
            CommandSpec {
                program: shell.to_string(),
                args: vec![path_str],
            }
        }
        _ => CommandSpec {
            program: resolve_bun_bin(),
            args: vec![
                "--install=fallback".to_string(),
                "run".to_string(),
                path_str,
            ],
        },
    }
}

/// Pre-resolves and caches npm dependencies for a single JS/TS script using Bun without executing it.
pub fn build_precache_command(runtime: &str, abs_script_path: &Path) -> Option<CommandSpec> {
    if runtime != "bun" {
        return None;
    }
    let path_str = abs_script_path.to_string_lossy().to_string();
    Some(CommandSpec {
        program: resolve_bun_bin(),
        args: vec![
            "--install=fallback".to_string(),
            "-e".to_string(),
            BUN_PRECACHE_JS.to_string(),
            path_str,
        ],
    })
}

pub async fn probe_runtimes() -> Vec<RuntimeProbe> {
    static CACHE: OnceLock<RwLock<Option<(Instant, Vec<RuntimeProbe>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(None));

    {
        let guard = cache.read().await;
        if let Some((ts, ref cached)) = *guard {
            if ts.elapsed() < RUNTIME_PROBE_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let bun_bin = resolve_bun_bin();
    let candidates = [
        ("bun", bun_bin.as_str(), vec!["--version"]),
        ("bash", "bash", vec!["--version"]),
    ];

    let mut results = Vec::with_capacity(candidates.len());
    for (name, program, args) in candidates {
        let probe = match Command::new(program).args(&args).output().await {
            Ok(out) if out.status.success() => {
                let first_line = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                RuntimeProbe {
                    name: name.to_string(),
                    available: true,
                    version: if first_line.is_empty() {
                        None
                    } else {
                        Some(first_line)
                    },
                }
            }
            _ => RuntimeProbe {
                name: name.to_string(),
                available: false,
                version: None,
            },
        };
        results.push(probe);
    }

    let mut guard = cache.write().await;
    *guard = Some((Instant::now(), results.clone()));
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bun_and_shell_runtimes() {
        assert_eq!(detect_runtime("demo.ts"), "bun");
        assert_eq!(detect_runtime("demo.js"), "bun");
        assert_eq!(detect_runtime("demo.mjs"), "bun");
        assert_eq!(detect_runtime("demo.sh"), "shell");

        let bun_cmd = build_exec_command("bun", Path::new("/app/data/scripts/a.ts"));
        assert!(bun_cmd.program.ends_with("bun"));
        assert_eq!(
            bun_cmd.args,
            vec!["--install=fallback", "run", "/app/data/scripts/a.ts"]
        );

        let pre = build_precache_command("bun", Path::new("/app/data/scripts/a.ts")).unwrap();
        assert!(pre.program.ends_with("bun"));
        assert_eq!(pre.args[0], "--install=fallback");
        assert_eq!(pre.args[1], "-e");
        assert_eq!(pre.args[3], "/app/data/scripts/a.ts");

        assert!(build_precache_command("shell", Path::new("/app/data/scripts/a.sh")).is_none());
    }
}
