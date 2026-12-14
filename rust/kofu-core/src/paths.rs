//! Path/data-dir resolution and `.env` loading from `EXEC_DIR` / `BASE_DIR`.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Resolved Kofu runtime directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KofuPaths {
    pub base_dir: PathBuf,
    pub exec_dir: PathBuf,
    pub data_dir: PathBuf,
    pub templates_dir: PathBuf,
    pub packages_dir: PathBuf,
    pub web_dir: PathBuf,
    pub output_dir: PathBuf,
    pub archivos_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub models_dir: PathBuf,
}

impl KofuPaths {
    /// Resolves paths from the current executable / working directory.
    pub fn resolve() -> Self {
        let exec_dir = detect_exec_dir();
        let base_dir = detect_base_dir(&exec_dir);
        Self::from_dirs(base_dir, exec_dir)
    }

    /// Constructs [`KofuPaths`] from explicit `base_dir` and `exec_dir` (useful for tests).
    pub fn from_dirs(base_dir: PathBuf, exec_dir: PathBuf) -> Self {
        let data_dir = if is_cargo_target_dir(&exec_dir)
            && base_dir != exec_dir
            && is_dir_writable(&base_dir)
        {
            base_dir.clone()
        } else {
            resolve_data_dir(&exec_dir)
        };
        let templates_dir = base_dir.join("templates");
        let packages_dir = templates_dir.join("packages");
        let web_dir = base_dir.join("web");
        let output_dir = data_dir.join("output");
        let archivos_dir = data_dir.join("archivos");
        let cache_dir = data_dir.join(".kofu_cache");

        #[cfg(target_os = "windows")]
        let llama_bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let llama_bin_name = "llama-server";

        let exec_bin = exec_dir.join("bin");
        let base_bin = base_dir.join("bin");
        let bin_dir = if exec_bin.join(llama_bin_name).is_file() {
            exec_bin
        } else if base_bin.join(llama_bin_name).is_file() {
            base_bin
        } else {
            exec_bin
        };

        let exec_models = exec_dir.join("models");
        let base_models = base_dir.join("models");
        let models_dir = if has_gguf_model(&exec_models) {
            exec_models
        } else if has_gguf_model(&base_models) {
            base_models
        } else {
            data_dir.join("models")
        };

        Self {
            base_dir,
            exec_dir,
            data_dir,
            templates_dir,
            packages_dir,
            web_dir,
            output_dir,
            archivos_dir,
            cache_dir,
            bin_dir,
            models_dir,
        }
    }

    /// Creates writable runtime directories (`output`, `archivos`, `.kofu_cache`, `models`).
    pub fn ensure_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.output_dir)?;
        fs::create_dir_all(&self.archivos_dir)?;
        fs::create_dir_all(&self.cache_dir)?;
        fs::create_dir_all(&self.models_dir)?;
        Ok(())
    }
}

fn detect_exec_dir() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            return parent.to_path_buf();
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn detect_base_dir(exec_dir: &Path) -> PathBuf {
    if is_kofu_root(exec_dir) {
        return exec_dir.to_path_buf();
    }
    for ancestor in exec_dir.ancestors() {
        if is_kofu_root(ancestor) {
            return ancestor.to_path_buf();
        }
    }
    if let Ok(cwd) = env::current_dir() {
        if is_kofu_root(&cwd) {
            return cwd;
        }
        for ancestor in cwd.ancestors() {
            if is_kofu_root(ancestor) {
                return ancestor.to_path_buf();
            }
        }
    }
    exec_dir.to_path_buf()
}

fn is_kofu_root(dir: &Path) -> bool {
    dir.join("web").is_dir() || dir.join("templates").is_dir()
}

fn is_cargo_target_dir(dir: &Path) -> bool {
    let comps: Vec<_> = dir.components().collect();
    comps.windows(2).any(|w| {
        w[0].as_os_str() == "target"
            && (w[1].as_os_str() == "debug" || w[1].as_os_str() == "release")
    }) || comps.windows(3).any(|w| {
        w[0].as_os_str() == "target"
            && (w[2].as_os_str() == "debug" || w[2].as_os_str() == "release")
    })
}

fn has_gguf_model(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
    })
}

fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".kofu_write_probe_{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Uses `exec_dir` in portable mode if writable; otherwise falls back to the OS user data dir.
pub fn resolve_data_dir(exec_dir: &Path) -> PathBuf {
    if is_dir_writable(exec_dir) {
        return exec_dir.to_path_buf();
    }

    #[cfg(target_os = "windows")]
    {
        let base = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")))
            .unwrap_or_else(|| exec_dir.to_path_buf());
        return base.join("Kofu");
    }

    #[cfg(target_os = "macos")]
    {
        let base = env::var_os("HOME")
            .map(|p| PathBuf::from(p).join("Library").join("Application Support"))
            .unwrap_or_else(|| exec_dir.to_path_buf());
        return base.join("Kofu");
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let base = env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local").join("share")))
            .unwrap_or_else(|| exec_dir.to_path_buf());
        base.join("kofu")
    }
}

/// Loads `.env` files from `EXEC_DIR` and `BASE_DIR` (without overwriting existing env vars).
/// Returns the paths of `.env` files that were loaded.
pub fn load_dotenv_for_paths(paths: &KofuPaths) -> Vec<PathBuf> {
    if paths.exec_dir == paths.base_dir {
        load_dotenv_from(&[paths.exec_dir.as_path()])
    } else {
        load_dotenv_from(&[paths.exec_dir.as_path(), paths.base_dir.as_path()])
    }
}

/// Loads `.env` files from the provided candidate directories in order.
/// Existing environment variables are preserved (`override = false` semantics).
pub fn load_dotenv_from(dirs: &[&Path]) -> Vec<PathBuf> {
    let mut loaded = Vec::new();
    let mut seen = Vec::new();

    for &dir in dirs {
        if seen.iter().any(|d: &PathBuf| d == dir) {
            continue;
        }
        seen.push(dir.to_path_buf());
        let candidate = dir.join(".env");
        if candidate.is_file() && apply_dotenv_file(&candidate).is_ok() {
            loaded.push(candidate);
        }
    }
    loaded
}

fn apply_dotenv_file(path: &Path) -> io::Result<()> {
    let content = fs::read_to_string(path)?;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let val = parse_dotenv_value(raw_val.trim());
        if env::var_os(key).is_none() {
            env::set_var(key, val);
        }
    }
    Ok(())
}

fn parse_dotenv_value(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        return raw[1..raw.len() - 1].to_string();
    }
    // Strip inline `# comment` only when unquoted and preceded by whitespace.
    if let Some(idx) = raw.find(" #") {
        return raw[..idx].trim_end().to_string();
    }
    raw.to_string()
}

/// Prepends `exec_dir/bin` and `exec_dir/native` to the platform dynamic library search path
/// (`PATH` on Windows, `DYLD_LIBRARY_PATH` on macOS, `LD_LIBRARY_PATH` on Linux).
pub fn prepend_library_paths(exec_dir: &Path) {
    #[cfg(target_os = "windows")]
    let (env_name, sep) = ("PATH", ";");
    #[cfg(target_os = "macos")]
    let (env_name, sep) = ("DYLD_LIBRARY_PATH", ":");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let (env_name, sep) = ("LD_LIBRARY_PATH", ":");

    let prefix = format!(
        "{}{}{}",
        exec_dir.join("bin").display(),
        sep,
        exec_dir.join("native").display()
    );
    let updated = match env::var(env_name) {
        Ok(cur) if !cur.is_empty() => format!("{prefix}{sep}{cur}"),
        _ => prefix,
    };
    env::set_var(env_name, updated);
}
