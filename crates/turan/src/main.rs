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

fn cmd_harnesses(json: bool) -> Result<()> {
    let cfg = Config::load()?;
    let hs = cfg.harnesses();
    if json {
        let v: Vec<_> = hs
            .iter()
            .map(|h| serde_json::json!({ "id": h.id, "name": h.name, "command": h.command, "installed": h.installed() }))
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
