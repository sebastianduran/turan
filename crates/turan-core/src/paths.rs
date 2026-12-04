//! Rutas de configuración y datos. `TURAN_HOME` lo sobrescribe todo.

use directories::ProjectDirs;
use std::path::{Path, PathBuf};

fn project() -> Option<ProjectDirs> {
    ProjectDirs::from("dev", "turan", "turan")
}

fn home_override() -> Option<PathBuf> {
    std::env::var_os("TURAN_HOME").map(PathBuf::from)
}

pub fn config_dir() -> PathBuf {
    home_override()
        .or_else(|| project().map(|d| d.config_dir().to_path_buf()))
        .unwrap_or_else(|| PathBuf::from(".turan"))
}

pub fn data_dir() -> PathBuf {
    home_override()
        .or_else(|| project().map(|d| d.data_dir().to_path_buf()))
        .unwrap_or_else(|| PathBuf::from(".turan"))
}

pub fn workspaces_dir() -> PathBuf {
    config_dir().join("workspaces")
}

pub fn events_file() -> PathBuf {
    data_dir().join("events.jsonl")
}

/// Normaliza una ruta para compararla: separadores, barra final, mayúsculas donde el sistema
/// de archivos no las distingue (Windows y macOS) y, en macOS, el prefijo `/private` de
/// `/tmp`, `/var` y `/etc` (el kernel da la ruta real; el shell, el enlace simbólico).
pub fn normalize(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if cfg!(target_os = "macos") {
        s = strip_private(&s).to_string();
    }
    if cfg!(any(windows, target_os = "macos")) {
        s = s.to_lowercase();
    }
    s
}

/// `/private/tmp/x` → `/tmp/x` (solo los tres enlaces del sistema de macOS).
fn strip_private(s: &str) -> &str {
    match s.strip_prefix("/private") {
        Some(rest)
            if ["/tmp", "/var", "/etc"]
                .iter()
                .any(|d| rest == *d || rest.starts_with(&format!("{d}/"))) =>
        {
            rest
        }
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_private_links() {
        assert_eq!(strip_private("/private/tmp/x"), "/tmp/x");
        assert_eq!(strip_private("/private/var"), "/var");
        assert_eq!(strip_private("/private/varx/y"), "/private/varx/y");
        assert_eq!(strip_private("/private/home"), "/private/home");
        assert_eq!(strip_private("/tmp"), "/tmp");
    }
}
