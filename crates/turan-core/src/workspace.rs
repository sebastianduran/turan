//! Workspaces: un directorio raíz + pestañas (cada una con su cwd y comando opcional).
//! Se guardan como TOML en `<config_dir>/workspaces/<nombre>.toml`.

use crate::paths;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TabSpec {
    pub name: String,
    /// Relativo a la raíz del workspace, o absoluto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Comando que se escribe en el shell al abrir (p. ej. `claude`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Si existe, la pestaña se divide y el segundo panel ejecuta este comando ("" = solo shell).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<String>,
    /// Rol del equipo que ocupa la pestaña (ver [`crate::team`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl TabSpec {
    pub fn shell(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            cwd: None,
            command: None,
            split: None,
            role: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Workspace {
    pub name: String,
    pub root: PathBuf,
    #[serde(default)]
    pub tabs: Vec<TabSpec>,
    /// Variables de entorno extra para todos los paneles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Raíz del equipo (carpeta con `equipo.toml`) si el workspace es un equipo de agentes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<PathBuf>,
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || name.starts_with('.')
    {
        bail!("nombre de workspace inválido: '{name}' (usa letras, números, - _ .)");
    }
    Ok(())
}

impl Workspace {
    pub fn new(name: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            root: root.into(),
            tabs: Vec::new(),
            env: BTreeMap::new(),
            team: None,
        }
    }

    pub fn file(name: &str) -> PathBuf {
        paths::workspaces_dir().join(format!("{name}.toml"))
    }

    pub fn exists(name: &str) -> bool {
        Self::file(name).exists()
    }

    pub fn load(name: &str) -> Result<Self> {
        validate_name(name)?;
        let path = Self::file(name);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("el workspace '{name}' no existe ({})", path.display()))?;
        toml::from_str(&text).with_context(|| format!("workspace inválido: {}", path.display()))
    }

    pub fn save(&self) -> Result<PathBuf> {
        validate_name(&self.name)?;
        let path = Self::file(&self.name);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(path)
    }

    pub fn delete(name: &str) -> Result<()> {
        validate_name(name)?;
        std::fs::remove_file(Self::file(name)).with_context(|| format!("no existe '{name}'"))
    }

    pub fn list() -> Result<Vec<Workspace>> {
        let dir = paths::workspaces_dir();
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(out);
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("toml") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&p) {
                if let Ok(ws) = toml::from_str::<Workspace>(&text) {
                    out.push(ws);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Busca el workspace cuya raíz contiene `dir` (la más específica).
    pub fn find_for_dir(dir: &Path) -> Option<Workspace> {
        let d = paths::normalize(dir);
        Self::list()
            .ok()?
            .into_iter()
            .filter(|w| {
                let r = paths::normalize(&w.root);
                d == r || d.starts_with(&format!("{r}/"))
            })
            .max_by_key(|w| w.root.as_os_str().len())
    }

    pub fn tab_cwd(&self, tab: &TabSpec) -> PathBuf {
        match &tab.cwd {
            Some(c) if c.is_absolute() => c.clone(),
            Some(c) => self.root.join(c),
            None => self.root.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(validate_name("api-backend_2").is_ok());
        assert!(validate_name("../etc").is_err());
        assert!(validate_name("").is_err());
    }

    #[test]
    fn roundtrip() {
        let mut ws = Workspace::new("demo", "/tmp/demo");
        ws.tabs.push(TabSpec {
            name: "agente".into(),
            cwd: Some("api".into()),
            command: Some("claude".into()),
            split: Some(String::new()),
            role: Some("cto".into()),
        });
        ws.team = Some("/tmp/demo".into());
        let text = toml::to_string_pretty(&ws).unwrap();
        let back: Workspace = toml::from_str(&text).unwrap();
        assert_eq!(ws, back);
        assert_eq!(
            back.tab_cwd(&back.tabs[0]),
            PathBuf::from("/tmp/demo").join("api")
        );
    }
}
