//! Configuración de usuario en `<config_dir>/config.toml`.

use crate::harness::{self, Harness};
use crate::paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Precio de un modelo en USD por millón de tokens (para estimar costes en `turan usage`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Shell a usar. Vacío = autodetección (Git Bash > pwsh > powershell en Windows; $SHELL en Unix).
    pub shell: Option<String>,
    pub shell_args: Vec<String>,
    /// Tecla prefijo, se usa con Ctrl (por defecto Ctrl+A, como screen).
    pub prefix: char,
    /// Líneas de historial por panel.
    pub scrollback: usize,
    pub sidebar: bool,
    pub sidebar_width: u16,
    /// Intervalo de escaneo de agentes en ms.
    pub poll_ms: u64,
    /// Precios por modelo (clave = nombre exacto o prefijo del modelo).
    pub prices: BTreeMap<String, Price>,
    /// Harnesses extra o que sustituyen a los integrados.
    pub harnesses: Vec<Harness>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shell: None,
            shell_args: Vec::new(),
            prefix: 'a',
            scrollback: 5000,
            sidebar: true,
            sidebar_width: 38,
            poll_ms: 1500,
            prices: BTreeMap::new(),
            harnesses: Vec::new(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        paths::config_dir().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("no se pudo leer {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("config inválida en {}", path.display()))
    }

    /// Escribe la configuración por defecto si no existe. Devuelve la ruta.
    pub fn init() -> Result<PathBuf> {
        let path = Self::path();
        if !path.exists() {
            std::fs::create_dir_all(path.parent().unwrap())?;
            let mut text = toml::to_string_pretty(&Self::default())?;
            text.push_str(
                "\n# Ejemplo de harness propio:\n# [[harnesses]]\n# id = \"mi-agente\"\n# name = \"Mi agente\"\n# command = \"mi-agente --interactive\"\n# bins = [\"mi-agente\"]\n# packages = []\n# waiting_patterns = [\"continue?\"]\n# resume = \"mi-agente --continue\"\n\n# Precios para estimar costes en `turan usage` (USD por millón de tokens):\n# [prices.\"claude-opus-4-1\"]\n# input = 15.0\n# output = 75.0\n# cache_read = 1.5\n# cache_write = 18.75\n",
            );
            std::fs::write(&path, text)?;
        }
        Ok(path)
    }

    pub fn harnesses(&self) -> Vec<Harness> {
        harness::merge(&self.harnesses)
    }

    /// Shell y argumentos efectivos.
    pub fn resolve_shell(&self) -> (String, Vec<String>) {
        if let Some(s) = self.shell.as_ref().filter(|s| !s.is_empty()) {
            return (s.clone(), self.shell_args.clone());
        }
        if let Ok(s) = std::env::var("TURAN_SHELL") {
            return (s, self.shell_args.clone());
        }
        default_shell()
    }
}

#[cfg(windows)]
fn default_shell() -> (String, Vec<String>) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            candidates.push(base.join("Git").join("bin").join("bash.exe"));
            candidates.push(
                base.join("Programs")
                    .join("Git")
                    .join("bin")
                    .join("bash.exe"),
            );
        }
    }
    if let Some(bash) = candidates.into_iter().find(|p| p.exists()) {
        return (
            bash.to_string_lossy().into_owned(),
            vec!["--login".into(), "-i".into()],
        );
    }
    for ps in ["pwsh", "powershell"] {
        if let Ok(p) = which::which(ps) {
            return (p.to_string_lossy().into_owned(), vec!["-NoLogo".into()]);
        }
    }
    ("cmd.exe".into(), Vec::new())
}

#[cfg(not(windows))]
fn default_shell() -> (String, Vec<String>) {
    // Sin $SHELL (p. ej. lanzado desde launchd): el shell por defecto de cada sistema.
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.into());
    (shell, vec!["-l".into()])
}
