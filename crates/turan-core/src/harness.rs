//! Registro de harnesses (CLIs de agentes). Ampliable desde `config.toml`
//! con bloques `[[harnesses]]`; un `id` repetido sobrescribe el integrado.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Harness {
    /// Identificador corto y estable (`claude`, `codex`…).
    pub id: String,
    /// Nombre para mostrar.
    pub name: String,
    /// Línea de comandos con la que se lanza desde turan.
    pub command: String,
    /// Nombres de ejecutable (sin extensión) que identifican al proceso.
    #[serde(default)]
    pub bins: Vec<String>,
    /// Subcadenas de argv que lo identifican cuando corre bajo node/bun/python.
    #[serde(default)]
    pub packages: Vec<String>,
    /// Textos en pantalla que indican que el agente espera una respuesta.
    #[serde(default)]
    pub waiting_patterns: Vec<String>,
    /// Subcadenas (en ruta o argv) que descartan el proceso: apps de escritorio, servidores internos…
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Comando que retoma la última conversación de la carpeta actual (`claude --continue`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Comando que bifurca la última conversación en una nueva, sin tocar la original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<String>,
    /// Retoma una sesión concreta; `{id}` se sustituye por su id (`claude --resume {id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
    /// Bifurca una sesión concreta en una nueva (`claude --resume {id} --fork-session`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_id: Option<String>,
}

/// Intérpretes bajo los que suelen correr los agentes; solo en ellos se miran los argumentos.
const INTERPRETERS: &[&str] = &[
    "node", "bun", "deno", "python", "python3", "py", "pythonw", "uv", "uvx", "pipx", "npx", "tsx",
];

fn stem(s: &str) -> String {
    let base = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let base = base.to_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1", ".js", ".mjs", ".cjs", ".py"] {
        if let Some(b) = base.strip_suffix(ext) {
            return b.to_string();
        }
    }
    base
}

impl Harness {
    fn new(id: &str, name: &str, command: &str, bins: &[&str], packages: &[&str]) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            command: command.into(),
            bins: bins.iter().map(|s| s.to_string()).collect(),
            packages: packages.iter().map(|s| s.to_string()).collect(),
            waiting_patterns: Vec::new(),
            exclude: Vec::new(),
            resume: None,
            fork: None,
            resume_id: None,
            fork_id: None,
        }
    }

    fn by_id(mut self, resume: &str, fork: Option<&str>) -> Self {
        self.resume_id = Some(resume.into());
        self.fork_id = fork.map(Into::into);
        self
    }

    /// Comando que retoma (o bifurca, con `fork`) la sesión `id`, si el harness lo permite.
    pub fn session_command(&self, id: &str, fork: bool) -> Option<String> {
        let t = if fork { &self.fork_id } else { &self.resume_id };
        t.as_ref().map(|t| t.replace("{id}", id))
    }

    fn resuming(mut self, resume: &str, fork: Option<&str>) -> Self {
        self.resume = Some(resume.into());
        self.fork = fork.map(Into::into);
        self
    }

    fn excluding(mut self, patterns: &[&str]) -> Self {
        self.exclude = patterns.iter().map(|s| s.to_string()).collect();
        self
    }

    fn is_excluded(&self, process_name: &str, argv: &[String]) -> bool {
        if self.exclude.is_empty() {
            return false;
        }
        let hay = std::iter::once(process_name)
            .chain(argv.iter().map(String::as_str))
            .map(|a| a.replace('\\', "/").to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        self.exclude
            .iter()
            .any(|p| hay.contains(&p.replace('\\', "/").to_lowercase()))
    }

    /// Ejecutable principal (primera palabra de `command`).
    pub fn program(&self) -> &str {
        self.command
            .split_whitespace()
            .next()
            .unwrap_or(&self.command)
    }

    /// ¿Está instalado en el PATH?
    pub fn installed(&self) -> bool {
        which::which(self.program()).is_ok()
    }

    /// ¿Corresponde este proceso (nombre + argv) a este harness?
    pub fn matches(&self, process_name: &str, argv: &[String]) -> bool {
        if self.is_excluded(process_name, argv) {
            return false;
        }
        let name = stem(process_name);
        if self.bins.iter().any(|b| b.eq_ignore_ascii_case(&name)) {
            return true;
        }
        if !INTERPRETERS.contains(&name.as_str()) {
            return false;
        }
        // Bajo un intérprete: el script (primeros argumentos) o el paquete.
        for arg in argv.iter().skip(1).take(3) {
            if arg.starts_with('-') {
                continue;
            }
            let s = stem(arg);
            if self.bins.iter().any(|b| b.eq_ignore_ascii_case(&s)) {
                return true;
            }
        }
        if self.packages.is_empty() {
            return false;
        }
        argv.iter().any(|a| {
            let a = a.replace('\\', "/").to_lowercase();
            self.packages.iter().any(|p| a.contains(&p.to_lowercase()))
        })
    }
}

/// Prepara una línea de comandos simple (palabras separadas por espacios, sin comillas) para
/// ejecutarla directamente, buscando el programa en el PATH (en Windows también `.cmd`).
pub fn command_from_line(line: &str) -> Option<std::process::Command> {
    let mut words = line.split_whitespace();
    let program = which::which(words.next()?).ok()?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(words);
    Some(cmd)
}

/// Patrones genéricos de "esperando input" para cualquier agente.
pub const DEFAULT_WAITING: &[&str] = &[
    "do you want to",
    "(y/n)",
    "[y/n]",
    "allow this",
    "approve",
    "press enter to",
    "waiting for your",
    "¿deseas",
    "enter to confirm",
    "esc to cancel",
    "trust this folder",
    "trust the files",
];

/// Harnesses integrados. Los que no conozcas se añaden en `config.toml`.
pub fn builtin() -> Vec<Harness> {
    vec![
        Harness::new(
            "claude",
            "Claude Code",
            "claude",
            &["claude"],
            &["@anthropic-ai/claude-code"],
        )
        // App de escritorio de Claude (no es el CLI).
        .excluding(&[
            "/windowsapps/claude_",
            "/anthropicclaude/",
            "/claude.app/",
            // macOS: la app guarda su copia del CLI en Application Support.
            "/library/application support/claude/",
        ])
        .resuming(
            "claude --continue",
            Some("claude --continue --fork-session"),
        )
        .by_id(
            "claude --resume {id}",
            Some("claude --resume {id} --fork-session"),
        ),
        Harness::new(
            "codex",
            "OpenAI Codex",
            "codex",
            &["codex"],
            &["@openai/codex"],
        )
        // Servidores internos de la app de escritorio / IDE de Codex.
        .excluding(&[
            "/windowsapps/openai.codex_",
            "/codex.app/",
            " app-server",
            " exec-server",
            " mcp-server",
        ])
        .resuming("codex resume --last", Some("codex fork --last"))
        .by_id("codex resume {id}", Some("codex fork {id}")),
        Harness::new(
            "opencode",
            "OpenCode",
            "opencode",
            &["opencode"],
            &["opencode-ai"],
        )
        .resuming("opencode --continue", None)
        .by_id("opencode --session {id}", None),
        Harness::new(
            "gemini",
            "Gemini CLI",
            "gemini",
            &["gemini"],
            &["@google/gemini-cli"],
        )
        .resuming("gemini --resume latest", None),
        Harness::new(
            "antigravity",
            "Antigravity",
            "antigravity",
            &["antigravity"],
            &[],
        ),
        Harness::new(
            "qwen",
            "Qwen Code",
            "qwen",
            &["qwen"],
            &["@qwen-code/qwen-code"],
        )
        .resuming("qwen --continue", Some("qwen --continue --fork-session"))
        .by_id(
            "qwen --resume {id}",
            Some("qwen --resume {id} --fork-session"),
        ),
        Harness::new(
            "openclaw",
            "OpenClaw",
            "openclaw",
            &["openclaw"],
            &["openclaw"],
        ),
        Harness::new(
            "hermes",
            "Hermes Agent",
            "hermes",
            &["hermes"],
            &["hermes-agent"],
        ),
        Harness::new("herdr", "herdr", "herdr", &["herdr"], &[]),
        Harness::new(
            "copilot",
            "GitHub Copilot CLI",
            "copilot",
            &["copilot"],
            &["@github/copilot"],
        ),
        Harness::new(
            "cursor",
            "Cursor Agent",
            "cursor-agent",
            &["cursor-agent"],
            &[],
        ),
        Harness::new("aider", "Aider", "aider", &["aider"], &["aider-chat"]),
        Harness::new("amp", "Amp", "amp", &["amp"], &["@sourcegraph/amp"]),
        Harness::new("goose", "Goose", "goose", &["goose"], &[]),
        Harness::new("crush", "Crush", "crush", &["crush"], &[]),
    ]
}

/// Combina integrados con los del usuario (mismo `id` = sustituye).
pub fn merge(user: &[Harness]) -> Vec<Harness> {
    let mut all = builtin();
    for h in user {
        match all.iter_mut().find(|b| b.id == h.id) {
            Some(slot) => *slot = h.clone(),
            None => all.push(h.clone()),
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> Harness {
        builtin().into_iter().find(|h| h.id == "claude").unwrap()
    }

    #[test]
    fn matches_native_binary() {
        assert!(claude().matches("claude.exe", &[]));
        assert!(claude().matches("claude", &["claude".into()]));
    }

    #[test]
    fn matches_under_node() {
        let argv = vec![
            "node".into(),
            r"C:\Users\x\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js".into(),
        ];
        assert!(claude().matches("node.exe", &argv));
    }

    #[test]
    fn ignores_desktop_apps() {
        let app =
            r"C:\Program Files\WindowsApps\Claude_18.3.0.0_x64__pzs\app\claude.exe".to_string();
        assert!(!claude().matches("claude.exe", &[app]));
        let codex = builtin().into_iter().find(|h| h.id == "codex").unwrap();
        assert!(!codex.matches("codex.exe", &["codex".into(), "app-server".into()]));
        assert!(codex.matches("codex.exe", &["codex".into(), "--full-auto".into()]));
        // macOS
        let mac = "/Users/x/Library/Application Support/Claude/claude-code/2.1.0/claude";
        assert!(!claude().matches(mac, &[mac.into()]));
        assert!(!codex.matches("/Applications/Codex.app/Contents/Resources/codex", &[]));
        assert!(claude().matches("/opt/homebrew/bin/claude", &["claude".into()]));
    }

    #[test]
    fn ignores_grep() {
        assert!(!claude().matches("grep", &["grep".into(), "claude".into()]));
    }

    #[test]
    fn merge_overrides() {
        let mut h = claude();
        h.command = "claude --verbose".into();
        let all = merge(&[h]);
        assert_eq!(
            all.iter().find(|h| h.id == "claude").unwrap().command,
            "claude --verbose"
        );
    }
}
