//! turan — terminal para agentes de IA.

mod app;
mod keys;
mod pane;
mod ui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::Duration;
use turan_core::events::{self, AgentEvent};
use turan_core::team::{self, Team};
use turan_core::usage;
use turan_core::{AgentInfo, Config, Detector, TabSpec, Workspace};

#[derive(Parser)]
#[command(name = "turan", version, about = "Terminal ultraligera para agentes de IA", long_about = None)]
struct Cli {
    /// Workspace a abrir (por defecto: el que contenga el directorio actual).
    #[arg(short, long, global = false)]
    workspace: Option<String>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Lista los agentes de IA en ejecución.
    Agents {
        #[arg(long)]
        json: bool,
        /// Repite cada N ms (una línea JSON por snapshot con --json).
        #[arg(long, value_name = "MS")]
        watch: Option<u64>,
    },
    /// Gestiona workspaces.
    #[command(alias = "ws")]
    Workspace {
        #[command(subcommand)]
        cmd: WsCmd,
    },
    /// Lista los harnesses soportados y si están instalados.
    Harnesses {
        #[arg(long)]
        json: bool,
    },
    /// Registra un evento de agente (para hooks de claude, codex, etc.).
    Hook {
        /// id del harness (claude, codex, …)
        harness: String,
        /// Evento (Stop, Notification, UserPromptSubmit, notify…)
        event: String,
        /// Payload JSON opcional (codex lo pasa como argumento).
        payload: Option<String>,
    },
    /// Muestra cómo conectar un harness con turan vía hooks.
    Setup { harness: String },
    /// Estadísticas de uso de modelos: tokens por modelo, día y proyecto (lee los registros locales).
    Usage {
        /// Días hacia atrás (1 = solo hoy).
        #[arg(short, long, default_value_t = 30)]
        days: u32,
        #[arg(long)]
        json: bool,
        /// Filas por tabla.
        #[arg(long, default_value_t = 10)]
        top: usize,
    },
    /// Sesiones de los agentes (Claude, Codex, OpenCode, Gemini, Qwen), de la más reciente a la más antigua.
    #[command(alias = "ls-sessions")]
    Sessions {
        /// Filtra por texto: título, proyecto, modelo, agente o id.
        query: Vec<String>,
        /// Días hacia atrás.
        #[arg(short, long, default_value_t = 30)]
        days: u32,
        /// Máximo de sesiones a mostrar.
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Entra en una sesión: la retoma en su carpeta con su agente (o la bifurca con --fork).
    Resume {
        /// Id de la sesión (basta el principio, p. ej. 3b5d2963) o agente:id.
        id: String,
        /// Crea una copia de la conversación y deja la original intacta.
        #[arg(long)]
        fork: bool,
        /// Días hacia atrás en los que buscarla.
        #[arg(short, long, default_value_t = 90)]
        days: u32,
        /// Solo imprime la carpeta y el comando, sin ejecutarlo.
        #[arg(long)]
        print: bool,
    },
    /// Crea el config.toml por defecto e imprime las rutas.
    Init,
    /// Equipos de agentes: varios agentes con roles en un mismo proyecto (equipo.toml).
    Team {
        #[command(subcommand)]
        cmd: TeamCmd,
    },
    /// Envía un mensaje a un rol del equipo (o a `usuario`); se le escribe cuando está libre.
    Send {
        /// Rol destinatario (ceo, cto…) o `usuario`.
        to: String,
        /// Texto del mensaje.
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Tablero de tareas del equipo.
    Task {
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// Espera a que un rol reciba sus mensajes y termine su turno.
    Wait {
        role: String,
        /// Segundos como máximo.
        #[arg(short, long, default_value_t = 1800)]
        timeout: u64,
    },
}

#[derive(Subcommand)]
enum TeamCmd {
    /// Crea un equipo.toml de ejemplo en la carpeta actual.
    Init {
        /// Sobrescribe el equipo.toml existente.
        #[arg(long)]
        force: bool,
    },
    /// Abre el equipo: una pestaña por rol, cada una con su agente y sus instrucciones.
    Up,
    /// Qué hace cada rol, tareas abiertas y mensajes recientes para ti.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TaskCmd {
    /// Crea una tarea (y avisa al rol asignado).
    Add {
        #[arg(required = true)]
        title: Vec<String>,
        /// Rol al que se asigna.
        #[arg(long)]
        to: Option<String>,
    },
    /// Lista las tareas abiertas.
    #[command(alias = "ls")]
    List {
        /// Solo las asignadas a tu rol.
        #[arg(long)]
        mine: bool,
        /// Incluye las terminadas.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Marca una tarea como en curso.
    Start { id: u32 },
    /// Marca una tarea como hecha y avisa a quien la creó.
    Done {
        id: u32,
        /// Resumen de lo hecho.
        #[arg(long)]
        note: Option<String>,
    },
    /// Marca una tarea como bloqueada y avisa a quien la creó.
    Block {
        id: u32,
        /// Qué falta para desbloquearla.
        #[arg(long)]
        note: String,
    },
}

#[derive(Subcommand)]
enum WsCmd {
    /// Lista workspaces.
    #[command(alias = "ls")]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Crea un workspace (raíz por defecto: directorio actual).
    New {
        name: String,
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Añade una pestaña a un workspace.
    AddTab {
        workspace: String,
        name: String,
        /// Comando a ejecutar al abrir (p. ej. "claude").
        #[arg(long)]
        cmd: Option<String>,
        /// Directorio relativo a la raíz.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Divide la pestaña; el segundo panel ejecuta este comando ("" = shell).
        #[arg(long)]
        split: Option<String>,
    },
    /// Muestra un workspace.
    Show { name: String },
    /// Elimina un workspace.
    #[command(alias = "rm")]
    Remove { name: String },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("turan: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        None => run_tui(cli.workspace),
        Some(Cmd::Agents { json, watch }) => cmd_agents(json, watch),
        Some(Cmd::Workspace { cmd }) => cmd_ws(cmd),
        Some(Cmd::Harnesses { json }) => cmd_harnesses(json),
        Some(Cmd::Hook {
            harness,
            event,
            payload,
        }) => cmd_hook(harness, event, payload),
        Some(Cmd::Setup { harness }) => cmd_setup(&harness),
        Some(Cmd::Usage { days, json, top }) => cmd_usage(days, json, top),
        Some(Cmd::Sessions {
            query,
            days,
            limit,
            json,
        }) => cmd_sessions(&query.join(" "), days, limit, json),
        Some(Cmd::Resume {
            id,
            fork,
            days,
            print,
        }) => cmd_resume(&id, fork, days, print),
        Some(Cmd::Team { cmd }) => cmd_team(cmd),
        Some(Cmd::Send { to, text }) => cmd_send(&to, &text.join(" ")),
        Some(Cmd::Task { cmd }) => cmd_task(cmd),
        Some(Cmd::Wait { role, timeout }) => cmd_wait(&role, timeout),
        Some(Cmd::Init) => {
            let p = Config::init()?;
            println!("config:      {}", p.display());
            println!(
                "workspaces:  {}",
                turan_core::paths::workspaces_dir().display()
            );
            println!(
                "eventos:     {}",
                turan_core::paths::events_file().display()
            );
            Ok(())
        }
    }
}

fn run_tui(ws_name: Option<String>) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("la interfaz necesita una terminal (usa `turan agents --json` para scripts)");
    }
    let cfg = Config::load()?;
    let cwd = std::env::current_dir()?;
    let (ws, saved) = match ws_name {
        Some(n) => (Workspace::load(&n)?, true),
        None => match Workspace::find_for_dir(&cwd) {
            Some(w) => (w, true),
            None => {
                let name = cwd
                    .file_name()
                    .map(|s| {
                        s.to_string_lossy()
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
                            .collect::<String>()
                    })
                    .filter(|s| !s.is_empty() && !s.starts_with('.'))
                    .unwrap_or_else(|| "default".into());
                let mut w = Workspace::new(name, cwd.clone());
                w.tabs.push(TabSpec::shell("shell"));
                (w, false)
            }
        },
    };

    use ratatui::crossterm::{event, execute};
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), event::EnableBracketedPaste);
    let size = terminal.size()?;
    let area = ratatui::layout::Rect::new(0, 0, size.width, size.height);
    let result = app::App::new(cfg, ws, saved, area).and_then(|mut a| a.run(&mut terminal));
    let _ = execute!(std::io::stdout(), event::DisableBracketedPaste);
    ratatui::restore();
    result
}

fn cmd_agents(json: bool, watch: Option<u64>) -> Result<()> {
    let cfg = Config::load()?;
    let mut det = Detector::new(cfg.harnesses());
    // Primer escaneo para tener base de CPU.
    let _ = det.scan(&[]);
    std::thread::sleep(Duration::from_millis(250));
    let mut out = std::io::stdout().lock();
    loop {
        let agents = det.scan(&[]);
        if json {
            writeln!(out, "{}", serde_json::to_string(&agents)?)?;
        } else {
            print_agents(&mut out, &agents)?;
        }
        out.flush()?;
        match watch {
            Some(ms) => std::thread::sleep(Duration::from_millis(ms.max(250))),
            None => return Ok(()),
        }
        if !json {
            writeln!(out)?;
        }
    }
}

fn print_agents(out: &mut impl Write, agents: &[AgentInfo]) -> Result<()> {
    if agents.is_empty() {
        writeln!(out, "sin agentes en ejecución")?;
        return Ok(());
    }
    writeln!(
        out,
        "{:<16} {:>7}  {:<13} {:>6} {:>7}  CWD",
        "AGENTE", "PID", "ESTADO", "CPU", "MEM"
    )?;
    for a in agents {
        writeln!(
            out,
            "{:<16} {:>7}  {:<13} {:>5.0}% {:>5}MB  {}",
            a.harness_name,
            a.pid,
            a.status.label(),
            a.cpu,
            a.memory_mb,
            a.cwd.as_deref().unwrap_or("?")
        )?;
    }
    Ok(())
}

fn load_sessions(days: u32) -> Vec<turan_core::usage::SessionInfo> {
    use turan_core::usage::{start_of_days_ago, Scanner};
    let mut sc = Scanner::new(start_of_days_ago(days.max(1)));
    sc.refresh();
    sc.sessions()
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).chain(['…']).collect()
    }
}

fn cmd_sessions(query: &str, days: u32, limit: usize, json: bool) -> Result<()> {
    use turan_core::usage::{fmt_ago, fmt_tokens};
    let all = load_sessions(days);
    let found: Vec<_> = all.iter().filter(|s| s.matches(query)).collect();
    if json {
        println!("{}", serde_json::to_string(&found)?);
        return Ok(());
    }
    let mut out = std::io::stdout().lock();
    if found.is_empty() {
        writeln!(
            out,
            "No hay sesiones{} en los últimos {days} días.",
            if query.is_empty() {
                String::new()
            } else {
                format!(" que coincidan con «{query}»")
            }
        )?;
        return Ok(());
    }
    writeln!(
        out,
        "{:<9} {:<8} {:<11} {:<24} {:>7}  TÍTULO",
        "ID", "AGENTE", "ACTIVIDAD", "PROYECTO", "TOKENS"
    )?;
    for s in found.iter().take(limit) {
        writeln!(
            out,
            "{:<9} {:<8} {:<11} {:<24} {:>7}  {}",
            s.short_id(),
            s.harness,
            fmt_ago(s.updated),
            trunc(&s.project, 24),
            fmt_tokens(s.tokens.total()),
            trunc(&s.title, 70)
        )?;
    }
    if found.len() > limit {
        writeln!(
            out,
            "… y {} más (usa -n o filtra por texto)",
            found.len() - limit
        )?;
    }
    writeln!(
        out,
        "\nEntra en una con: turan resume <ID>   (--fork para bifurcarla)"
    )?;
    Ok(())
}

fn cmd_resume(key: &str, fork: bool, days: u32, print: bool) -> Result<()> {
    let cfg = Config::load()?;
    let all = load_sessions(days);
    let found: Vec<_> = all.iter().filter(|s| s.is(key)).collect();
    let s = match found.as_slice() {
        [] => bail!(
            "no hay ninguna sesión «{key}» en los últimos {days} días (mira `turan sessions`)"
        ),
        [s] => *s,
        many => {
            let ids: Vec<String> = many
                .iter()
                .take(5)
                .map(|s| format!("{}:{}", s.harness, s.id))
                .collect();
            bail!("«{key}» es ambiguo: {}", ids.join(", "))
        }
    };
    let h = cfg
        .harnesses()
        .into_iter()
        .find(|h| h.id == s.harness)
        .with_context(|| format!("harness desconocido: {}", s.harness))?;
    let Some(line) = h.session_command(&s.id, fork) else {
        let alt = if fork { &h.fork } else { &h.resume };
        bail!(
            "{} no permite {} una sesión concreta{}",
            h.name,
            if fork { "bifurcar" } else { "retomar" },
            alt.as_ref()
                .map(|c| format!("; en su carpeta, `{c}` abre la última"))
                .unwrap_or_default()
        );
    };
    let cwd = s
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or(std::env::current_dir()?);
    if print {
        println!("{}\n{line}", cwd.display());
        return Ok(());
    }
    eprintln!("turan: {} · {} · {line}", s.title, cwd.display());
    let mut cmd = turan_core::harness::command_from_line(&line)
        .with_context(|| format!("no se encuentra {} en el PATH", h.program()))?;
    let status = cmd.current_dir(&cwd).status()?;
    std::process::exit(status.code().unwrap_or(1));
}

fn cmd_usage(days: u32, json: bool, top: usize) -> Result<()> {
    use turan_core::usage::{self, fmt_tokens, Scanner};
    let cfg = Config::load()?;
    let days = days.max(1);
    let since = usage::start_of_days_ago(days);
    let t0 = std::time::Instant::now();
    let mut sc = Scanner::new(since);
    sc.refresh();
    let s = sc.summarize(since, usage::now(), &cfg.prices);
    if json {
        println!("{}", serde_json::to_string(&s)?);
        return Ok(());
    }

    let mut out = std::io::stdout().lock();
    let period = if days == 1 {
        "hoy".to_string()
    } else {
        format!("últimos {days} días")
    };
    writeln!(
        out,
        "Uso de modelos · {period} · {} tokens en {} y {}",
        fmt_tokens(s.total.tokens.total()),
        usage::plural(s.total.requests, "petición", "peticiones"),
        usage::plural(s.total.sessions, "sesión", "sesiones")
    )?;
    if s.total.requests == 0 {
        writeln!(
            out,
            "\nSin registros. turan lee los historiales locales de Claude Code, Codex, OpenCode, Gemini CLI y Qwen Code."
        )?;
        return Ok(());
    }

    writeln!(
        out,
        "\n{:<10} {:<28} {:>6} {:>9} {:>9} {:>10} {:>10} {:>9} {:>9}",
        "HARNESS",
        "MODELO",
        "PETIC.",
        "ENTRADA",
        "SALIDA",
        "CACHÉ LEE",
        "CACHÉ ESC",
        "TOTAL",
        "COSTE"
    )?;
    for m in s.models.iter().take(top) {
        let t = &m.totals;
        let mut model = m.model.clone();
        if model.chars().count() > 28 {
            model = model.chars().take(27).collect::<String>() + "…";
        }
        writeln!(
            out,
            "{:<10} {:<28} {:>6} {:>9} {:>9} {:>10} {:>10} {:>9} {:>9}",
            m.harness,
            model,
            t.requests,
            fmt_tokens(t.tokens.input),
            fmt_tokens(t.tokens.output),
            fmt_tokens(t.tokens.cache_read),
            fmt_tokens(t.tokens.cache_write),
            fmt_tokens(t.tokens.total()),
            usage::fmt_cost(t)
        )?;
    }
    if s.models.len() > top {
        writeln!(out, "… y {} modelos más (--top N)", s.models.len() - top)?;
    }

    if days > 1 {
        writeln!(out, "\nPor día")?;
        let shown: Vec<_> = s.days.iter().rev().take(14).collect();
        let max = shown
            .iter()
            .map(|d| d.totals.tokens.total())
            .max()
            .unwrap_or(0)
            .max(1);
        for d in shown.into_iter().rev() {
            let v = d.totals.tokens.total();
            let w = ((v as f64 / max as f64) * 40.0).round() as usize;
            let bar = if v > 0 {
                "█".repeat(w.max(1))
            } else {
                String::new()
            };
            writeln!(out, "  {}  {:<40} {:>9}", d.date, bar, fmt_tokens(v))?;
        }
    }

    writeln!(out, "\nProyectos")?;
    for p in s.projects.iter().take(top.min(8)) {
        writeln!(
            out,
            "  {:<36} {:>9}  {:>5} petic.  {}",
            p.project,
            fmt_tokens(p.totals.tokens.total()),
            p.totals.requests,
            p.harnesses.join(", ")
        )?;
    }

    if !s.limits.is_empty() {
        writeln!(out, "\nLímites del plan")?;
        for l in &s.limits {
            let note = l.reset_note();
            let reset = if note.is_empty() {
                note
            } else {
                format!(" · {note}")
            };
            writeln!(
                out,
                "  {:<8} {:<8} {:>5.1} %{}{}",
                l.harness,
                l.window_label(),
                l.current_percent(),
                reset,
                l.plan
                    .as_deref()
                    .map(|p| format!(" · plan {p}"))
                    .unwrap_or_default()
            )?;
        }
    }

    if s.total.unpriced_tokens > 0 {
        writeln!(
            out,
            "\nCoste: solo el que registra el harness o el de los precios de [prices] en config.toml (`turan init` muestra dónde está)."
        )?;
    }
    for e in &s.errors {
        writeln!(out, "aviso: {e}")?;
    }
    writeln!(out, "\n(leído en {:.1} s)", t0.elapsed().as_secs_f32())?;
    Ok(())
}

fn cmd_harnesses(json: bool) -> Result<()> {
    let cfg = Config::load()?;
    let hs = cfg.harnesses();
    if json {
        let v: Vec<_> = hs
            .iter()
            .map(|h| serde_json::json!({ "id": h.id, "name": h.name, "command": h.command, "resume": h.resume, "fork": h.fork, "resume_id": h.resume_id, "fork_id": h.fork_id, "installed": h.installed() }))
            .collect();
        println!("{}", serde_json::to_string(&v)?);
        return Ok(());
    }
    for h in &hs {
        let mark = if h.installed() { "✔" } else { "·" };
        println!("{mark} {:<12} {:<20} {}", h.id, h.name, h.command);
    }
    Ok(())
}

fn cmd_ws(cmd: WsCmd) -> Result<()> {
    match cmd {
        WsCmd::List { json } => {
            let all = Workspace::list()?;
            if json {
                println!("{}", serde_json::to_string(&all)?);
            } else if all.is_empty() {
                println!("sin workspaces · crea uno con `turan ws new <nombre>`");
            } else {
                for w in all {
                    println!(
                        "{:<20} {:>2} pestañas  {}",
                        w.name,
                        w.tabs.len(),
                        w.root.display()
                    );
                }
            }
        }
        WsCmd::New { name, root } => {
            if Workspace::exists(&name) {
                bail!("el workspace '{name}' ya existe");
            }
            let root = match root {
                Some(r) => strip_verbatim(
                    std::fs::canonicalize(&r)
                        .with_context(|| format!("no existe {}", r.display()))?,
                ),
                None => std::env::current_dir()?,
            };
            let mut ws = Workspace::new(name, root);
            ws.tabs.push(TabSpec::shell("shell"));
            let p = ws.save()?;
            println!("creado {} → abre con `turan -w {}`", p.display(), ws.name);
        }
        WsCmd::AddTab {
            workspace,
            name,
            cmd,
            cwd,
            split,
        } => {
            let mut ws = Workspace::load(&workspace)?;
            ws.tabs.push(TabSpec {
                name,
                cwd,
                command: cmd,
                split,
                role: None,
            });
            ws.save()?;
            println!(
                "pestaña añadida a '{workspace}' ({} en total)",
                ws.tabs.len()
            );
        }
        WsCmd::Show { name } => {
            Workspace::load(&name)?; // valida
            let path = Workspace::file(&name);
            println!("# {}", path.display());
            print!("{}", std::fs::read_to_string(path)?);
        }
        WsCmd::Remove { name } => {
            Workspace::delete(&name)?;
            println!("eliminado '{name}'");
        }
    }
    Ok(())
}

/// Quita el prefijo `\\?\` que `canonicalize` añade en Windows.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

fn cmd_hook(harness: String, event: String, payload: Option<String>) -> Result<()> {
    let mut raw = payload.unwrap_or_default();
    if raw.is_empty() && !std::io::stdin().is_terminal() {
        let _ = std::io::stdin().take(1024 * 1024).read_to_string(&mut raw);
    }
    let json: serde_json::Value = serde_json::from_str(raw.trim().trim_start_matches('\u{feff}'))
        .unwrap_or(serde_json::Value::Null);
    let s = |k: &str| json.get(k).and_then(|v| v.as_str()).map(str::to_string);

    // codex: `notify` con {"type": "agent-turn-complete", …}
    let event = s("hook_event_name")
        .or_else(|| s("type"))
        .filter(|_| event == "notify" || event == "auto")
        .unwrap_or(event);
    let message = s("message")
        .or_else(|| s("last-assistant-message"))
        .map(|m| m.chars().take(300).collect());
    let ev = AgentEvent {
        ts: events::now_secs(),
        harness,
        event,
        cwd: s("cwd").or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        }),
        session: s("session_id").or_else(|| s("thread-id")),
        message,
    };
    events::append(&ev)
}

fn cmd_setup(harness: &str) -> Result<()> {
    match harness {
        "claude" => {
            let cmd = |e: &str| serde_json::json!([{ "hooks": [{ "type": "command", "command": format!("turan hook claude {e}") }] }]);
            let tool = |e: &str| serde_json::json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": format!("turan hook claude {e}") }] }]);
            let v = serde_json::json!({ "hooks": {
                "UserPromptSubmit": cmd("UserPromptSubmit"),
                "PreToolUse": tool("PreToolUse"),
                "Notification": cmd("Notification"),
                "Stop": cmd("Stop"),
                "SessionEnd": cmd("SessionEnd"),
            }});
            println!("# Añade esto a ~/.claude/settings.json (fusiona con tus hooks existentes):");
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        "codex" => {
            println!("# Añade esto a ~/.codex/config.toml:");
            println!("notify = [\"turan\", \"hook\", \"codex\", \"notify\"]");
        }
        other => {
            println!("turan detecta '{other}' por proceso automáticamente.");
            println!("Si el harness soporta hooks/notificaciones, haz que ejecute:");
            println!("  turan hook {other} <evento>      # evento: start | stop | waiting | done");
            println!("Opcionalmente con un JSON por stdin con campos cwd, message, session_id.");
        }
    }
    Ok(())
}

// ─────────────────────────────── equipo ───────────────────────────────

/// Rol de quien ejecuta el comando: `TURAN_ROLE` (lo pone turan en cada pestaña) o `usuario`.
fn my_role(t: &Team) -> String {
    std::env::var("TURAN_ROLE")
        .ok()
        .filter(|r| t.role(r).is_some())
        .map(|r| r.to_lowercase())
        .unwrap_or_else(|| team::USER.into())
}

fn find_team() -> Result<Team> {
    Team::find(&std::env::current_dir()?)
}

fn role_list(t: &Team) -> String {
    t.file
        .roles
        .iter()
        .map(|r| r.id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_role(t: &Team, id: &str, allow_user: bool) -> Result<String> {
    let id = id.to_lowercase();
    if allow_user && id == team::USER {
        return Ok(id);
    }
    match t.role(&id) {
        Some(r) => Ok(r.id.to_lowercase()),
        None => bail!("'{id}' no es un rol del equipo (roles: {})", role_list(t)),
    }
}

fn cmd_team(cmd: TeamCmd) -> Result<()> {
    match cmd {
        TeamCmd::Init { force } => {
            let path = std::env::current_dir()?.join(team::FILE);
            if path.exists() && !force {
                bail!(
                    "ya existe {} (usa --force para sobrescribirlo)",
                    path.display()
                );
            }
            std::fs::write(&path, team::TEMPLATE)?;
            println!("creado {}", path.display());
            println!("edita los roles y el objetivo, y ábrelo con `turan team up`");
            Ok(())
        }
        TeamCmd::Up => cmd_team_up(),
        TeamCmd::Status { json } => cmd_team_status(json),
    }
}

/// Crea el worktree de git del rol (rama `equipo/<id>`) si aún no existe.
fn ensure_worktree(t: &Team, r: &team::Role) -> Result<()> {
    let path = t.worktree_path(r);
    if path.exists() {
        return Ok(());
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&t.root)
            .args(args)
            .output()
    };
    let ok = |args: &[&str]| git(args).map(|o| o.status.success()).unwrap_or(false);
    if !ok(&["rev-parse", "--is-inside-work-tree"]) {
        bail!(
            "el rol '{}' tiene worktree = true, pero {} no es un repositorio git",
            r.id,
            t.root.display()
        );
    }
    if !ok(&["rev-parse", "--verify", "--quiet", "HEAD"]) {
        bail!(
            "el rol '{}' necesita un worktree: haz al menos un commit primero",
            r.id
        );
    }
    let branch = format!("equipo/{}", r.id);
    let p = path.to_string_lossy().into_owned();
    let exists = ok(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("refs/heads/{branch}"),
    ]);
    let out = if exists {
        git(&["worktree", "add", &p, &branch])?
    } else {
        git(&["worktree", "add", "-b", &branch, &p])?
    };
    if !out.status.success() {
        bail!(
            "git worktree add falló para '{}': {}",
            r.id,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    println!("worktree de {} en {} (rama {branch})", r.id, path.display());
    Ok(())
}

fn cmd_team_up() -> Result<()> {
    let t = find_team()?;
    let cfg = Config::load()?;
    let harnesses = cfg.harnesses();
    let dir = t.dir();
    team::ensure_dir(&dir)?;
    if team::read_state(&dir).is_live() {
        bail!(
            "el equipo ya está abierto en otra ventana de turan (dos ventanas entregarían los \
             mismos mensajes); ciérrala primero"
        );
    }

    for r in t.file.roles.iter().filter(|r| r.worktree) {
        ensure_worktree(&t, r)?;
    }

    // Con barras normales: sirve igual en bash, PowerShell y cmd.
    let bin = std::env::current_exe()
        .map(strip_verbatim)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| "turan".into());
    let briefs = dir.join("roles");
    std::fs::create_dir_all(&briefs)?;
    team::clear_pending_from(&dir, team::SYSTEM);
    let mut tabs = Vec::new();
    for r in &t.file.roles {
        let cwd = t.role_cwd(r);
        std::fs::create_dir_all(&cwd)
            .with_context(|| format!("no se pudo crear {}", cwd.display()))?;
        let brief = t.briefing_path(r);
        std::fs::write(&brief, t.briefing(r, &bin))?;
        let next = if r.reports_to.is_none() {
            "Empieza ya: convierte el objetivo en tareas y repártelas."
        } else {
            "Después espera a que te asignen tareas; no empieces nada por tu cuenta."
        };
        team::send(
            &dir,
            team::SYSTEM,
            &r.id,
            &format!(
                "Eres {} ({}) en un equipo de agentes coordinado por turan. Lee tus instrucciones \
                 en {} y síguelas. {next}",
                r.title(),
                r.id,
                brief.display()
            ),
        )?;
        let command = harnesses
            .iter()
            .find(|h| h.id.eq_ignore_ascii_case(&r.agent))
            .map(|h| h.command.clone())
            .unwrap_or_else(|| r.agent.clone());
        let rel = cwd.strip_prefix(&t.root).map(PathBuf::from).unwrap_or(cwd);
        tabs.push(TabSpec {
            name: r.title(),
            cwd: (!rel.as_os_str().is_empty()).then_some(rel),
            command: Some(command),
            split: None,
            role: Some(r.id.to_lowercase()),
        });
    }

    let name = t.name();
    turan_core::workspace::validate_name(&name).context("pon un `name` válido en equipo.toml")?;
    if Workspace::exists(&name) {
        let old = Workspace::load(&name)?;
        if old.team.as_deref() != Some(t.root.as_path()) {
            bail!(
                "ya hay un workspace '{name}' que no es este equipo; pon otro `name` en {}",
                team::FILE
            );
        }
    }
    let mut ws = Workspace::new(name.clone(), t.root.clone());
    ws.team = Some(t.root.clone());
    ws.tabs = tabs;
    ws.save()?;
    run_tui(Some(name))
}

fn cmd_team_status(json: bool) -> Result<()> {
    let t = find_team()?;
    let dir = t.dir();
    let st = team::read_state(&dir);
    let board = team::read_board(&dir)?;
    let pending = team::pending(&dir);
    if json {
        println!(
            "{}",
            serde_json::json!({
                "name": t.name(),
                "root": t.root,
                "live": st.is_live(),
                "state": st,
                "tasks": board.tasks,
                "pending": pending,
            })
        );
        return Ok(());
    }
    println!("Equipo {} · {}", t.name(), t.root.display());
    if !st.is_live() {
        println!("(turan no está abierto con este equipo: ábrelo con `turan team up`)");
    }
    println!();
    println!(
        "{:<10} {:<12} {:<10} {:<13} {:>7} {:>9}",
        "ROL", "NOMBRE", "AGENTE", "ESTADO", "TAREAS", "MENSAJES"
    );
    for r in &t.file.roles {
        let id = r.id.to_lowercase();
        let status = st
            .roles
            .get(&id)
            .filter(|_| st.is_live())
            .map(|s| s.status.clone())
            .unwrap_or_else(|| "—".into());
        let open = board
            .tasks
            .iter()
            .filter(|x| x.to.as_deref() == Some(&id) && x.status != team::TaskStatus::Done)
            .count();
        let mail = pending.iter().filter(|m| m.to == id).count();
        println!(
            "{:<10} {:<12} {:<10} {:<13} {:>7} {:>9}",
            r.id,
            trunc(&r.title(), 12),
            trunc(&r.agent, 10),
            status,
            open,
            mail
        );
    }
    let recent = team::delivered_to(&dir, team::USER, 5);
    if !recent.is_empty() {
        println!("\nMensajes recientes para ti:");
        for m in recent.iter().rev() {
            println!("  {} [{}] {}", usage::fmt_ago(m.ts as i64), m.from, m.text);
        }
    }
    Ok(())
}

fn cmd_send(to: &str, text: &str) -> Result<()> {
    let t = find_team()?;
    let from = my_role(&t);
    let to = check_role(&t, to, true)?;
    if to == from {
        bail!("no puedes enviarte un mensaje a ti mismo");
    }
    let dir = t.dir();
    team::send(&dir, &from, &to, text)?;
    if to == team::USER {
        println!("✉ mensaje para {to} guardado");
    } else if team::read_state(&dir).is_live() {
        println!("✉ enviado a {to}: se le escribirá en cuanto termine lo que esté haciendo");
    } else {
        println!("✉ en cola para {to}: se entregará cuando abras el equipo con `turan team up`");
    }
    Ok(())
}

fn cmd_task(cmd: TaskCmd) -> Result<()> {
    let t = find_team()?;
    let me = my_role(&t);
    let dir = t.dir();
    match cmd {
        TaskCmd::Add { title, to } => {
            let title = title.join(" ");
            if title.trim().is_empty() {
                bail!("la tarea necesita un título");
            }
            let to = to.map(|r| check_role(&t, &r, false)).transpose()?;
            let task = team::with_board(&dir, |b| Ok(b.add(&title, &me, to.as_deref())))?;
            if let Some(to) = to.as_deref().filter(|to| *to != me) {
                team::send(
                    &dir,
                    &me,
                    to,
                    &format!(
                        "Nueva tarea #{} para ti: {}. Empieza con `turan task start {}` y, al \
                         terminar, `turan task done {} --note \"resumen\"`.",
                        task.id, task.title, task.id, task.id
                    ),
                )?;
            }
            println!(
                "tarea #{} creada{}",
                task.id,
                to.map(|r| format!(" y asignada a {r}")).unwrap_or_default()
            );
        }
        TaskCmd::List { mine, all, json } => {
            let board = team::read_board(&dir)?;
            let tasks: Vec<_> = board
                .tasks
                .iter()
                .filter(|x| all || x.status != team::TaskStatus::Done)
                .filter(|x| !mine || x.to.as_deref() == Some(me.as_str()))
                .collect();
            if json {
                println!("{}", serde_json::to_string(&tasks)?);
                return Ok(());
            }
            if tasks.is_empty() {
                println!("sin tareas{}", if all { "" } else { " abiertas" });
                return Ok(());
            }
            for x in tasks {
                println!(
                    "#{:<4} {:<10} {:<10} de {:<10} {}",
                    x.id,
                    x.status.label(),
                    x.to.as_deref().unwrap_or("-"),
                    x.from,
                    x.title
                );
                if let Some(n) = &x.note {
                    println!("      nota: {n}");
                }
            }
        }
        TaskCmd::Start { id } => {
            let task = team::with_board(&dir, |b| {
                let x = b.get_mut(id)?;
                x.status = team::TaskStatus::Doing;
                if x.to.is_none() && me != team::USER {
                    x.to = Some(me.clone());
                }
                x.updated = team::now_secs();
                Ok(x.clone())
            })?;
            println!("tarea #{} en curso: {}", task.id, task.title);
        }
        TaskCmd::Done { id, note } => {
            let task = team::with_board(&dir, |b| {
                let x = b.get_mut(id)?;
                x.status = team::TaskStatus::Done;
                x.note = note.clone().or(x.note.take());
                x.updated = team::now_secs();
                Ok(x.clone())
            })?;
            if task.from != me {
                let note = note.map(|n| format!(" Nota: {n}")).unwrap_or_default();
                team::send(
                    &dir,
                    &me,
                    &task.from,
                    &format!("Tarea #{} hecha: {}.{note}", task.id, task.title),
                )?;
            }
            println!("tarea #{} hecha (avisado {})", task.id, task.from);
        }
        TaskCmd::Block { id, note } => {
            let task = team::with_board(&dir, |b| {
                let x = b.get_mut(id)?;
                x.status = team::TaskStatus::Blocked;
                x.note = Some(note.clone());
                x.updated = team::now_secs();
                Ok(x.clone())
            })?;
            if task.from != me {
                team::send(
                    &dir,
                    &me,
                    &task.from,
                    &format!("Tarea #{} bloqueada ({}): {note}", task.id, task.title),
                )?;
            }
            println!("tarea #{} bloqueada (avisado {})", task.id, task.from);
        }
    }
    Ok(())
}

fn cmd_wait(role: &str, timeout: u64) -> Result<()> {
    let t = find_team()?;
    let role = check_role(&t, role, false)?;
    if role == my_role(&t) {
        bail!("no puedes esperarte a ti mismo");
    }
    let dir = t.dir();
    let start = std::time::Instant::now();
    loop {
        let st = team::read_state(&dir);
        if !st.is_live() {
            bail!("turan no está abierto con este equipo (ábrelo con `turan team up`)");
        }
        let pending = team::pending(&dir).iter().any(|m| m.to == role);
        if let Some(rs) = st.roles.get(&role) {
            if rs.status == "cerrado" || rs.status == "sin agente" {
                bail!("'{role}' no tiene un agente abierto ({})", rs.status);
            }
            if !pending && rs.is_idle() && rs.idle_since > rs.delivered_at {
                println!("{role} está libre");
                return Ok(());
            }
        }
        if start.elapsed() >= Duration::from_secs(timeout) {
            bail!("tiempo agotado esperando a {role}");
        }
        std::thread::sleep(Duration::from_millis(800));
    }
}
