//! Estadísticas de uso de modelos, leídas de los registros que cada harness ya guarda en
//! disco. No usa red ni claves.
//!
//! - Claude Code: `~/.claude/projects/**/*.jsonl` (un `usage` por respuesta del modelo).
//! - Codex: `~/.codex/sessions/**/rollout-*.jsonl` (eventos `token_count` y límites del plan).
//! - OpenCode: `~/.local/share/opencode/opencode.db` (SQLite) y `storage/message` (formato antiguo).
//! - Gemini CLI: `~/.gemini/tmp/*/chats/session-*.json`.
//! - Qwen Code: `~/.qwen/projects/*/chats/*.jsonl`.
//!
//! El escáner es incremental: un JSONL que creció solo se lee desde donde se quedó la pasada
//! anterior, y los archivos que no cambiaron no se vuelven a abrir.

use crate::config::Price;
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// ───────────────────────────── modelo de datos ─────────────────────────────

/// Tokens de una o varias peticiones. `input` no incluye la caché; `output` incluye el
/// razonamiento (`reasoning` es la parte de `output` que fue razonamiento).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.reasoning += o.reasoning;
    }

    fn is_zero(&self) -> bool {
        self.total() == 0
    }
}

/// Una petición al modelo.
#[derive(Debug, Clone)]
pub struct Record {
    /// Segundos Unix.
    pub ts: i64,
    pub harness: &'static str,
    pub model: String,
    pub session: String,
    pub cwd: Option<String>,
    pub tokens: Tokens,
    /// Coste que registró el propio harness (USD), si lo registra.
    pub cost: Option<f64>,
    /// Clave para no contar dos veces la misma respuesta (Claude la repite por bloque y al retomar).
    key: Option<String>,
}

/// Uso del límite de un plan (por ahora solo Codex lo registra).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Limit {
    pub harness: String,
    /// `primary` / `secondary` en Codex.
    pub name: String,
    pub used_percent: f64,
    pub window_minutes: Option<u64>,
    /// Segundos Unix en que se reinicia.
    pub resets_at: Option<i64>,
    pub plan: Option<String>,
    /// Cuándo se observó (segundos Unix).
    pub observed_at: i64,
}

impl Limit {
    /// "5 h", "semanal"…
    pub fn window_label(&self) -> String {
        match self.window_minutes {
            Some(10080) => "semanal".into(),
            Some(1440) => "diario".into(),
            Some(m) if m % 60 == 0 => format!("{} h", m / 60),
            Some(m) => format!("{m} min"),
            None => self.name.clone(),
        }
    }

    /// La ventana ya se reinició después de la última observación: el porcentaje no vale.
    pub fn is_stale(&self) -> bool {
        self.resets_at.is_some_and(|r| r <= now())
    }

    /// Porcentaje vigente: 0 si la ventana se reinició desde que se observó.
    pub fn current_percent(&self) -> f64 {
        if self.is_stale() {
            0.0
        } else {
            self.used_percent.clamp(0.0, 100.0)
        }
    }

    /// "se reinicia en 2 h 10 min" o "ya se reinició (12 % el 30-11)".
    pub fn reset_note(&self) -> String {
        match self.resets_at {
            Some(_) if self.is_stale() => {
                let seen = DateTime::from_timestamp(self.observed_at, 0)
                    .map(|d| d.with_timezone(&Local).format("%d-%m").to_string())
                    .unwrap_or_default();
                format!(
                    "ya se reinició ({:.0} % el {seen}, sin datos más recientes)",
                    self.used_percent
                )
            }
            Some(r) => format!("se reinicia {}", fmt_until(r)),
            None => String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Totals {
    pub tokens: Tokens,
    pub requests: u64,
    pub sessions: u64,
    /// Coste conocido (registrado por el harness o calculado con `[prices]`).
    pub cost: f64,
    /// Tokens sin precio conocido: si es > 0, `cost` está incompleto.
    pub unpriced_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRow {
    pub harness: String,
    pub model: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayRow {
    /// `YYYY-MM-DD`, hora local.
    pub date: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRow {
    pub project: String,
    pub harnesses: Vec<String>,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessRow {
    pub harness: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    /// Segundos Unix (inclusive).
    pub since: i64,
    pub until: i64,
    pub total: Totals,
    pub harnesses: Vec<HarnessRow>,
    pub models: Vec<ModelRow>,
    pub days: Vec<DayRow>,
    pub projects: Vec<ProjectRow>,
    pub limits: Vec<Limit>,
    /// Problemas al leer alguna fuente (no impiden el resto).
    pub errors: Vec<String>,
}

/// Una conversación de un agente, para listarla y retomarla.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub harness: String,
    /// Id con el que el harness la retoma.
    pub id: String,
    /// Título que le puso el harness o el usuario; si no, su primer mensaje.
    pub title: String,
    /// Carpeta raíz de la sesión (`None` si el harness no la registra, como Gemini).
    pub cwd: Option<String>,
    /// Últimos dos componentes de `cwd`.
    pub project: String,
    /// Primera y última petición (segundos Unix).
    pub started: i64,
    pub updated: i64,
    /// Modelo con más tokens.
    pub model: String,
    pub tokens: Tokens,
    pub requests: u64,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
}

impl SessionInfo {
    /// Todas las palabras de `query` aparecen (sin distinguir mayúsculas) en el agente,
    /// título, proyecto, carpeta, modelo, id o mensajes.
    pub fn matches(&self, query: &str) -> bool {
        let hay = [
            Some(self.harness.as_str()),
            Some(self.title.as_str()),
            Some(self.project.as_str()),
            self.cwd.as_deref(),
            Some(self.model.as_str()),
            Some(self.id.as_str()),
            self.first_prompt.as_deref(),
            self.last_prompt.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|w| hay.contains(w))
    }

    /// Principio del id, suficiente para `turan resume`.
    pub fn short_id(&self) -> &str {
        let end = self
            .id
            .char_indices()
            .nth(8)
            .map_or(self.id.len(), |(i, _)| i);
        &self.id[..end]
    }

    /// ¿Lo designa `key`? (`id`, principio del id o `harness:id`).
    pub fn is(&self, key: &str) -> bool {
        let (h, id) = match key.split_once(':') {
            Some((h, id)) if !h.is_empty() && !id.is_empty() => (Some(h), id),
            _ => (None, key),
        };
        h.is_none_or(|h| h.eq_ignore_ascii_case(&self.harness))
            && self.id.to_lowercase().starts_with(&id.to_lowercase())
    }
}

/// "hace 5 min", "hace 3 h", "ayer", "hace 4 d".
pub fn fmt_ago(ts: i64) -> String {
    let m = (now() - ts).max(0) / 60;
    match m {
        0 => "ahora".into(),
        1..=59 => format!("hace {m} min"),
        60..=1439 => format!("hace {} h", m / 60),
        1440..=2879 => "ayer".into(),
        _ => format!("hace {} d", m / 1440),
    }
}

/// Título y mensajes de un archivo de sesión.
#[derive(Debug, Clone, Default)]
struct FileMeta {
    session: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    first_prompt: Option<String>,
    last_prompt: Option<String>,
}

impl FileMeta {
    /// Añade lo leído en una pasada incremental posterior.
    fn merge(&mut self, o: FileMeta) {
        if self.session.is_none() {
            self.session = o.session;
        }
        if self.first_prompt.is_none() {
            self.first_prompt = o.first_prompt;
        }
        for (mine, new) in [
            (&mut self.custom_title, o.custom_title),
            (&mut self.ai_title, o.ai_title),
            (&mut self.last_prompt, o.last_prompt),
        ] {
            if new.is_some() {
                *mine = new;
            }
        }
    }
}

/// Texto de un mensaje del usuario apto como título: sin etiquetas de sistema, en una línea.
fn clean_prompt(s: &str) -> Option<String> {
    // Codex antepone los archivos adjuntos: la petición va tras este encabezado.
    let s = match s.split_once("## My request for Codex:") {
        Some((_, req)) => req,
        None if s.trim_start().starts_with("# Files mentioned by the user") => return None,
        None => s,
    };
    let s = s.trim();
    if s.is_empty()
        || s.starts_with('<')
        || s.starts_with("Caveat:")
        || s.starts_with("[Request interrupted")
        || s.starts_with("# AGENTS.md")
    {
        return None;
    }
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if one.chars().count() > 200 {
        one.chars().take(199).chain(['…']).collect()
    } else {
        one
    })
}

/// Primer texto de un contenido de mensaje: cadena, o lista de partes con `text`.
fn content_text(c: &Value) -> Option<String> {
    match c {
        Value::String(s) => clean_prompt(s),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| {
                p.get("type")
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "text" || t == "input_text")
            })
            .find_map(|p| p.get("text").and_then(Value::as_str).and_then(clean_prompt)),
        _ => None,
    }
}

/// Títulos y mensajes de una línea de Claude (`custom-title`, `ai-title`, `last-prompt`, `user`).
fn claude_meta(line: &str, meta: &mut FileMeta) {
    let field = |k: &str| {
        serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| v.get(k).and_then(Value::as_str).map(str::to_string))
    };
    if line.starts_with("{\"type\":\"custom-title\"") {
        meta.custom_title = field("customTitle").filter(|t| !t.trim().is_empty());
    } else if line.starts_with("{\"type\":\"ai-title\"") {
        meta.ai_title = field("aiTitle").filter(|t| !t.trim().is_empty());
    } else if line.starts_with("{\"type\":\"last-prompt\"") {
        meta.last_prompt = field("lastPrompt").as_deref().and_then(clean_prompt);
    } else if meta.first_prompt.is_none()
        && line.contains("\"type\":\"user\"")
        && !line.contains("\"tool_result\"")
        && !line.contains("\"isMeta\":true")
        && !line.contains("\"isSidechain\":true")
    {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if v.get("type").and_then(Value::as_str) == Some("user") {
                meta.first_prompt = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(content_text);
            }
        }
    }
}

/// Primer mensaje real del usuario en una línea de Qwen.
fn qwen_meta(line: &str, meta: &mut FileMeta) {
    if meta.first_prompt.is_some() || !line.contains("\"type\":\"user\"") {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if v.get("type").and_then(Value::as_str) != Some("user")
        || v.get("provenance").and_then(Value::as_str) == Some("system")
    {
        return;
    }
    if meta.session.is_none() {
        meta.session = s(&v, "sessionId");
    }
    meta.first_prompt = v
        .get("message")
        .and_then(|m| m.get("parts").or_else(|| m.get("content")))
        .and_then(content_text);
}

// ───────────────────────────── rutas ─────────────────────────────

fn home() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn claude_roots() -> Vec<PathBuf> {
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return std::env::split_paths(&v)
            .map(|p| p.join("projects"))
            .collect();
    }
    let h = home();
    vec![
        h.join(".claude").join("projects"),
        h.join(".config").join("claude").join("projects"),
    ]
}

fn codex_roots() -> Vec<PathBuf> {
    let base = env_dir("CODEX_HOME").unwrap_or_else(|| home().join(".codex"));
    vec![base.join("sessions"), base.join("archived_sessions")]
}

fn opencode_dir() -> PathBuf {
    env_dir("XDG_DATA_HOME")
        .unwrap_or_else(|| home().join(".local").join("share"))
        .join("opencode")
}

// ───────────────────────────── archivos ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Claude,
    Codex,
    Qwen,
    /// JSON completo con `messages[].tokens` (Gemini y Qwen antiguo).
    GeminiJson(&'static str),
    OpenCodeJson,
}

impl Kind {
    fn appendable(self) -> bool {
        matches!(self, Kind::Claude | Kind::Codex | Kind::Qwen)
    }

    fn harness(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Qwen => "qwen",
            Kind::GeminiJson(h) => h,
            Kind::OpenCodeJson => "opencode",
        }
    }
}

/// Nombres de conversación de Codex (`session_index.jsonl`: id → `thread_name`).
fn codex_thread_names() -> HashMap<String, String> {
    let base = env_dir("CODEX_HOME").unwrap_or_else(|| home().join(".codex"));
    let mut out = HashMap::new();
    let _ = read_lines(&base.join("session_index.jsonl"), 0, |l| {
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if let (Some(id), Some(name)) = (s(&v, "id"), s(&v, "thread_name")) {
                if !name.trim().is_empty() {
                    out.insert(id, name);
                }
            }
        }
    });
    out
}

/// Contexto de un rollout de Codex que hay que conservar entre lecturas incrementales.
#[derive(Debug, Clone, Default)]
struct CodexCtx {
    model: Option<String>,
    cwd: Option<String>,
    session: String,
    prev_total: Option<[u64; 5]>,
    first_prompt: Option<String>,
}

#[derive(Debug, Default)]
struct FileState {
    len: u64,
    mtime: Option<SystemTime>,
    offset: u64,
    records: Vec<Record>,
    codex: CodexCtx,
    limits: Vec<Limit>,
    meta: FileMeta,
}

struct Job {
    path: PathBuf,
    kind: Kind,
    len: u64,
    mtime: Option<SystemTime>,
    offset: u64,
    codex: CodexCtx,
}

struct Parsed {
    path: PathBuf,
    from_start: bool,
    len: u64,
    mtime: Option<SystemTime>,
    offset: u64,
    records: Vec<Record>,
    codex: CodexCtx,
    limits: Vec<Limit>,
    meta: FileMeta,
}

/// Lista recursiva de archivos con cierta extensión (profundidad limitada).
fn walk(dir: &Path, ext: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            if depth > 0 {
                walk(&p, ext, depth - 1, out);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

/// `<root>/*/chats/*.<ext>`
fn chats(root: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let c = e.path().join("chats");
        if c.is_dir() {
            walk(&c, ext, 0, out);
        }
    }
}

fn discover() -> Vec<(PathBuf, Kind)> {
    let mut all = Vec::new();
    let mut tmp = Vec::new();
    for r in claude_roots() {
        walk(&r, "jsonl", 4, &mut tmp);
    }
    all.extend(tmp.drain(..).map(|p| (p, Kind::Claude)));
    for r in codex_roots() {
        walk(&r, "jsonl", 4, &mut tmp);
    }
    all.extend(tmp.drain(..).map(|p| (p, Kind::Codex)));
    let h = home();
    chats(&h.join(".qwen").join("projects"), "jsonl", &mut tmp);
    all.extend(tmp.drain(..).map(|p| (p, Kind::Qwen)));
    chats(&h.join(".qwen").join("tmp"), "json", &mut tmp);
    all.extend(tmp.drain(..).map(|p| (p, Kind::GeminiJson("qwen"))));
    chats(&h.join(".gemini").join("tmp"), "json", &mut tmp);
    all.extend(tmp.drain(..).map(|p| (p, Kind::GeminiJson("gemini"))));
    walk(
        &opencode_dir().join("storage").join("message"),
        "json",
        1,
        &mut tmp,
    );
    all.extend(tmp.drain(..).map(|p| (p, Kind::OpenCodeJson)));
    all
}

// ───────────────────────────── utilidades de parseo ─────────────────────────────

fn parse_ts(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}

fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Lee líneas completas desde `offset`. Devuelve el offset tras la última línea completa.
fn read_lines(path: &Path, offset: u64, mut f: impl FnMut(&str)) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut r = BufReader::with_capacity(256 * 1024, file);
    let mut buf = Vec::new();
    let mut pos = offset;
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 || buf.last() != Some(&b'\n') {
            // fin, o línea a medio escribir: se relee en la próxima pasada
            break;
        }
        pos += n as u64;
        if let Ok(line) = std::str::from_utf8(&buf) {
            f(line);
        }
    }
    Ok(pos)
}

fn session_from_path(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// ───────────────────────────── parsers ─────────────────────────────

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    #[serde(rename = "costUSD")]
    cost_usd: Option<f64>,
    message: Option<ClaudeMsg>,
}

#[derive(Deserialize)]
struct ClaudeMsg {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens_details: Option<ClaudeOutDetails>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeOutDetails {
    thinking_tokens: u64,
}

fn parse_claude_line(line: &str, path: &Path, since: i64) -> Option<Record> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let l: ClaudeLine = serde_json::from_str(line).ok()?;
    if l.kind.as_deref() != Some("assistant") {
        return None;
    }
    let ts = parse_ts(l.timestamp.as_deref()?)?;
    if ts < since {
        return None;
    }
    let msg = l.message?;
    let model = msg.model.unwrap_or_default();
    if model.is_empty() || model == "<synthetic>" {
        return None;
    }
    let us = msg.usage?;
    let tokens = Tokens {
        input: us.input_tokens,
        output: us.output_tokens,
        cache_read: us.cache_read_input_tokens,
        cache_write: us.cache_creation_input_tokens,
        reasoning: us.output_tokens_details.map_or(0, |d| d.thinking_tokens),
    };
    if tokens.is_zero() {
        return None;
    }
    let key = match (&msg.id, &l.request_id) {
        (Some(m), Some(r)) => Some(format!("{m}:{r}")),
        (Some(m), None) => Some(m.clone()),
        _ => None,
    };
    Some(Record {
        ts,
        harness: "claude",
        model,
        session: l.session_id.unwrap_or_else(|| session_from_path(path)),
        cwd: l.cwd,
        tokens,
        cost: l.cost_usd.filter(|c| *c > 0.0),
        key,
    })
}

/// Una línea de un rollout de Codex. Actualiza el contexto y puede producir un registro y límites.
fn parse_codex_line(
    line: &str,
    ctx: &mut CodexCtx,
    since: i64,
    out: &mut Vec<Record>,
    limits: &mut Vec<Limit>,
) {
    let is_meta = line.contains("\"session_meta\"");
    let is_turn = line.contains("\"turn_context\"");
    let is_count = line.contains("\"token_count\"");
    let is_prompt = ctx.first_prompt.is_none()
        && line.contains("\"role\":\"user\"")
        && line.contains("\"input_text\"");
    if !(is_meta || is_turn || is_count || is_prompt) {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(p) = v.get("payload") else { return };
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "session_meta" => {
            ctx.session = s(p, "id")
                .or_else(|| s(p, "session_id"))
                .unwrap_or_default();
            ctx.cwd = s(p, "cwd").or(ctx.cwd.take());
            if let Some(m) = s(p, "model") {
                ctx.model = Some(m);
            }
        }
        "response_item"
            if is_prompt
                && p.get("type").and_then(Value::as_str) == Some("message")
                && p.get("role").and_then(Value::as_str) == Some("user") =>
        {
            ctx.first_prompt = p.get("content").and_then(content_text);
        }
        "turn_context" => {
            if let Some(m) = s(p, "model") {
                ctx.model = Some(m);
            }
            if let Some(c) = s(p, "cwd") {
                ctx.cwd = Some(c);
            }
        }
        "event_msg" if p.get("type").and_then(Value::as_str) == Some("token_count") => {
            let Some(ts) = v
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_ts)
            else {
                return;
            };
            if let Some(rl) = p.get("rate_limits").filter(|r| r.is_object()) {
                let plan = s(rl, "plan_type");
                for name in ["primary", "secondary"] {
                    let Some(w) = rl.get(name).filter(|w| w.is_object()) else {
                        continue;
                    };
                    let Some(pct) = w.get("used_percent").and_then(Value::as_f64) else {
                        continue;
                    };
                    limits.push(Limit {
                        harness: "codex".into(),
                        name: name.into(),
                        used_percent: pct,
                        window_minutes: w.get("window_minutes").and_then(Value::as_u64),
                        resets_at: w.get("resets_at").and_then(Value::as_i64),
                        plan: plan.clone(),
                        observed_at: ts,
                    });
                }
            }
            let Some(info) = p.get("info").filter(|i| i.is_object()) else {
                return;
            };
            let arr = |o: Option<&Value>| -> Option<[u64; 5]> {
                let o = o?;
                Some([
                    u(o, "input_tokens"),
                    u(o, "cached_input_tokens"),
                    u(o, "cache_write_input_tokens"),
                    u(o, "output_tokens"),
                    u(o, "reasoning_output_tokens"),
                ])
            };
            let total = arr(info.get("total_token_usage"));
            let last = arr(info.get("last_token_usage"));
            // Delta del total acumulado: evita contar dos veces eventos repetidos.
            let delta = match (total, ctx.prev_total) {
                (Some(t), Some(prev)) if t == prev => None,
                (Some(t), Some(prev)) if t.iter().zip(prev).all(|(a, b)| *a >= b) => {
                    Some(std::array::from_fn(|i| t[i] - prev[i]))
                }
                _ => last.or(total),
            };
            if total.is_some() {
                ctx.prev_total = total;
            }
            let Some([input, cached, cache_write, output, reasoning]) = delta else {
                return;
            };
            if ts < since {
                return;
            }
            let tokens = Tokens {
                input: input.saturating_sub(cached),
                output,
                cache_read: cached,
                cache_write,
                reasoning,
            };
            if tokens.is_zero() {
                return;
            }
            out.push(Record {
                ts,
                harness: "codex",
                model: ctx.model.clone().unwrap_or_else(|| "desconocido".into()),
                session: ctx.session.clone(),
                cwd: ctx.cwd.clone(),
                tokens,
                cost: None,
                key: None,
            });
        }
        _ => {}
    }
}

/// Uso al estilo Gemini (`promptTokenCount` incluye la caché; los pensamientos van aparte).
fn gemini_tokens(input: u64, output: u64, cached: u64, thoughts: u64) -> Tokens {
    Tokens {
        input: input.saturating_sub(cached),
        output: output + thoughts,
        cache_read: cached,
        cache_write: 0,
        reasoning: thoughts,
    }
}

fn parse_qwen_line(line: &str, path: &Path, since: i64) -> Option<Record> {
    if !line.contains("\"usageMetadata\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let ts = parse_ts(v.get("timestamp")?.as_str()?)?;
    if ts < since {
        return None;
    }
    let um = v.get("usageMetadata")?;
    let tokens = gemini_tokens(
        u(um, "promptTokenCount"),
        u(um, "candidatesTokenCount"),
        u(um, "cachedContentTokenCount"),
        u(um, "thoughtsTokenCount"),
    );
    if tokens.is_zero() {
        return None;
    }
    Some(Record {
        ts,
        harness: "qwen",
        model: s(&v, "model").unwrap_or_else(|| "desconocido".into()),
        session: s(&v, "sessionId").unwrap_or_else(|| session_from_path(path)),
        cwd: s(&v, "cwd"),
        tokens,
        cost: None,
        key: None,
    })
}

fn parse_gemini_file(
    text: &str,
    path: &Path,
    harness: &'static str,
    since: i64,
    meta: &mut FileMeta,
) -> Vec<Record> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let session = s(&v, "sessionId").unwrap_or_else(|| session_from_path(path));
    meta.session = Some(session.clone());
    if let Some(msgs) = v.get("messages").and_then(Value::as_array) {
        let user = |m: &&Value| m.get("type").and_then(Value::as_str) == Some("user");
        let text = |m: &Value| m.get("content").and_then(content_text);
        meta.first_prompt = msgs.iter().filter(user).find_map(text);
        meta.last_prompt = msgs.iter().rev().filter(user).find_map(text);
    }
    // tmp/<proyecto>/chats/session.json → <proyecto>
    let project = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned());
    let Some(msgs) = v.get("messages").and_then(Value::as_array) else {
        return Vec::new();
    };
    msgs.iter()
        .filter_map(|m| {
            let t = m.get("tokens")?;
            let ts = parse_ts(m.get("timestamp")?.as_str()?)?;
            if ts < since {
                return None;
            }
            let tokens = gemini_tokens(
                u(t, "input"),
                u(t, "output"),
                u(t, "cached"),
                u(t, "thoughts"),
            );
            (!tokens.is_zero()).then(|| Record {
                ts,
                harness,
                model: s(m, "model").unwrap_or_else(|| "desconocido".into()),
                session: session.clone(),
                cwd: project.clone(),
                tokens,
                cost: None,
                key: None,
            })
        })
        .collect()
}

/// Mensaje de OpenCode (mismo JSON en SQLite y en el formato antiguo de archivos).
fn parse_opencode_msg(v: &Value, since: i64) -> Option<Record> {
    if v.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let t = v.get("tokens")?;
    let created_ms = v.get("time")?.get("created")?.as_i64()?;
    let ts = created_ms / 1000;
    if ts < since {
        return None;
    }
    let cache = t.get("cache");
    let reasoning = u(t, "reasoning");
    let tokens = Tokens {
        input: u(t, "input"),
        output: u(t, "output") + reasoning,
        cache_read: cache.map_or(0, |c| u(c, "read")),
        cache_write: cache.map_or(0, |c| u(c, "write")),
        reasoning,
    };
    if tokens.is_zero() {
        return None;
    }
    let model = s(v, "modelID").unwrap_or_else(|| "desconocido".into());
    Some(Record {
        ts,
        harness: "opencode",
        model,
        session: s(v, "sessionID").unwrap_or_default(),
        cwd: v.get("path").and_then(|p| s(p, "cwd")),
        tokens,
        cost: v.get("cost").and_then(Value::as_f64).filter(|c| *c > 0.0),
        key: s(v, "id"),
    })
}

fn run_job(job: Job, since: i64) -> Parsed {
    let from_start = job.offset == 0;
    let mut records = Vec::new();
    let mut limits = Vec::new();
    let mut codex = job.codex;
    let mut offset = job.len;
    let mut meta = FileMeta::default();
    match job.kind {
        Kind::Claude => {
            meta.session = Some(session_from_path(&job.path));
            offset = read_lines(&job.path, job.offset, |l| {
                records.extend(parse_claude_line(l, &job.path, since));
                claude_meta(l, &mut meta);
            })
            .unwrap_or(job.offset);
        }
        Kind::Codex => {
            if from_start {
                codex = CodexCtx {
                    session: session_from_path(&job.path),
                    ..Default::default()
                };
            }
            offset = read_lines(&job.path, job.offset, |l| {
                parse_codex_line(l, &mut codex, since, &mut records, &mut limits);
            })
            .unwrap_or(job.offset);
            meta.session = Some(codex.session.clone());
            meta.first_prompt = codex.first_prompt.clone();
        }
        Kind::Qwen => {
            offset = read_lines(&job.path, job.offset, |l| {
                records.extend(parse_qwen_line(l, &job.path, since));
                qwen_meta(l, &mut meta);
            })
            .unwrap_or(job.offset);
            if meta.session.is_none() {
                meta.session = Some(session_from_path(&job.path));
            }
        }
        Kind::GeminiJson(h) => {
            if let Ok(text) = std::fs::read_to_string(&job.path) {
                records = parse_gemini_file(&text, &job.path, h, since, &mut meta);
            }
        }
        Kind::OpenCodeJson => {
            let mut text = String::new();
            if File::open(&job.path)
                .and_then(|mut f| f.read_to_string(&mut text))
                .is_ok()
            {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    records.extend(parse_opencode_msg(&v, since));
                }
            }
        }
    }
    Parsed {
        path: job.path,
        from_start,
        len: job.len,
        mtime: job.mtime,
        offset,
        records,
        codex,
        limits,
        meta,
    }
}

// ───────────────────────────── escáner ─────────────────────────────

/// Mantiene en memoria los registros desde `since` y los actualiza de forma incremental.
pub struct Scanner {
    since: i64,
    files: HashMap<PathBuf, (Kind, FileState)>,
    /// Claves de Claude ya contadas, con el archivo que las aportó.
    seen: HashMap<String, PathBuf>,
    /// Mensajes de OpenCode por id (la base de datos y los archivos antiguos).
    opencode: HashMap<String, Record>,
    /// Sesiones de OpenCode por id: (título, carpeta).
    opencode_sessions: HashMap<String, (Option<String>, Option<String>)>,
    #[cfg_attr(not(feature = "opencode"), allow(dead_code))]
    opencode_cursor: i64,
    errors: Vec<String>,
}

impl Scanner {
    /// `since`: segundos Unix; lo anterior se ignora.
    pub fn new(since: i64) -> Self {
        Self {
            since,
            files: HashMap::new(),
            seen: HashMap::new(),
            opencode: HashMap::new(),
            opencode_sessions: HashMap::new(),
            opencode_cursor: 0,
            errors: Vec::new(),
        }
    }

    pub fn since(&self) -> i64 {
        self.since
    }

    /// Lee lo nuevo desde la última pasada.
    pub fn refresh(&mut self) {
        self.errors.clear();
        let since_time = SystemTime::UNIX_EPOCH
            + std::time::Duration::from_secs(self.since.max(0) as u64)
            - std::time::Duration::from_secs(86_400);

        let found = discover();
        let present: HashSet<&PathBuf> = found.iter().map(|(p, _)| p).collect();
        let gone: Vec<PathBuf> = self
            .files
            .keys()
            .filter(|p| !present.contains(p))
            .cloned()
            .collect();
        for p in gone {
            self.drop_file(&p);
        }

        let mut jobs = Vec::new();
        for (path, kind) in &found {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            let mtime = meta.modified().ok();
            if mtime.is_some_and(|m| m < since_time) && !self.files.contains_key(path) {
                continue;
            }
            let len = meta.len();
            let (offset, codex) = match self.files.get(path) {
                Some((_, st)) if st.len == len && st.mtime == mtime => continue,
                Some((k, st)) if k.appendable() && len > st.len => (st.offset, st.codex.clone()),
                _ => (0, CodexCtx::default()),
            };
            jobs.push(Job {
                path: path.clone(),
                kind: *kind,
                len,
                mtime,
                offset,
                codex,
            });
        }

        // Archivos grandes primero, repartidos entre hilos.
        jobs.sort_by_key(|j| std::cmp::Reverse(j.len - j.offset.min(j.len)));
        let kinds: HashMap<PathBuf, Kind> = jobs.iter().map(|j| (j.path.clone(), j.kind)).collect();
        for p in parallel(jobs, self.since) {
            let kind = kinds[&p.path];
            self.merge(kind, p);
        }

        self.refresh_opencode_db();
    }

    fn drop_file(&mut self, path: &Path) {
        if let Some((_, st)) = self.files.remove(path) {
            for r in st.records {
                if let Some(k) = r.key {
                    if self.seen.get(&k).is_some_and(|p| p == path) {
                        self.seen.remove(&k);
                    }
                }
            }
        }
        // archivos antiguos de OpenCode: su registro se queda (puede estar también en la base)
    }

    fn merge(&mut self, kind: Kind, p: Parsed) {
        if kind == Kind::OpenCodeJson {
            for r in p.records {
                if let Some(k) = r.key.clone() {
                    self.opencode.entry(k).or_insert(r);
                }
            }
            self.files.insert(
                p.path,
                (
                    kind,
                    FileState {
                        len: p.len,
                        mtime: p.mtime,
                        offset: p.offset,
                        ..Default::default()
                    },
                ),
            );
            return;
        }
        if p.from_start {
            self.drop_file(&p.path);
        }
        let (_, st) = self.files.entry(p.path.clone()).or_insert_with(|| {
            (
                kind,
                FileState {
                    ..Default::default()
                },
            )
        });
        st.len = p.len;
        st.mtime = p.mtime;
        st.offset = p.offset;
        st.codex = p.codex;
        st.meta.merge(p.meta);
        if !p.limits.is_empty() {
            st.limits = p.limits;
        }
        for r in p.records {
            if let Some(k) = &r.key {
                if self.seen.contains_key(k) {
                    continue;
                }
                self.seen.insert(k.clone(), p.path.clone());
            }
            st.records.push(r);
        }
    }

    #[cfg(not(feature = "opencode"))]
    fn refresh_opencode_db(&mut self) {}

    #[cfg(feature = "opencode")]
    fn refresh_opencode_db(&mut self) {
        let db = opencode_dir().join("opencode.db");
        if !db.exists() {
            return;
        }
        let since_ms = self.since.saturating_mul(1000);
        let cursor = self.opencode_cursor.max(since_ms);
        let res = (|| -> rusqlite::Result<i64> {
            use rusqlite::{Connection, OpenFlags};
            let conn = Connection::open_with_flags(
                &db,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(std::time::Duration::from_secs(2))?;
            let mut st = conn.prepare(
                "SELECT time_updated, data FROM message \
                 WHERE time_updated >= ?1 AND data LIKE '%\"tokens\"%'",
            )?;
            let mut rows = st.query([cursor])?;
            let mut max = cursor;
            while let Some(row) = rows.next()? {
                let updated: i64 = row.get(0)?;
                let data: String = row.get(1)?;
                max = max.max(updated);
                if let Ok(v) = serde_json::from_str::<Value>(&data) {
                    if let Some(r) = parse_opencode_msg(&v, self.since) {
                        if let Some(k) = r.key.clone() {
                            self.opencode.insert(k, r);
                        }
                    }
                }
            }
            // Títulos y carpetas (si el esquema no los tiene, se listan sin título).
            if let Ok(mut st) =
                conn.prepare("SELECT id, title, directory FROM session WHERE time_updated >= ?1")
            {
                let mut rows = st.query([cursor])?;
                while let Some(row) = rows.next()? {
                    let id: String = row.get(0)?;
                    let title: Option<String> = row.get(1).ok();
                    let dir: Option<String> = row.get(2).ok();
                    self.opencode_sessions.insert(id, (title, dir));
                }
            }
            Ok(max)
        })();
        match res {
            Ok(max) => self.opencode_cursor = max,
            Err(e) => self
                .errors
                .push(format!("OpenCode ({}): {e}", db.display())),
        }
    }

    fn records(&self) -> impl Iterator<Item = &Record> {
        self.files
            .values()
            .flat_map(|(_, st)| st.records.iter())
            .chain(self.opencode.values())
    }

    fn latest_limits(&self) -> Vec<Limit> {
        let mut best: BTreeMap<(String, String), Limit> = BTreeMap::new();
        for l in self.files.values().flat_map(|(_, st)| st.limits.iter()) {
            let k = (l.harness.clone(), l.name.clone());
            if best.get(&k).is_none_or(|b| b.observed_at < l.observed_at) {
                best.insert(k, l.clone());
            }
        }
        best.into_values().collect()
    }

    /// Sesiones con actividad desde `since`, de la más reciente a la más antigua.
    pub fn sessions(&self) -> Vec<SessionInfo> {
        #[derive(Default)]
        struct Acc<'a> {
            started: i64,
            updated: i64,
            first_cwd: Option<&'a str>,
            dirs: Vec<&'a str>,
            models: HashMap<&'a str, u64>,
            tokens: Tokens,
            requests: u64,
        }
        let mut acc: HashMap<(&str, &str), Acc> = HashMap::new();
        for r in self.records().filter(|r| !r.session.is_empty()) {
            let a = acc.entry((r.harness, r.session.as_str())).or_default();
            if a.requests == 0 || r.ts < a.started {
                a.started = r.ts;
                a.first_cwd = r.cwd.as_deref().or(a.first_cwd);
            }
            a.updated = a.updated.max(r.ts);
            if let Some(c) = r.cwd.as_deref() {
                if !a.dirs.contains(&c) {
                    a.dirs.push(c);
                }
            }
            *a.models.entry(r.model.as_str()).or_default() += r.tokens.total();
            a.tokens.add(&r.tokens);
            a.requests += 1;
        }

        let mut metas: HashMap<(&str, &str), &FileMeta> = HashMap::new();
        for (kind, st) in self.files.values() {
            if let Some(sid) = st.meta.session.as_deref() {
                let e = metas.entry((kind.harness(), sid)).or_insert(&st.meta);
                // Varios archivos para una sesión (subagentes): gana el que tiene título.
                if e.custom_title.is_none() && e.ai_title.is_none() && e.first_prompt.is_none() {
                    *e = &st.meta;
                }
            }
        }
        let codex_names = codex_thread_names();

        let mut out: Vec<SessionInfo> = acc
            .into_iter()
            .map(|((harness, id), a)| {
                let meta = metas.get(&(harness, id)).copied();
                let oc = (harness == "opencode")
                    .then(|| self.opencode_sessions.get(id))
                    .flatten();
                // Gemini guarda un hash del proyecto, no la ruta: solo valen rutas.
                let is_path = |d: &&str| d.contains(['/', '\\']);
                let cwd = if let Some(dir) = oc.and_then(|o| o.1.clone()) {
                    Some(dir)
                } else {
                    a.first_cwd.filter(is_path).map(|first| {
                        a.dirs
                            .iter()
                            .copied()
                            .filter(|d| is_within(first, d))
                            .min_by_key(|d| d.len())
                            .unwrap_or(first)
                            .to_string()
                    })
                };
                let first_prompt = meta.and_then(|m| m.first_prompt.clone());
                let last_prompt = meta.and_then(|m| m.last_prompt.clone());
                let title = meta
                    .and_then(|m| m.custom_title.clone().or_else(|| m.ai_title.clone()))
                    .or_else(|| {
                        (harness == "codex")
                            .then(|| codex_names.get(id).cloned())
                            .flatten()
                    })
                    .or_else(|| oc.and_then(|o| o.0.clone()))
                    .or_else(|| first_prompt.clone())
                    .or_else(|| last_prompt.clone())
                    .unwrap_or_else(|| "(sin título)".into());
                let model = a
                    .models
                    .iter()
                    .max_by_key(|(_, n)| **n)
                    .map(|(m, _)| m.to_string())
                    .unwrap_or_default();
                SessionInfo {
                    harness: harness.to_string(),
                    id: id.to_string(),
                    title,
                    project: cwd
                        .as_deref()
                        .map(short_project)
                        .unwrap_or("(carpeta desconocida)")
                        .to_string(),
                    cwd,
                    started: a.started,
                    updated: a.updated,
                    model,
                    tokens: a.tokens,
                    requests: a.requests,
                    first_prompt,
                    last_prompt,
                }
            })
            .collect();
        out.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
        out
    }

    /// Resumen del periodo `[since, until]` (segundos Unix).
    pub fn summarize(&self, since: i64, until: i64, prices: &BTreeMap<String, Price>) -> Summary {
        let mut total = Agg::default();
        let mut by_harness: BTreeMap<&str, Agg> = BTreeMap::new();
        let mut by_model: BTreeMap<(&str, &str), Agg> = BTreeMap::new();
        let mut by_day: BTreeMap<NaiveDate, Agg> = BTreeMap::new();
        let mut by_project: BTreeMap<String, (Agg, HashSet<&str>)> = BTreeMap::new();
        let mut price_cache: HashMap<&str, Option<Price>> = HashMap::new();

        // Los agentes hacen `cd` a subcarpetas y registran esa carpeta: cada petición se
        // atribuye a la carpeta más alta de su sesión que la contenga (la raíz del proyecto).
        let mut session_dirs: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
        for r in self.records() {
            if let Some(c) = r.cwd.as_deref() {
                let v = session_dirs
                    .entry((r.harness, r.session.as_str()))
                    .or_default();
                if !v.contains(&c) {
                    v.push(c);
                }
            }
        }
        let root_of = |r: &Record| -> Option<String> {
            let c = r.cwd.as_deref()?;
            let root = session_dirs
                .get(&(r.harness, r.session.as_str()))
                .and_then(|dirs| {
                    dirs.iter()
                        .copied()
                        .filter(|d| is_within(c, d))
                        .min_by_key(|d| d.len())
                })
                .unwrap_or(c);
            Some(short_project(root).to_string())
        };

        for r in self.records().filter(|r| r.ts >= since && r.ts <= until) {
            let price = *price_cache
                .entry(r.model.as_str())
                .or_insert_with(|| price_for(prices, &r.model));
            let cost = r.cost.or_else(|| price.map(|p| cost_of(&p, &r.tokens)));
            total.add(r, cost);
            by_harness.entry(r.harness).or_default().add(r, cost);
            by_model
                .entry((r.harness, r.model.as_str()))
                .or_default()
                .add(r, cost);
            if let Some(d) = local_date(r.ts) {
                by_day.entry(d).or_default().add(r, cost);
            }
            let project = root_of(r).unwrap_or_else(|| "(sin carpeta)".to_string());
            let e = by_project.entry(project).or_default();
            e.0.add(r, cost);
            e.1.insert(r.harness);
        }

        let mut harnesses: Vec<HarnessRow> = by_harness
            .into_iter()
            .map(|(h, a)| HarnessRow {
                harness: h.into(),
                totals: a.finish(),
            })
            .collect();
        harnesses.sort_by_key(|h| std::cmp::Reverse(h.totals.tokens.total()));

        let mut models: Vec<ModelRow> = by_model
            .into_iter()
            .map(|((h, m), a)| ModelRow {
                harness: h.into(),
                model: m.into(),
                totals: a.finish(),
            })
            .collect();
        models.sort_by_key(|m| std::cmp::Reverse(m.totals.tokens.total()));

        // Todos los días del periodo, también los que no tienen uso.
        let mut days = Vec::new();
        if let (Some(first), Some(last)) = (local_date(since), local_date(until)) {
            let mut d = first;
            while d <= last && days.len() < 400 {
                days.push(DayRow {
                    date: d.format("%Y-%m-%d").to_string(),
                    totals: by_day.remove(&d).map(Agg::finish).unwrap_or_default(),
                });
                match d.succ_opt() {
                    Some(n) => d = n,
                    None => break,
                }
            }
        }

        let mut projects: Vec<ProjectRow> = by_project
            .into_iter()
            .map(|(p, (a, hs))| {
                let mut harnesses: Vec<String> = hs.into_iter().map(String::from).collect();
                harnesses.sort();
                ProjectRow {
                    project: p,
                    harnesses,
                    totals: a.finish(),
                }
            })
            .collect();
        projects.sort_by_key(|p| std::cmp::Reverse(p.totals.tokens.total()));

        Summary {
            since,
            until,
            total: total.finish(),
            harnesses,
            models,
            days,
            projects,
            limits: self.latest_limits(),
            errors: self.errors.clone(),
        }
    }
}

fn parallel(jobs: Vec<Job>, since: i64) -> Vec<Parsed> {
    if jobs.is_empty() {
        return Vec::new();
    }
    let n = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8)
        .min(jobs.len());
    let queue = std::sync::Mutex::new(jobs.into_iter());
    let out = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..n {
            sc.spawn(|| loop {
                let Some(job) = queue.lock().unwrap().next() else {
                    break;
                };
                let p = run_job(job, since);
                out.lock().unwrap().push(p);
            });
        }
    });
    out.into_inner().unwrap()
}

#[derive(Default)]
struct Agg<'a> {
    tokens: Tokens,
    requests: u64,
    sessions: HashSet<(&'a str, &'a str)>,
    cost: f64,
    unpriced: u64,
}

impl<'a> Agg<'a> {
    fn add(&mut self, r: &'a Record, cost: Option<f64>) {
        self.tokens.add(&r.tokens);
        self.requests += 1;
        self.sessions.insert((r.harness, r.session.as_str()));
        match cost {
            Some(c) => self.cost += c,
            None => self.unpriced += r.tokens.total(),
        }
    }

    fn finish(self) -> Totals {
        Totals {
            tokens: self.tokens,
            requests: self.requests,
            sessions: self.sessions.len() as u64,
            cost: self.cost,
            unpriced_tokens: self.unpriced,
        }
    }
}

/// Precio por nombre exacto, o por el prefijo más largo (sin el proveedor `x/`).
fn price_for(prices: &BTreeMap<String, Price>, model: &str) -> Option<Price> {
    let bare = model.rsplit('/').next().unwrap_or(model);
    prices
        .get(model)
        .or_else(|| prices.get(bare))
        .or_else(|| {
            prices
                .iter()
                .filter(|(k, _)| bare.starts_with(k.as_str()) || model.starts_with(k.as_str()))
                .max_by_key(|(k, _)| k.len())
                .map(|(_, p)| p)
        })
        .copied()
}

fn cost_of(p: &Price, t: &Tokens) -> f64 {
    (t.input as f64 * p.input
        + t.output as f64 * p.output
        + t.cache_read as f64 * p.cache_read
        + t.cache_write as f64 * p.cache_write)
        / 1_000_000.0
}

fn local_date(ts: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(ts, 0).single().map(|d| d.date_naive())
}

/// `1 sesión`, `3 sesiones`.
pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `path` es `dir` o está dentro de él (por componentes, sin distinguir separadores).
fn is_within(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches(['/', '\\']);
    path.len() >= dir.len()
        && path.is_char_boundary(dir.len())
        && path[..dir.len()].eq_ignore_ascii_case(dir)
        && matches!(path[dir.len()..].chars().next(), None | Some('/' | '\\'))
}

/// Últimos dos componentes de la ruta: `D:\code\api` → `code/api`.
fn short_project(cwd: &str) -> &str {
    let t = cwd.trim_end_matches(['/', '\\']);
    let mut cut = t.len();
    let mut seen = 0;
    for (i, c) in t.char_indices().rev() {
        if c == '/' || c == '\\' {
            seen += 1;
            if seen == 2 {
                cut = i + 1;
                break;
            }
        }
    }
    if seen < 2 {
        t
    } else {
        &t[cut..]
    }
}

/// Inicio del día local de hace `days - 1` días (`days = 1` → hoy a las 00:00).
pub fn start_of_days_ago(days: u32) -> i64 {
    let today = Local::now().date_naive();
    let d = today - chrono::Duration::days(days.saturating_sub(1) as i64);
    d.and_hms_opt(0, 0, 0)
        .and_then(|n| Local.from_local_datetime(&n).earliest())
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

pub fn now() -> i64 {
    Local::now().timestamp()
}

/// `$12.34`, `≥$12.34` si hay tokens sin precio, `—` si no hay ninguno.
pub fn fmt_cost(t: &Totals) -> String {
    match (t.cost > 0.0, t.unpriced_tokens > 0) {
        (false, _) => "—".into(),
        (true, false) => format!("${:.2}", t.cost),
        (true, true) => format!("≥${:.2}", t.cost),
    }
}

/// "en 3 d 4 h" / "en 2 h 10 min" hasta `ts` (segundos Unix).
pub fn fmt_until(ts: i64) -> String {
    let mins = (ts - now()).max(0) / 60;
    if mins >= 1440 {
        format!("en {} d {} h", mins / 1440, (mins % 1440) / 60)
    } else {
        format!("en {} h {} min", mins / 60, mins % 60)
    }
}

/// `1234567` → `1,2 M`.
pub fn fmt_tokens(n: u64) -> String {
    let f = n as f64;
    let (v, unit) = match n {
        0..=999 => return n.to_string(),
        1_000..=999_999 => (f / 1e3, "k"),
        1_000_000..=999_999_999 => (f / 1e6, "M"),
        _ => (f / 1e9, "B"),
    };
    let s = if v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    };
    format!("{} {unit}", s.replace('.', ","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_line() {
        let l = r#"{"type":"assistant","timestamp":"2026-12-04T17:50:30.558Z","sessionId":"s1","cwd":"D:\\p\\turan","requestId":"req_1","message":{"model":"claude-opus-5-5","id":"msg_1","usage":{"input_tokens":2,"cache_creation_input_tokens":1702,"cache_read_input_tokens":177903,"output_tokens":399,"output_tokens_details":{"thinking_tokens":143}}}}"#;
        let r = parse_claude_line(l, Path::new("x.jsonl"), 0).unwrap();
        assert_eq!(r.model, "claude-opus-5-5");
        assert_eq!(r.tokens.input, 2);
        assert_eq!(r.tokens.cache_write, 1702);
        assert_eq!(r.tokens.cache_read, 177903);
        assert_eq!(r.tokens.output, 399);
        assert_eq!(r.tokens.reasoning, 143);
        assert_eq!(r.key.as_deref(), Some("msg_1:req_1"));
        // anterior a `since`
        assert!(parse_claude_line(l, Path::new("x.jsonl"), i64::MAX).is_none());
        // líneas de usuario
        assert!(parse_claude_line(r#"{"type":"user","usage":1}"#, Path::new("x"), 0).is_none());
    }

    #[test]
    fn codex_deltas() {
        let mut ctx = CodexCtx::default();
        let mut out = Vec::new();
        let mut lim = Vec::new();
        let turn = r#"{"timestamp":"2026-12-01T04:00:00Z","type":"turn_context","payload":{"model":"gpt-x","cwd":"/w"}}"#;
        let tc = |total_in: u64,
                  cached: u64,
                  out_: u64,
                  last_in: u64,
                  last_cached: u64,
                  last_out: u64| {
            format!(
                r#"{{"timestamp":"2026-12-01T04:58:01Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total_in},"cached_input_tokens":{cached},"output_tokens":{out_},"reasoning_output_tokens":0}},"last_token_usage":{{"input_tokens":{last_in},"cached_input_tokens":{last_cached},"output_tokens":{last_out},"reasoning_output_tokens":0}}}},"rate_limits":{{"primary":{{"used_percent":12.0,"window_minutes":10080,"resets_at":1796233059}},"plan_type":"pro"}}}}}}"#
            )
        };
        parse_codex_line(turn, &mut ctx, 0, &mut out, &mut lim);
        parse_codex_line(
            &tc(100, 40, 10, 100, 40, 10),
            &mut ctx,
            0,
            &mut out,
            &mut lim,
        );
        // repetido: no cuenta
        parse_codex_line(
            &tc(100, 40, 10, 100, 40, 10),
            &mut ctx,
            0,
            &mut out,
            &mut lim,
        );
        parse_codex_line(
            &tc(250, 140, 15, 150, 100, 5),
            &mut ctx,
            0,
            &mut out,
            &mut lim,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].model, "gpt-x");
        assert_eq!(out[0].tokens.input, 60);
        assert_eq!(out[0].tokens.cache_read, 40);
        assert_eq!(out[1].tokens.input, 50);
        assert_eq!(out[1].tokens.cache_read, 100);
        assert_eq!(out[1].tokens.output, 5);
        assert_eq!(lim.last().unwrap().window_label(), "semanal");
        assert_eq!(lim.last().unwrap().plan.as_deref(), Some("pro"));
    }

    #[test]
    fn gemini_and_opencode() {
        let g = r#"{"sessionId":"g1","messages":[{"type":"user","content":"hola gemini","timestamp":"2026-04-06T19:27:00Z"},{"type":"gemini","timestamp":"2026-04-06T19:27:55.425Z","tokens":{"input":8064,"output":440,"cached":64,"thoughts":665,"tool":0,"total":9169},"model":"gemini-3.1-pro-preview"}]}"#;
        let mut gm = FileMeta::default();
        let r = parse_gemini_file(
            g,
            Path::new("/h/.gemini/tmp/proj/chats/s.json"),
            "gemini",
            0,
            &mut gm,
        );
        assert_eq!(gm.session.as_deref(), Some("g1"));
        assert_eq!(gm.first_prompt.as_deref(), Some("hola gemini"));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].tokens.input, 8000);
        assert_eq!(r[0].tokens.output, 1105);
        assert_eq!(r[0].cwd.as_deref(), Some("proj"));

        let o: Value = serde_json::from_str(r#"{"id":"m1","sessionID":"s","role":"assistant","modelID":"m","providerID":"p","cost":0.5,"tokens":{"input":10,"output":5,"reasoning":2,"cache":{"read":3,"write":0}},"time":{"created":1792530917013},"path":{"cwd":"/x"}}"#).unwrap();
        let r = parse_opencode_msg(&o, 0).unwrap();
        assert_eq!(r.tokens.output, 7);
        assert_eq!(r.cost, Some(0.5));
    }

    #[test]
    fn session_titles() {
        let mut m = FileMeta::default();
        for l in [
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"<system-reminder>x</system-reminder>"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":"  arregla   el\nlogin  "}}"#,
            r#"{"type":"user","message":{"role":"user","content":"segundo"}}"#,
            r#"{"type":"ai-title","aiTitle":"Login roto","sessionId":"s"}"#,
            r#"{"type":"last-prompt","lastPrompt":"y los tests","sessionId":"s"}"#,
        ] {
            claude_meta(l, &mut m);
        }
        assert_eq!(m.first_prompt.as_deref(), Some("arregla el login"));
        assert_eq!(m.ai_title.as_deref(), Some("Login roto"));
        assert_eq!(m.last_prompt.as_deref(), Some("y los tests"));
        let mut later = FileMeta::default();
        claude_meta(
            r#"{"type":"custom-title","customTitle":"Mi título","sessionId":"s"}"#,
            &mut later,
        );
        m.merge(later);
        assert_eq!(m.custom_title.as_deref(), Some("Mi título"));
        assert_eq!(m.first_prompt.as_deref(), Some("arregla el login"));

        let mut ctx = CodexCtx::default();
        let (mut out, mut lim) = (Vec::new(), Vec::new());
        for l in [
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"sube la versión"}]}}"#,
        ] {
            parse_codex_line(l, &mut ctx, 0, &mut out, &mut lim);
        }
        assert_eq!(ctx.first_prompt.as_deref(), Some("sube la versión"));

        let mut q = FileMeta::default();
        qwen_meta(
            r#"{"sessionId":"q1","type":"user","provenance":"real_user","message":{"role":"user","parts":[{"text":"crea un script"}]}}"#,
            &mut q,
        );
        assert_eq!(q.session.as_deref(), Some("q1"));
        assert_eq!(q.first_prompt.as_deref(), Some("crea un script"));
    }

    #[test]
    fn within_and_stale_limits() {
        assert!(is_within(r"D:\p\turan\crates\x", r"D:\p\turan"));
        assert!(is_within("/home/a/turan", "/home/a/turan/"));
        assert!(!is_within("/home/a/turan-core", "/home/a/turan"));
        let mut l = Limit {
            harness: "codex".into(),
            name: "primary".into(),
            used_percent: 42.0,
            window_minutes: Some(300),
            resets_at: Some(now() - 10),
            plan: None,
            observed_at: now() - 3600,
        };
        assert!(l.is_stale());
        assert_eq!(l.current_percent(), 0.0);
        assert!(l.reset_note().starts_with("ya se reinició"));
        l.resets_at = Some(now() + 7200);
        assert_eq!(l.current_percent(), 42.0);
        assert!(l.reset_note().starts_with("se reinicia en"));
        assert_eq!(plural(1, "sesión", "sesiones"), "1 sesión");
    }

    #[test]
    fn prices_and_format() {
        let mut p = BTreeMap::new();
        p.insert(
            "claude-opus".to_string(),
            Price {
                input: 15.0,
                output: 75.0,
                cache_read: 1.5,
                cache_write: 18.75,
            },
        );
        assert!(price_for(&p, "claude-opus-4-1").is_some());
        assert!(price_for(&p, "anthropic/claude-opus-4-1").is_some());
        assert!(price_for(&p, "gpt-5").is_none());
        let t = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        assert!((cost_of(&price_for(&p, "claude-opus-4").unwrap(), &t) - 90.0).abs() < 1e-9);
        assert_eq!(fmt_tokens(950), "950");
        assert_eq!(fmt_tokens(1_240_000), "1,2 M");
        assert_eq!(short_project(r"D:\code\api\"), r"code\api");
        assert_eq!(short_project("/x"), "/x");
    }
}
