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
