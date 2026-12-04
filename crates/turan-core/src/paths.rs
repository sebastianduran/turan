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

/// Normaliza una ruta para compararla (separadores, mayúsculas en Windows, barra final).
pub fn normalize(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    s
}
