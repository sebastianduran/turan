//! Equipos de agentes: varios agentes trabajando en un mismo proyecto, cada uno con su rol.
//!
//! - Los roles se declaran en `equipo.toml`, en la raíz del proyecto.
//! - Los datos compartidos viven en `<raíz>/.turan/`:
//!   - `mail/`: buzón; un mensaje por archivo, y en `mail/done/` los ya entregados.
//!   - `tasks.json`: tablero de tareas, protegido por `tasks.lock`.
//!   - `state.json`: estado de cada rol, que la interfaz escribe para `turan wait`.
//!   - `roles/<id>.md`: instrucciones de cada rol.
//!   - `worktrees/<id>/`: worktrees de git de los roles con `worktree = true`.
//!
//! Los agentes usan el equipo desde su propia terminal con `turan send`, `turan task` y
//! `turan wait`. La interfaz escribe los mensajes en la pestaña del destinatario cuando
//! este está libre, así que funciona con cualquier agente (claude, codex, gemini…).

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Archivo que define el equipo, en la raíz del proyecto.
pub const FILE: &str = "equipo.toml";
/// Destinatario que representa a la persona que usa turan.
pub const USER: &str = "usuario";
/// Remitente de los mensajes que genera turan.
pub const SYSTEM: &str = "turan";
/// Si `state.json` no se actualiza en este tiempo, la interfaz no está abierta.
pub const STATE_STALE_SECS: u64 = 15;

const RESERVED: &[&str] = &[USER, SYSTEM, "todos", "all"];

fn default_agent() -> String {
    "claude".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// Identificador corto (`ceo`, `cto`…): nombre de la pestaña y destinatario de mensajes.
    pub id: String,
    /// Nombre para mostrar (por defecto, el id en mayúsculas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Id de un harness (`claude`, `codex`, `gemini`…) o una línea de comandos completa.
    #[serde(default = "default_agent")]
    pub agent: String,
    /// Responsabilidades e instrucciones del rol.
    #[serde(default)]
    pub prompt: String,
    /// Carpeta de trabajo relativa a la raíz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Id del rol al que reporta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reports_to: Option<String>,
    /// Trabaja en su propio worktree de git (rama `equipo/<id>`) para no pisar a los demás.
    #[serde(default)]
    pub worktree: bool,
}

impl Role {
    pub fn title(&self) -> String {
        self.title.clone().unwrap_or_else(|| self.id.to_uppercase())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TeamFile {
    /// Nombre del workspace (por defecto, el de la carpeta).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Objetivo del equipo; se le da al rol que dirige.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, rename = "role")]
    pub roles: Vec<Role>,
}

#[derive(Debug, Clone)]
pub struct Team {
    pub root: PathBuf,
    pub file: TeamFile,
}

/// Plantilla de `turan team init`.
pub const TEMPLATE: &str = r#"# Equipo de agentes de turan. Ábrelo con `turan team up`.
# Cada [[role]] es un agente en su propia pestaña.

# name = "empresa"   # nombre del workspace (por defecto, el de la carpeta)
goal = "Describe aquí el objetivo del proyecto: qué hay que construir y para quién."

[[role]]
id = "ceo"
title = "CEO"
agent = "claude"     # claude, codex, gemini, qwen, opencode… o un comando completo
prompt = """
Diriges el equipo. Conviertes el objetivo en tareas concretas, las repartes y revisas
el resultado. No escribes código: delegas y decides.
"""

[[role]]
id = "cto"
title = "CTO"
agent = "claude"
reports_to = "ceo"
worktree = true      # trabaja en su propia rama (equipo/cto)
prompt = """
Responsable técnico: arquitectura, código y pruebas. Divide el trabajo técnico en pasos
pequeños, impleméntalo y confirma que funciona antes de darlo por terminado.
"""

[[role]]
id = "cmo"
title = "CMO"
agent = "claude"
reports_to = "ceo"
cwd = "marketing"
prompt = """
Responsable de producto y comunicación: propuesta de valor, textos de la web,
documentación para usuarios y plan de lanzamiento.
"""
"#;

impl Team {
    /// Carpeta del equipo: `TURAN_TEAM`, o la más cercana hacia arriba que tenga `equipo.toml`.
    pub fn locate(start: &Path) -> Option<PathBuf> {
        if let Some(t) = std::env::var_os("TURAN_TEAM").map(PathBuf::from) {
            if t.join(FILE).is_file() {
                return Some(t);
            }
        }
        start
            .ancestors()
            .find(|d| d.join(FILE).is_file())
            .map(Path::to_path_buf)
    }

    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("no se pudo leer {}", path.display()))?;
        let file: TeamFile =
            toml::from_str(&text).with_context(|| format!("{} no es válido", path.display()))?;
        let team = Self {
            root: root.to_path_buf(),
            file,
        };
        team.validate()?;
        Ok(team)
    }

    /// Busca el equipo desde `start` y lo carga.
    pub fn find(start: &Path) -> Result<Self> {
        let Some(root) = Self::locate(start) else {
            bail!(
                "no hay {FILE} en esta carpeta ni en las superiores (créalo con `turan team init`)"
            );
        };
        Self::load(&root)
    }

    fn validate(&self) -> Result<()> {
        let roles = &self.file.roles;
        if roles.is_empty() {
            bail!("{FILE} no tiene roles: añade al menos un bloque [[role]]");
        }
        for (i, r) in roles.iter().enumerate() {
            crate::workspace::validate_name(&r.id)
                .with_context(|| format!("id de rol inválido: '{}'", r.id))?;
            if RESERVED.contains(&r.id.to_lowercase().as_str()) {
                bail!("'{}' está reservado; usa otro id de rol", r.id);
            }
            if roles[..i].iter().any(|o| o.id.eq_ignore_ascii_case(&r.id)) {
                bail!("rol repetido: '{}'", r.id);
            }
            if let Some(b) = &r.reports_to {
                if self.role(b).is_none() {
                    bail!("'{}' reporta a '{b}', que no es un rol del equipo", r.id);
                }
                if b.eq_ignore_ascii_case(&r.id) {
                    bail!("'{}' no puede reportarse a sí mismo", r.id);
                }
            }
            if r.agent.trim().is_empty() {
                bail!("el rol '{}' no tiene agente", r.id);
            }
        }
        Ok(())
    }

    pub fn dir(&self) -> PathBuf {
        self.root.join(".turan")
    }

    pub fn name(&self) -> String {
        self.file
            .name
            .clone()
            .or_else(|| {
                self.root.file_name().map(|s| {
                    s.to_string_lossy()
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
                        .collect()
                })
            })
            .filter(|s: &String| !s.is_empty() && !s.starts_with('.'))
            .unwrap_or_else(|| "equipo".into())
    }

    pub fn role(&self, id: &str) -> Option<&Role> {
        self.file
            .roles
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(id))
    }

    /// Roles que reportan directamente a `id`.
    pub fn reports(&self, id: &str) -> Vec<&Role> {
        self.file
            .roles
            .iter()
            .filter(|r| {
                r.reports_to
                    .as_deref()
                    .is_some_and(|b| b.eq_ignore_ascii_case(id))
            })
            .collect()
    }

    pub fn worktree_path(&self, role: &Role) -> PathBuf {
        self.dir().join("worktrees").join(&role.id)
    }

    /// Carpeta de trabajo del rol.
    pub fn role_cwd(&self, role: &Role) -> PathBuf {
        let base = if role.worktree {
            self.worktree_path(role)
        } else {
            self.root.clone()
        };
        match &role.cwd {
            Some(c) if c.is_absolute() => c.clone(),
            Some(c) => base.join(c),
            None => base,
        }
    }

    pub fn briefing_path(&self, role: &Role) -> PathBuf {
        self.dir().join("roles").join(format!("{}.md", role.id))
    }

    /// Instrucciones completas del rol: quién es, el equipo y cómo coordinarse.
    /// `bin` es la ruta del ejecutable de turan, por si `turan` no está en el PATH del agente
    /// (Claude Code, por ejemplo, rehace el PATH desde el perfil del usuario).
    pub fn briefing(&self, role: &Role, bin: &str) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "# Tu rol: {} ({})\n", role.title(), role.id);
        if !role.prompt.trim().is_empty() {
            let _ = writeln!(s, "{}\n", role.prompt.trim());
        }
        let leads = role.reports_to.is_none();
        if let (true, Some(goal)) = (leads, &self.file.goal) {
            let _ = writeln!(s, "## Objetivo del equipo\n\n{}\n", goal.trim());
        }
        let _ = writeln!(s, "## Equipo\n");
        for r in &self.file.roles {
            let me = if r.id == role.id { " ← tú" } else { "" };
            let boss = r
                .reports_to
                .as_deref()
                .map(|b| format!(", reporta a {b}"))
                .unwrap_or_default();
            let first = r.prompt.trim().lines().next().unwrap_or("").trim();
            let _ = writeln!(s, "- `{}`: {}{boss}{me}. {first}", r.id, r.title());
        }
        let _ = writeln!(s, "- `{USER}`: la persona que supervisa el equipo.\n");

        let _ = writeln!(s, "## Cómo trabajar en equipo\n");
        let _ = writeln!(
            s,
            "Te llegarán mensajes así: `[de ceo] texto`. Atiéndelos y responde con comandos de turan \
             en la terminal (son rápidos y no esperan nada):\n"
        );
        let _ = writeln!(
            s,
            "Si tu terminal no encuentra `turan`, usa la ruta completa entre comillas: \
             `\"{bin}\"` en lugar de `turan`.\n"
        );
        let _ = writeln!(s, "```");
        let _ = writeln!(
            s,
            "turan send <rol> \"mensaje\"             # escribir a otro rol o a {USER}"
        );
        let _ = writeln!(s, "turan task list --mine                  # tus tareas");
        let _ = writeln!(
            s,
            "turan task start <n>                    # empiezas la tarea n"
        );
        let _ = writeln!(
            s,
            "turan task done <n> --note \"resumen\"    # terminada: avisa a quien la pidió"
        );
        let _ = writeln!(
            s,
            "turan task block <n> --note \"qué falta\" # bloqueada: avisa a quien la pidió"
        );
        let reports = self.reports(&role.id);
        if !reports.is_empty() {
            let _ = writeln!(
                s,
                "turan task add \"título\" --to <rol>      # delegar en tu equipo"
            );
            let _ = writeln!(
                s,
                "turan task list                          # tablero completo"
            );
            let _ = writeln!(
                s,
                "turan team status                        # qué hace cada rol"
            );
        }
        let _ = writeln!(s, "```\n");

        let _ = writeln!(s, "## Reglas\n");
        if leads {
            let names: Vec<_> = reports.iter().map(|r| format!("`{}`", r.id)).collect();
            let _ = writeln!(
                s,
                "- Diriges el equipo. Empieza convirtiendo el objetivo en tareas concretas y \
                 asígnalas con `turan task add` a {}.",
                if names.is_empty() {
                    "los roles".to_string()
                } else {
                    names.join(", ")
                }
            );
            let _ = writeln!(
                s,
                "- No hagas el trabajo de los demás: delega, revisa lo que entregan y decide."
            );
            let _ = writeln!(
                s,
                "- Cuando todo esté hecho, o si necesitas una decisión, escribe a `{USER}`."
            );
        } else {
            let boss = role.reports_to.as_deref().unwrap_or(USER);
            let _ = writeln!(
                s,
                "- Al terminar una tarea, márcala con `turan task done` (avisa a `{boss}` solo)."
            );
            let _ = writeln!(
                s,
                "- Si te falta información o dependes de otro rol, pregúntale con `turan send`."
            );
        }
        if !reports.is_empty() && !leads {
            let _ = writeln!(
                s,
                "- Puedes delegar en quienes te reportan con `turan task add`."
            );
        }
        let _ = writeln!(
            s,
            "- Mensajes breves y concretos. No respondas solo para acusar recibo."
        );
        let _ = writeln!(
            s,
            "- `turan task add`, `task done` y `task block` ya avisan solos al otro rol: no \
             mandes además un `turan send` que repita lo mismo, ni escribas `[de …]` en tus \
             mensajes (turan lo añade)."
        );
        let _ = writeln!(
            s,
            "- Tras enviar un mensaje o terminar una tarea, termina tu turno: las respuestas te \
             llegarán como un mensaje nuevo. Usa `turan wait <rol>` solo si de verdad no puedes \
             avanzar sin esa respuesta."
        );
        let cwd = self.role_cwd(role);
        let _ = writeln!(s, "- Tu carpeta de trabajo es `{}`.", cwd.display());
        if role.worktree {
            let _ = writeln!(
                s,
                "- Trabajas en tu propia rama de git (`equipo/{}`). Haz commits en ella; no \
                 cambies de rama ni toques los worktrees de otros.",
                role.id
            );
        }
        s
    }
}

// ─────────────────────────────── buzón ───────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub id: String,
    pub ts: u64,
    pub from: String,
    pub to: String,
    pub text: String,
}

impl Message {
    /// Texto que se escribe en la pestaña del destinatario.
    pub fn render(&self) -> String {
        let text: String = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("[de {}] {text}", self.from)
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    (now_millis() / 1000) as u64
}

fn mail_dir(dir: &Path) -> PathBuf {
    dir.join("mail")
}

/// Escribe `content` en `path` de forma atómica (archivo temporal + rename).
fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let tmp = path.with_extension(format!(
        "tmp{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

/// Crea `.turan/` con un `.gitignore` propio para que nada de ahí acabe en el repositorio.
pub fn ensure_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("no se pudo crear {}", dir.display()))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(ignore, "*\n")?;
    }
    Ok(())
}

/// Deja un mensaje en el buzón; la interfaz lo entrega cuando el destinatario está libre.
pub fn send(dir: &Path, from: &str, to: &str, text: &str) -> Result<Message> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let text = text.trim();
    if text.is_empty() {
        bail!("el mensaje está vacío");
    }
    ensure_dir(dir)?;
    let mail = mail_dir(dir);
    std::fs::create_dir_all(&mail)?;
    let ms = now_millis();
    let id = format!(
        "{ms:013}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let msg = Message {
        id: id.clone(),
        ts: (ms / 1000) as u64,
        from: from.into(),
        to: to.to_lowercase(),
        text: text.into(),
    };
    write_atomic(
        &mail.join(format!("{id}.json")),
        serde_json::to_string(&msg)?.as_bytes(),
    )?;
    Ok(msg)
}

/// Mensajes sin entregar, del más antiguo al más reciente.
pub fn pending(dir: &Path) -> Vec<Message> {
    let Ok(entries) = std::fs::read_dir(mail_dir(dir)) else {
        return Vec::new();
    };
    let mut out: Vec<Message> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str(&t).ok())
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Pasa el mensaje a `mail/done/`.
pub fn mark_delivered(dir: &Path, msg: &Message) -> Result<()> {
    let mail = mail_dir(dir);
    let done = mail.join("done");
    std::fs::create_dir_all(&done)?;
    let name = format!("{}.json", msg.id);
    std::fs::rename(mail.join(&name), done.join(&name))?;
    Ok(())
}

/// Últimos `n` mensajes ya entregados a `to`, del más reciente al más antiguo.
pub fn delivered_to(dir: &Path, to: &str, n: usize) -> Vec<Message> {
    let Ok(entries) = std::fs::read_dir(mail_dir(dir).join("done")) else {
        return Vec::new();
    };
    let mut names: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    names.sort();
    names
        .iter()
        .rev()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .filter_map(|t| serde_json::from_str::<Message>(&t).ok())
        .filter(|m| m.to == to)
        .take(n)
        .collect()
}

/// Borra los mensajes pendientes de `from` (los avisos de arranque de una sesión anterior).
pub fn clear_pending_from(dir: &Path, from: &str) {
    for m in pending(dir).into_iter().filter(|m| m.from == from) {
        let _ = std::fs::remove_file(mail_dir(dir).join(format!("{}.json", m.id)));
    }
}

// ─────────────────────────────── tareas ───────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Todo,
    Doing,
    Done,
    Blocked,
}

impl TaskStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "pendiente",
            Self::Doing => "en curso",
            Self::Done => "hecha",
            Self::Blocked => "bloqueada",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: u32,
    pub title: String,
    /// Quién la creó (y a quién se avisa al terminarla).
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created: u64,
    pub updated: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Board {
    #[serde(default)]
    pub next: u32,
    #[serde(default)]
    pub tasks: Vec<Task>,
}

impl Board {
    pub fn get_mut(&mut self, id: u32) -> Result<&mut Task> {
        self.tasks
            .iter_mut()
            .find(|t| t.id == id)
            .with_context(|| format!("no existe la tarea {id}"))
    }

    pub fn add(&mut self, title: &str, from: &str, to: Option<&str>) -> Task {
        self.next = self
            .next
            .max(self.tasks.iter().map(|t| t.id).max().unwrap_or(0))
            + 1;
        let now = now_secs();
        let t = Task {
            id: self.next,
            title: title.trim().into(),
            from: from.into(),
            to: to.map(str::to_lowercase),
            status: TaskStatus::Todo,
            note: None,
            created: now,
            updated: now,
        };
        self.tasks.push(t.clone());
        t
    }
}

fn board_path(dir: &Path) -> PathBuf {
    dir.join("tasks.json")
}

pub fn read_board(dir: &Path) -> Result<Board> {
    match std::fs::read_to_string(board_path(dir)) {
        Ok(t) => serde_json::from_str(&t).context("tasks.json no es válido"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Board::default()),
        Err(e) => Err(e.into()),
    }
}

/// Modifica el tablero con un candado, para que varios agentes puedan usarlo a la vez.
pub fn with_board<R>(dir: &Path, f: impl FnOnce(&mut Board) -> Result<R>) -> Result<R> {
    ensure_dir(dir)?;
    let lock = dir.join("tasks.lock");
    let mut tries = 0;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Un candado de hace más de 10 s es de un proceso que murió.
                let old = std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(10));
                if old {
                    let _ = std::fs::remove_file(&lock);
                    continue;
                }
                tries += 1;
                if tries > 250 {
                    bail!("el tablero está bloqueado ({})", lock.display());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    }
    let result = (|| {
        let mut board = read_board(dir)?;
        let r = f(&mut board)?;
        write_atomic(
            &board_path(dir),
            serde_json::to_string_pretty(&board)?.as_bytes(),
        )?;
        Ok(r)
    })();
    let _ = std::fs::remove_file(&lock);
    result
}

// ─────────────────────────────── estado ───────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RoleState {
    /// `trabajando`, `espera input`, `inactivo`, `sin agente` o `cerrado`.
    pub status: String,
    /// Cuándo pasó a `inactivo` por última vez.
    #[serde(default)]
    pub idle_since: u64,
    /// Cuándo recibió su último mensaje.
    #[serde(default)]
    pub delivered_at: u64,
}

impl RoleState {
    pub fn is_idle(&self) -> bool {
        self.status == crate::AgentStatus::Idle.label()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TeamState {
    pub updated: u64,
    #[serde(default)]
    pub roles: BTreeMap<String, RoleState>,
}

impl TeamState {
    /// La interfaz lo actualizó hace poco (está abierta con este equipo).
    pub fn is_live(&self) -> bool {
        now_secs().saturating_sub(self.updated) <= STATE_STALE_SECS
    }
}

pub fn read_state(dir: &Path) -> TeamState {
    std::fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn write_state(dir: &Path, st: &TeamState) -> Result<()> {
    ensure_dir(dir)?;
    write_atomic(
        &dir.join("state.json"),
        serde_json::to_string_pretty(st)?.as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("turan-team-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn template_is_valid() {
        let d = tmp("tpl");
        std::fs::write(d.join(FILE), TEMPLATE).unwrap();
        let t = Team::load(&d).unwrap();
        assert_eq!(t.file.roles.len(), 3);
        assert_eq!(t.reports("ceo").len(), 2);
        assert_eq!(
            t.role_cwd(t.role("cto").unwrap()),
            d.join(".turan/worktrees/cto")
        );
        assert_eq!(t.role_cwd(t.role("cmo").unwrap()), d.join("marketing"));
        let b = t.briefing(t.role("ceo").unwrap(), "/opt/turan");
        assert!(b.contains("\"/opt/turan\""));
        assert!(b.contains("Objetivo del equipo"));
        assert!(b.contains("turan task add"));
        let b = t.briefing(t.role("cmo").unwrap(), "turan");
        assert!(!b.contains("Objetivo del equipo"));
        assert!(b.contains("avisa a `ceo`"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rejects_bad_teams() {
        let d = tmp("bad");
        for (text, why) in [
            ("[[role]]\nid = \"a\"\nreports_to = \"x\"", "no es un rol"),
            ("[[role]]\nid = \"a\"\n[[role]]\nid = \"A\"", "repetido"),
            ("[[role]]\nid = \"usuario\"", "reservado"),
            ("goal = \"x\"", "no tiene roles"),
            ("[[role]]\nid = \"a\"\nrol = \"x\"", "no es válido"),
        ] {
            std::fs::write(d.join(FILE), text).unwrap();
            let err = format!("{:#}", Team::load(&d).unwrap_err());
            assert!(err.contains(why), "{text}: {err}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mail_roundtrip() {
        let d = tmp("mail");
        let a = send(&d, "ceo", "CTO", "haz el\n login").unwrap();
        let b = send(&d, SYSTEM, "cmo", "hola").unwrap();
        assert!(send(&d, "ceo", "cto", "  ").is_err());
        let p = pending(&d);
        assert_eq!(p, vec![a.clone(), b]);
        assert_eq!(a.to, "cto");
        assert_eq!(a.render(), "[de ceo] haz el login");
        mark_delivered(&d, &a).unwrap();
        clear_pending_from(&d, SYSTEM);
        assert!(pending(&d).is_empty());
        assert!(d.join("mail/done").join(format!("{}.json", a.id)).exists());
        assert!(d.join(".gitignore").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn board_concurrent() {
        let d = tmp("board");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let d = d.clone();
                std::thread::spawn(move || {
                    with_board(&d, |b| Ok(b.add(&format!("t{i}"), "ceo", Some("cto")).id)).unwrap()
                })
            })
            .collect();
        let mut ids: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        assert_eq!(ids, (1..=8).collect::<Vec<_>>());
        with_board(&d, |b| {
            b.get_mut(3)?.status = TaskStatus::Done;
            Ok(())
        })
        .unwrap();
        let b = read_board(&d).unwrap();
        assert_eq!(b.tasks.len(), 8);
        assert_eq!(
            b.tasks.iter().find(|t| t.id == 3).unwrap().status,
            TaskStatus::Done
        );
        assert!(with_board(&d, |b| b.get_mut(99).map(|_| ())).is_err());
        assert!(!d.join("tasks.lock").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
