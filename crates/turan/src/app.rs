//! Estado de la aplicación TUI y manejo de entrada.

use crate::keys;
use crate::pane::{Pane, SpawnOpts};
use crate::ui;
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::DefaultTerminal;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use turan_core::harness::DEFAULT_WAITING;
use turan_core::team::{self, Team};
use turan_core::usage::{self, Scanner, SessionInfo, Summary};
use turan_core::{AgentInfo, AgentStatus, Config, Detector, Harness, PaneRef, TabSpec, Workspace};

pub struct Tab {
    pub name: String,
    pub cwd: PathBuf,
    pub panes: Vec<Pane>,
    pub focus: usize,
    /// Un agente de esta pestaña terminó o pide input mientras no la mirabas.
    pub attention: bool,
    /// Rol del equipo que ocupa la pestaña.
    pub role: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Action {
    NewTab,
    LaunchHarness(usize),
    OpenWorkspace(String),
    PickHarness,
    PickWorkspace,
    NewWorkspace,
    Split,
    NextPane,
    ClosePane,
    NextTab,
    PrevTab,
    ToggleSidebar,
    FocusSidebar,
    SaveWorkspace,
    RenameTab,
    Usage,
    /// Navegador de sesiones (historial de conversaciones de los agentes).
    Sessions,
    /// Vista del equipo: roles, tareas y mensajes para ti.
    Team,
    /// Salta a una pestaña.
    FocusTab(usize),
    /// Opciones para una sesión del historial.
    SessionMenu(Box<SessionInfo>),
    /// Salta a la pestaña y panel de un agente de turan (`AgentInfo::id`).
    FocusAgent(String),
    /// Abre una pestaña para un agente externo: `command` en `cwd`, cerrando antes
    /// el proceso `kill` (pid, inicio) si se indica.
    OpenAgent {
        name: String,
        cwd: PathBuf,
        command: Option<String>,
        kill: Option<(u32, u64)>,
    },
    Help,
    Quit,
}

/// Recorta a `n` caracteres con «…».
fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).chain(['…']).collect()
    }
}

pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub action: Action,
    pub enabled: bool,
}

pub struct Picker {
    pub title: String,
    pub items: Vec<PickItem>,
    pub filter: String,
    pub sel: usize,
    /// Ocupa casi todo el ancho (listas con textos largos).
    pub wide: bool,
}

impl Picker {
    pub fn visible(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.items.len())
            .filter(|&i| {
                f.is_empty()
                    || self.items[i].label.to_lowercase().contains(&f)
                    || self.items[i].detail.to_lowercase().contains(&f)
            })
            .collect()
    }
}

pub enum InputPurpose {
    RenameTab,
    SaveWorkspaceAs,
    NewWorkspace,
}

pub struct Input {
    pub prompt: String,
    pub buf: String,
    pub purpose: InputPurpose,
}

pub enum Mode {
    Normal,
    Prefix,
    Sidebar,
    Picker(Picker),
    Input(Input),
    Help,
    Usage,
}

/// Periodos de la vista de uso.
pub const USAGE_PERIODS: [(&str, u32); 3] = [("Hoy", 1), ("7 días", 7), ("30 días", 30)];

pub struct UsageReport {
    /// Un resumen por periodo de `USAGE_PERIODS`.
    pub periods: Vec<Summary>,
    pub at: Instant,
    pub took: Duration,
}

/// Petición al hilo que lee los historiales de los agentes.
enum UsageReq {
    Report,
    Sessions,
}

enum UsageRes {
    Report(UsageReport),
    Sessions(Vec<SessionInfo>),
}

pub struct UsageView {
    pub period: usize,
    pub scroll: u16,
    pub report: Option<UsageReport>,
    pub loading: bool,
    last_request: Option<Instant>,
    tx: Option<Sender<UsageReq>>,
    rx: Option<Receiver<UsageRes>>,
    /// Se pidió el navegador de sesiones y se espera la lista.
    sessions_pending: bool,
}

pub struct App {
    pub cfg: Config,
    pub harnesses: Vec<Harness>,
    pub installed: Vec<bool>,
    shell: (String, Vec<String>),
    pub workspace: Workspace,
    /// El workspace existe en disco.
    pub ws_saved: bool,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub mode: Mode,
    pub sidebar: bool,
    pub agents: Vec<AgentInfo>,
    pub agent_sel: usize,
    pub status: Option<(String, Instant)>,
    pub quit: bool,
    pub started: Instant,
    /// Área de paneles del último frame (para dimensionar paneles nuevos).
    pub body: Rect,
    wake_tx: SyncSender<()>,
    wake_rx: Receiver<()>,
    pane_refs: Arc<Mutex<Vec<PaneRef>>>,
    agents_rx: Receiver<Vec<AgentInfo>>,
    prev_status: HashMap<String, AgentStatus>,
    pub usage: UsageView,
    /// Equipo de agentes del workspace, si lo es.
    pub team: Option<TeamRt>,
    /// Última tecla o pegado del usuario (no se le escriben mensajes encima).
    last_input: Instant,
}

impl App {
    pub fn new(cfg: Config, workspace: Workspace, ws_saved: bool, size: Rect) -> Result<Self> {
        let harnesses = cfg.harnesses();
        let installed = harnesses.iter().map(|h| h.installed()).collect();
        let shell = cfg.resolve_shell();
        let (wake_tx, wake_rx) = mpsc::sync_channel(1);
        let pane_refs: Arc<Mutex<Vec<PaneRef>>> = Arc::new(Mutex::new(Vec::new()));
        let (agents_tx, agents_rx) = mpsc::channel();

        {
            let refs = pane_refs.clone();
            let hs = harnesses.clone();
            let wake = wake_tx.clone();
            let poll = Duration::from_millis(cfg.poll_ms.max(300));
            std::thread::Builder::new()
                .name("turan-detector".into())
                .spawn(move || {
                    let mut det = Detector::new(hs);
                    loop {
                        let snapshot = refs.lock().unwrap().clone();
                        if agents_tx.send(det.scan(&snapshot)).is_err() {
                            break;
                        }
                        let _ = wake.try_send(());
                        std::thread::sleep(poll);
                    }
                })?;
        }

        let sidebar = cfg.sidebar;
        let sw = if sidebar { cfg.sidebar_width } else { 0 };
        let body = Rect::new(
            0,
            1,
            size.width.saturating_sub(sw),
            size.height.saturating_sub(2),
        );
        let mut app = Self {
            cfg,
            harnesses,
            installed,
            shell,
            workspace: workspace.clone(),
            ws_saved,
            tabs: Vec::new(),
            active: 0,
            mode: Mode::Normal,
            sidebar,
            agents: Vec::new(),
            agent_sel: 0,
            status: None,
            quit: false,
            started: Instant::now(),
            body,
            wake_tx,
            wake_rx,
            pane_refs,
            agents_rx,
            prev_status: HashMap::new(),
            usage: UsageView {
                period: 1,
                scroll: 0,
                report: None,
                loading: false,
                last_request: None,
                tx: None,
                rx: None,
                sessions_pending: false,
            },
            team: None,
            last_input: Instant::now() - Duration::from_secs(60),
        };
        app.load_tabs(&workspace)?;
        Ok(app)
    }

    // ───────────────────────────── bucle ─────────────────────────────

    pub fn run(&mut self, term: &mut DefaultTerminal) -> Result<()> {
        let mut dirty = true;
        let mut last_draw = Instant::now();
        while !self.quit {
            if self.reap() {
                dirty = true;
            }
            while let Ok(a) = self.agents_rx.try_recv() {
                self.on_agents(a);
                dirty = true;
            }
            if self.poll_usage() {
                dirty = true;
            }
            if self.team_tick() {
                dirty = true;
            }
            if dirty || last_draw.elapsed() >= Duration::from_millis(200) {
                term.draw(|f| ui::draw(f, self))?;
                dirty = false;
                last_draw = Instant::now();
            }
            if event::poll(Duration::from_millis(12))? {
                loop {
                    let ev = event::read()?;
                    self.on_event(ev);
                    if self.quit || !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
                dirty = true;
            }
            while self.wake_rx.try_recv().is_ok() {
                dirty = true;
            }
        }
        if self.ws_saved {
            let _ = self.save_workspace();
        }
        // Los agentes de las pestañas mueren con turan, como en cualquier terminal. Cerrar el
        // shell no basta: Git Bash en Windows los deja huérfanos.
        for a in self.agents.iter().filter(|a| a.tab.is_some()) {
            turan_core::detect::terminate(a.pid, a.started_at);
        }
        Ok(())
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    // ─────────────────────────── paneles ────────────────────────────

    fn spawn_pane(
        &self,
        cwd: &Path,
        command: Option<String>,
        role: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<Pane> {
        let mut env = self.workspace.env.clone();
        if let Some(t) = &self.team {
            env.insert(
                "TURAN_TEAM".into(),
                t.team.root.to_string_lossy().into_owned(),
            );
            if let Some(r) = role {
                env.insert("TURAN_ROLE".into(), r.into());
            }
        }
        Pane::spawn(
            SpawnOpts {
                shell: &self.shell.0,
                args: &self.shell.1,
                cwd,
                env: &env,
                rows,
                cols,
                scrollback: self.cfg.scrollback,
                command,
            },
            self.wake_tx.clone(),
        )
    }

    fn new_tab(
        &mut self,
        name: String,
        cwd: PathBuf,
        command: Option<String>,
        split: Option<String>,
        role: Option<String>,
    ) -> Result<()> {
        let (rows, cols) = (self.body.height, self.body.width);
        let r = role.as_deref();
        let mut panes = Vec::new();
        if let Some(second) = split {
            let half = cols.saturating_sub(1) / 2;
            panes.push(self.spawn_pane(&cwd, command, r, rows, half)?);
            let second = (!second.trim().is_empty()).then_some(second);
            panes.push(self.spawn_pane(&cwd, second, r, rows, half)?);
        } else {
            panes.push(self.spawn_pane(&cwd, command, r, rows, cols)?);
        }
        self.tabs.push(Tab {
            name,
            cwd,
            panes,
            focus: 0,
            attention: false,
            role,
        });
        self.active = self.tabs.len() - 1;
        self.sync_refs();
        Ok(())
    }

    fn load_tabs(&mut self, ws: &Workspace) -> Result<()> {
        self.tabs.clear();
        self.active = 0;
        self.team = None;
        if let Some(root) = &ws.team {
            match Team::load(root) {
                Ok(t) => self.team = Some(TeamRt::new(t)),
                Err(e) => self.flash(format!("equipo: {e:#}")),
            }
        }
        for t in &ws.tabs {
            let cwd = ws.tab_cwd(t);
            let (name, cmd, split, role) = (
                t.name.clone(),
                t.command.clone(),
                t.split.clone(),
                t.role.clone(),
            );
            if let Err(e) = self.new_tab(name, cwd, cmd, split, role) {
                self.flash(format!("error abriendo '{}': {e}", t.name));
            }
        }
        if self.tabs.is_empty() {
            self.new_tab("shell".into(), ws.root.clone(), None, None, None)?;
        }
        self.active = 0;
        self.sync_refs();
        Ok(())
    }

    pub fn current_pane(&mut self) -> Option<&mut Pane> {
        let tab = self.tabs.get_mut(self.active)?;
        let f = tab.focus.min(tab.panes.len().saturating_sub(1));
        tab.panes.get_mut(f)
    }

    fn sync_refs(&self) {
        let refs = self
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(ti, t)| {
                t.panes.iter().enumerate().filter_map(move |(pi, p)| {
                    p.pid.map(|pid| PaneRef {
                        pid,
                        tab: ti,
                        pane: pi,
                        tab_name: t.name.clone(),
                        key: p.key.clone(),
                    })
                })
            })
            .collect();
        *self.pane_refs.lock().unwrap() = refs;
    }

    /// Cierra paneles cuyo shell terminó. Devuelve si cambió algo.
    fn reap(&mut self) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            let before = tab.panes.len();
            tab.panes.retain_mut(|p| !p.is_exited());
            if tab.panes.len() != before {
                changed = true;
                tab.focus = tab.focus.min(tab.panes.len().saturating_sub(1));
            }
        }
        let before = self.tabs.len();
        self.tabs.retain(|t| !t.panes.is_empty());
        if self.tabs.len() != before {
            changed = true;
        }
        if self.tabs.is_empty() {
            self.quit = true;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if changed {
            self.sync_refs();
        }
        changed
    }

    fn activate(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
            self.tabs[i].attention = false;
        }
    }

    // ─────────────────────────── agentes ────────────────────────────

    fn on_agents(&mut self, mut agents: Vec<AgentInfo>) {
        let ws = self.workspace.name.clone();
        let mut alerts = Vec::new();
        for a in &mut agents {
            if let (Some(t), Some(p)) = (a.tab, a.pane) {
                let Some(pane) = self.tabs.get(t).and_then(|tab| tab.panes.get(p)) else {
                    a.tab = None;
                    a.pane = None;
                    continue;
                };
                a.workspace = Some(ws.clone());
                let patterns = self
                    .harnesses
                    .iter()
                    .find(|h| h.id == a.harness)
                    .map(|h| h.waiting_patterns.clone())
                    .unwrap_or_default();
                a.status = if pane.since_output() < Duration::from_millis(1500) {
                    AgentStatus::Working
                } else if a.status == AgentStatus::Waiting
                    || is_waiting(&pane.tail_text(10), &patterns)
                {
                    AgentStatus::Waiting
                } else {
                    AgentStatus::Idle
                };
            }
            let prev = self.prev_status.insert(a.id.clone(), a.status);
            if prev == Some(AgentStatus::Working) && a.status != AgentStatus::Working {
                if let Some(t) = a.tab.filter(|&t| t != self.active) {
                    self.tabs[t].attention = true;
                    let what = if a.status == AgentStatus::Waiting {
                        "pide input"
                    } else {
                        "terminó"
                    };
                    alerts.push(format!(
                        "{} en #{} {} {what}",
                        a.harness_name,
                        t + 1,
                        self.tabs[t].name
                    ));
                }
            }
        }
        // Primero los de este workspace.
        agents.sort_by_key(|a| (a.tab.is_none(), a.tab, a.started_at));
        self.agents = agents;
        self.agent_sel = self.agent_sel.min(self.agents.len().saturating_sub(1));
        if let Some(msg) = alerts.pop() {
            self.flash(msg);
        }
    }

    // ─────────────────────────── entrada ────────────────────────────

    fn on_event(&mut self, ev: Event) {
        if matches!(ev, Event::Key(_) | Event::Paste(_)) {
            self.last_input = Instant::now();
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Paste(text) => match &mut self.mode {
                Mode::Picker(p) => p.filter.push_str(&text),
                Mode::Input(i) => i.buf.push_str(text.trim_end_matches(['\r', '\n'])),
                _ => {
                    if let Some(p) = self.current_pane() {
                        let bytes = if p.bracketed_paste() {
                            format!("\x1b[200~{text}\x1b[201~")
                        } else {
                            text.replace("\r\n", "\r").replace('\n', "\r")
                        };
                        p.input(bytes.as_bytes());
                    }
                }
            },
            _ => {}
        }
    }

    fn is_prefix(&self, k: &KeyEvent) -> bool {
        k.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&self.cfg.prefix))
    }

    fn on_key(&mut self, k: KeyEvent) {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.key_normal(k),
            Mode::Prefix => self.key_prefix(k),
            Mode::Sidebar => self.key_sidebar(k),
            Mode::Picker(p) => self.key_picker(p, k),
            Mode::Input(i) => self.key_input(i, k),
            Mode::Help => {}
            Mode::Usage => self.key_usage(k),
        }
    }

    fn key_normal(&mut self, k: KeyEvent) {
        if self.is_prefix(&k) {
            self.mode = Mode::Prefix;
            return;
        }
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let page = (self.body.height / 2).max(1) as isize;
        match k.code {
            KeyCode::PageUp if shift => {
                if let Some(p) = self.current_pane() {
                    p.scroll_by(page);
                }
            }
            KeyCode::PageDown if shift => {
                if let Some(p) = self.current_pane() {
                    p.scroll_by(-page);
                }
            }
            _ => {
                if let Some(p) = self.current_pane() {
                    if let Some(bytes) = keys::key_to_bytes(k, p.application_cursor()) {
                        p.input(&bytes);
                    }
                }
            }
        }
    }

    fn key_prefix(&mut self, k: KeyEvent) {
        if self.is_prefix(&k) {
            // Prefijo dos veces: envía el Ctrl+<prefijo> literal.
            if let (Some(b), Some(p)) = (keys::ctrl_byte(self.cfg.prefix), self.current_pane()) {
                p.input(&[b]);
            }
            return;
        }
        let action = match k.code {
            KeyCode::Char('c') | KeyCode::Char('t') => Action::NewTab,
            KeyCode::Char('a') => Action::PickHarness,
            KeyCode::Char('n') | KeyCode::Right => Action::NextTab,
            KeyCode::Char('p') | KeyCode::Left => Action::PrevTab,
            KeyCode::Char('x') => Action::ClosePane,
            KeyCode::Char('v') | KeyCode::Char('|') | KeyCode::Char('%') => Action::Split,
            KeyCode::Char('o') => Action::NextPane,
            KeyCode::Char('b') => Action::ToggleSidebar,
            KeyCode::Char('s') => Action::Sessions,
            KeyCode::Char('e') => Action::Team,
            KeyCode::Char('g') | KeyCode::Tab => Action::FocusSidebar,
            KeyCode::Char('w') => Action::PickWorkspace,
            KeyCode::Char('W') => Action::NewWorkspace,
            KeyCode::Char('S') => Action::SaveWorkspace,
            KeyCode::Char('r') | KeyCode::Char(',') => Action::RenameTab,
            KeyCode::Char('u') => Action::Usage,
            KeyCode::Char('?') | KeyCode::Char('h') => Action::Help,
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char(':') => {
                self.open_palette();
                return;
            }
            KeyCode::Char('[') => {
                let page = (self.body.height / 2).max(1) as isize;
                if let Some(p) = self.current_pane() {
                    p.scroll_by(page);
                }
                return;
            }
            KeyCode::Char(c @ '1'..='9') => {
                self.activate(c as usize - '1' as usize);
                return;
            }
            KeyCode::Esc => return,
            _ => {
                self.flash("atajo desconocido · prefijo + ? para la ayuda");
                return;
            }
        };
        self.run_action(action);
    }

    fn key_sidebar(&mut self, k: KeyEvent) {
        self.mode = Mode::Sidebar;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.agent_sel = self.agent_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.agent_sel + 1 < self.agents.len() {
                    self.agent_sel += 1;
                }
            }
            KeyCode::Enter => {
                if let Some(a) = self.agents.get(self.agent_sel).cloned() {
                    match (a.tab, a.pane) {
                        (Some(t), Some(p)) if t < self.tabs.len() => {
                            self.activate(t);
                            self.tabs[t].focus = p.min(self.tabs[t].panes.len() - 1);
                            self.mode = Mode::Normal;
                        }
                        _ => self.open_agent_picker(&a),
                    }
                }
            }
            KeyCode::Esc | KeyCode::Tab | KeyCode::Char('q') => self.mode = Mode::Normal,
            _ if self.is_prefix(&k) => self.mode = Mode::Prefix,
            _ => {}
        }
    }

    fn key_picker(&mut self, mut p: Picker, k: KeyEvent) {
        let vis = p.visible();
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => {
                if p.sel + 1 < vis.len() {
                    p.sel += 1;
                }
            }
            KeyCode::Enter => {
                if let Some(&i) = vis.get(p.sel) {
                    if !p.items[i].enabled {
                        // Opción no disponible: se explica y la lista sigue abierta.
                        let why = p.items[i].detail.clone();
                        self.mode = Mode::Picker(p);
                        self.flash(why);
                        return;
                    }
                    let action = p.items[i].action.clone();
                    self.run_action(action);
                }
                return;
            }
            KeyCode::Backspace => {
                p.filter.pop();
                p.sel = 0;
            }
            _ if keys::text_char(&k).is_some() => {
                p.filter.extend(keys::text_char(&k));
                p.sel = 0;
            }
            _ => {}
        }
        self.mode = Mode::Picker(p);
    }

    fn key_input(&mut self, mut i: Input, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {}
            KeyCode::Enter => {
                let text = i.buf.trim().to_string();
                if !text.is_empty() {
                    self.apply_input(i.purpose, text);
                }
            }
            KeyCode::Backspace => {
                i.buf.pop();
                self.mode = Mode::Input(i);
            }
            _ if keys::text_char(&k).is_some() => {
                i.buf.extend(keys::text_char(&k));
                self.mode = Mode::Input(i);
            }
            _ => self.mode = Mode::Input(i),
        }
    }

    fn apply_input(&mut self, purpose: InputPurpose, text: String) {
        match purpose {
            InputPurpose::RenameTab => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.name = text;
                }
                self.sync_refs();
            }
            InputPurpose::SaveWorkspaceAs => {
                self.workspace.name = text;
                match self.save_workspace() {
                    Ok(p) => self.flash(format!("workspace guardado en {}", p.display())),
                    Err(e) => self.flash(format!("error: {e}")),
                }
            }
            InputPurpose::NewWorkspace => {
                let root = self.current_cwd();
                let mut ws = Workspace::new(text, root);
                ws.tabs.push(TabSpec::shell("shell"));
                match ws.save() {
                    Ok(_) => self.switch_workspace(ws),
                    Err(e) => self.flash(format!("error: {e}")),
                }
            }
        }
    }

    fn current_cwd(&self) -> PathBuf {
        self.tabs
            .get(self.active)
            .map(|t| t.cwd.clone())
            .unwrap_or_else(|| self.workspace.root.clone())
    }

    // ─────────────────────────── acciones ───────────────────────────

    pub fn run_action(&mut self, a: Action) {
        if let Err(e) = self.do_action(a) {
            self.flash(format!("error: {e}"));
        }
    }

    fn do_action(&mut self, a: Action) -> Result<()> {
        {
            match a {
                Action::NewTab => {
                    let name = format!("shell{}", self.tabs.len() + 1);
                    let cwd = self.current_cwd();
                    self.new_tab(name, cwd, None, None, None)?;
                }
                Action::LaunchHarness(i) => {
                    let h = self.harnesses[i].clone();
                    let cwd = self.current_cwd();
                    self.new_tab(h.id.clone(), cwd, Some(h.command.clone()), None, None)?;
                    self.flash(format!("lanzando {}…", h.name));
                }
                Action::OpenWorkspace(name) => {
                    let ws = Workspace::load(&name)?;
                    self.switch_workspace(ws);
                }
                Action::PickHarness => self.open_harness_picker(),
                Action::PickWorkspace => self.open_workspace_picker(),
                Action::NewWorkspace => {
                    self.mode = Mode::Input(Input {
                        prompt: format!("Nuevo workspace (raíz: {})", self.current_cwd().display()),
                        buf: String::new(),
                        purpose: InputPurpose::NewWorkspace,
                    })
                }
                Action::Split => {
                    let cwd = self.current_cwd();
                    let (rows, cols) = (self.body.height, self.body.width / 2);
                    let role = self.tabs.get(self.active).and_then(|t| t.role.clone());
                    let pane = self.spawn_pane(&cwd, None, role.as_deref(), rows, cols)?;
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        t.panes.push(pane);
                        t.focus = t.panes.len() - 1;
                    }
                    self.sync_refs();
                }
                Action::NextPane => {
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        t.focus = (t.focus + 1) % t.panes.len().max(1);
                    }
                }
                Action::ClosePane => {
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        if !t.panes.is_empty() {
                            let f = t.focus.min(t.panes.len() - 1);
                            t.panes.remove(f);
                            t.focus = f.saturating_sub(1);
                        }
                    }
                    self.reap();
                }
                Action::NextTab => {
                    let n = self.tabs.len().max(1);
                    self.activate((self.active + 1) % n);
                }
                Action::PrevTab => {
                    let n = self.tabs.len().max(1);
                    self.activate((self.active + n - 1) % n);
                }
                Action::ToggleSidebar => self.sidebar = !self.sidebar,
                Action::FocusSidebar => {
                    self.sidebar = true;
                    self.mode = Mode::Sidebar;
                }
                Action::SaveWorkspace => {
                    if self.ws_saved {
                        let p = self.save_workspace()?;
                        self.flash(format!("workspace guardado en {}", p.display()));
                    } else {
                        self.mode = Mode::Input(Input {
                            prompt: "Guardar workspace como".into(),
                            buf: self.workspace.name.clone(),
                            purpose: InputPurpose::SaveWorkspaceAs,
                        });
                    }
                }
                Action::RenameTab => {
                    let current = self
                        .tabs
                        .get(self.active)
                        .map(|t| t.name.clone())
                        .unwrap_or_default();
                    self.mode = Mode::Input(Input {
                        prompt: "Renombrar pestaña".into(),
                        buf: current,
                        purpose: InputPurpose::RenameTab,
                    });
                }
                Action::Usage => {
                    self.mode = Mode::Usage;
                    self.request_usage();
                }
                Action::Team => self.open_team_view(),
                Action::FocusTab(i) => self.activate(i),
                Action::Sessions => {
                    if self.send_usage(UsageReq::Sessions) {
                        self.usage.sessions_pending = true;
                        self.flash("leyendo las sesiones de los agentes…");
                    }
                }
                Action::SessionMenu(s) => self.open_session_menu(&s),
                Action::FocusAgent(id) => {
                    let target = self
                        .agents
                        .iter()
                        .find(|a| a.id == id)
                        .and_then(|a| Some((a.tab?, a.pane?)));
                    if let Some((t, p)) = target.filter(|(t, _)| *t < self.tabs.len()) {
                        self.activate(t);
                        self.tabs[t].focus = p.min(self.tabs[t].panes.len().saturating_sub(1));
                    }
                }
                Action::OpenAgent {
                    name,
                    cwd,
                    command,
                    kill,
                } => {
                    if let Some((pid, started)) = kill {
                        if !turan_core::detect::terminate(pid, started) {
                            anyhow::bail!("no se pudo cerrar el proceso {pid}");
                        }
                    }
                    self.new_tab(name, cwd, command, None, None)?;
                }
                Action::Help => self.mode = Mode::Help,
                Action::Quit => self.quit = true,
            }
        }
        Ok(())
    }

    fn switch_workspace(&mut self, ws: Workspace) {
        if self.ws_saved {
            let _ = self.save_workspace();
        }
        self.workspace = ws.clone();
        self.ws_saved = true;
        if let Err(e) = self.load_tabs(&ws) {
            self.flash(format!("error: {e}"));
        } else {
            self.flash(format!("workspace '{}'", ws.name));
        }
    }

    fn save_workspace(&mut self) -> Result<PathBuf> {
        let root = self.workspace.root.clone();
        self.workspace.tabs = self
            .tabs
            .iter()
            .map(|t| TabSpec {
                name: t.name.clone(),
                cwd: if t.cwd == root {
                    None
                } else {
                    Some(
                        t.cwd
                            .strip_prefix(&root)
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|_| t.cwd.clone()),
                    )
                },
                command: t.panes.first().and_then(|p| p.command.clone()),
                split: t
                    .panes
                    .get(1)
                    .map(|p| p.command.clone().unwrap_or_default()),
                role: t.role.clone(),
            })
            .collect();
        let p = self.workspace.save()?;
        self.ws_saved = true;
        Ok(p)
    }

    fn open_harness_picker(&mut self) {
        let mut items: Vec<PickItem> = self
            .harnesses
            .iter()
            .enumerate()
            .map(|(i, h)| PickItem {
                label: h.name.clone(),
                detail: if self.installed[i] {
                    h.command.clone()
                } else {
                    format!("{} · no instalado", h.command)
                },
                action: Action::LaunchHarness(i),
                enabled: self.installed[i],
            })
            .collect();
        items.sort_by_key(|it| !it.enabled);
        self.mode = Mode::Picker(Picker {
            title: " Lanzar agente ".into(),
            items,
            filter: String::new(),
            sel: 0,
            wide: false,
        });
    }

    fn open_workspace_picker(&mut self) {
        let mut items: Vec<PickItem> = Workspace::list()
            .unwrap_or_default()
            .into_iter()
            .map(|w| PickItem {
                detail: format!("{} · {} pestañas", w.root.display(), w.tabs.len()),
                enabled: w.name != self.workspace.name,
                action: Action::OpenWorkspace(w.name.clone()),
                label: w.name,
            })
            .collect();
        items.push(PickItem {
            label: "+ Nuevo workspace".into(),
            detail: "en el directorio actual".into(),
            action: Action::NewWorkspace,
            enabled: true,
        });
        self.mode = Mode::Picker(Picker {
            title: " Workspaces ".into(),
            items,
            filter: String::new(),
            sel: 0,
            wide: false,
        });
    }

    fn open_palette(&mut self) {
        let entries: [(&str, &str, Action); 17] = [
            ("Nueva pestaña", "c", Action::NewTab),
            ("Lanzar agente…", "a", Action::PickHarness),
            ("Cambiar de workspace…", "w", Action::PickWorkspace),
            ("Nuevo workspace", "W", Action::NewWorkspace),
            ("Guardar workspace", "S", Action::SaveWorkspace),
            ("Dividir panel", "v", Action::Split),
            ("Siguiente panel", "o", Action::NextPane),
            ("Cerrar panel", "x", Action::ClosePane),
            ("Siguiente pestaña", "n", Action::NextTab),
            ("Pestaña anterior", "p", Action::PrevTab),
            ("Renombrar pestaña", "r", Action::RenameTab),
            ("Sesiones de los agentes…", "s", Action::Sessions),
            ("Equipo: roles, tareas y mensajes", "e", Action::Team),
            ("Mostrar/ocultar agentes", "b", Action::ToggleSidebar),
            ("Uso de modelos", "u", Action::Usage),
            ("Ayuda", "?", Action::Help),
            ("Salir", "q", Action::Quit),
        ];
        let items = entries
            .into_iter()
            .map(|(l, k, a)| PickItem {
                label: l.into(),
                detail: format!("prefijo + {k}"),
                action: a,
                enabled: true,
            })
            .collect();
        self.mode = Mode::Picker(Picker {
            title: " Comandos ".into(),
            items,
            filter: String::new(),
            sel: 0,
            wide: false,
        });
    }
}

impl App {
    // ─────────────────────────── agentes externos ───────────────────────────

    /// Opciones para un agente que corre fuera de turan: su terminal es de otro programa, así
    /// que se ofrece continuar la conversación aquí.
    fn open_agent_picker(&mut self, a: &AgentInfo) {
        let Some(cwd) = a.cwd.as_deref().map(PathBuf::from).filter(|p| p.is_dir()) else {
            self.flash(format!(
                "{} (pid {}) corre fuera de turan y no se conoce su carpeta",
                a.harness_name, a.pid
            ));
            return;
        };
        let Some(h) = self.harnesses.iter().find(|h| h.id == a.harness).cloned() else {
            return;
        };
        let place = cwd.display().to_string();
        let mut items = Vec::new();
        let open = |command: Option<String>, kill: Option<(u32, u64)>| Action::OpenAgent {
            name: h.id.clone(),
            cwd: cwd.clone(),
            command,
            kill,
        };
        if let Some(fork) = &h.fork {
            items.push(PickItem {
                label: "Bifurcar la conversación aquí".into(),
                detail: format!("{fork} · el original sigue abierto"),
                action: open(Some(fork.clone()), None),
                enabled: true,
            });
        }
        if let Some(resume) = &h.resume {
            items.push(PickItem {
                label: "Traer la conversación aquí".into(),
                detail: format!("cierra pid {} y ejecuta {resume}", a.pid),
                action: open(Some(resume.clone()), Some((a.pid, a.started_at))),
                enabled: true,
            });
            if h.fork.is_none() {
                items.push(PickItem {
                    label: "Retomar también aquí".into(),
                    detail: format!("{resume} · el original sigue abierto"),
                    action: open(Some(resume.clone()), None),
                    enabled: true,
                });
            }
        }
        items.push(PickItem {
            label: format!("Nueva sesión de {}", h.name),
            detail: format!("{} en su carpeta", h.command),
            action: open(Some(h.command.clone()), None),
            enabled: true,
        });
        items.push(PickItem {
            label: "Shell en su carpeta".into(),
            detail: place.clone(),
            action: Action::OpenAgent {
                name: "shell".into(),
                cwd: cwd.clone(),
                command: None,
                kill: None,
            },
            enabled: true,
        });
        self.mode = Mode::Picker(Picker {
            title: format!(" {} · pid {} · {} ", h.name, a.pid, place),
            items,
            filter: String::new(),
            sel: 0,
            wide: false,
        });
    }

    // ─────────────────────────── sesiones ───────────────────────────

    /// Lista de conversaciones de los agentes (últimos 30 días); se filtra escribiendo.
    fn open_sessions_picker(&mut self, sessions: Vec<SessionInfo>) {
        // Solo si no hay otro overlay abierto (el usuario pudo cambiar de modo mientras se leía).
        if !matches!(self.mode, Mode::Normal | Mode::Prefix | Mode::Sidebar) {
            return;
        }
        self.status = None;
        if sessions.is_empty() {
            self.flash("no hay sesiones de agentes en los últimos 30 días");
            return;
        }
        let n = sessions.len();
        let items = sessions
            .into_iter()
            .map(|s| {
                let resumable = self
                    .harnesses
                    .iter()
                    .any(|h| h.id == s.harness && h.resume_id.is_some());
                PickItem {
                    label: trunc(&s.title, 64),
                    detail: format!(
                        "{} · {} · {} · {}{}",
                        s.harness,
                        s.project,
                        usage::fmt_ago(s.updated),
                        usage::fmt_tokens(s.tokens.total()),
                        if resumable {
                            ""
                        } else {
                            " · no se puede retomar"
                        }
                    ),
                    enabled: true,
                    action: Action::SessionMenu(Box::new(s)),
                }
            })
            .collect();
        self.mode = Mode::Picker(Picker {
            title: format!(" Sesiones de los agentes · {n} en 30 días · escribe para filtrar "),
            items,
            filter: String::new(),
            sel: 0,
            wide: true,
        });
    }

    /// Opciones para una sesión del historial: retomarla, bifurcarla o abrir su carpeta.
    fn open_session_menu(&mut self, s: &SessionInfo) {
        let Some(h) = self.harnesses.iter().find(|h| h.id == s.harness).cloned() else {
            self.flash(format!("harness desconocido: {}", s.harness));
            return;
        };
        let dir = s.cwd.as_deref().map(PathBuf::from).filter(|p| p.is_dir());
        let (cwd, where_) = match &dir {
            Some(d) => (d.clone(), d.display().to_string()),
            None => (
                self.current_cwd(),
                "su carpeta no existe o no se conoce: se abre en la actual".into(),
            ),
        };
        let open = |name: &str, command: Option<String>| Action::OpenAgent {
            name: name.into(),
            cwd: cwd.clone(),
            command,
            kill: None,
        };
        // Si ya corre en una pestaña de turan, lo primero es ir a ella.
        let running = self
            .agents
            .iter()
            .find(|a| a.harness == s.harness && a.tab.is_some() && a.command.contains(&s.id));
        let mut items = Vec::new();
        if let Some(a) = running {
            items.push(PickItem {
                label: "Ir a su pestaña".into(),
                detail: format!("ya corre en «{}»", a.tab_name.clone().unwrap_or_default()),
                action: Action::FocusAgent(a.id.clone()),
                enabled: true,
            });
        }
        match h.session_command(&s.id, false) {
            Some(c) => items.push(PickItem {
                label: "Retomar la conversación".into(),
                detail: c.clone(),
                action: open(&h.id, Some(c)),
                enabled: true,
            }),
            None => items.push(PickItem {
                label: "Retomar la conversación".into(),
                detail: format!(
                    "{} no permite retomar una sesión concreta{}",
                    h.name,
                    h.resume
                        .as_ref()
                        .map(|r| format!(" (en su carpeta, {r} abre la última)"))
                        .unwrap_or_default()
                ),
                action: open(&h.id, h.resume.clone()),
                enabled: false,
            }),
        }
        if let Some(c) = h.session_command(&s.id, true) {
            items.push(PickItem {
                label: "Bifurcar: copia nueva, la original no cambia".into(),
                detail: c.clone(),
                action: open(&h.id, Some(c)),
                enabled: true,
            });
        }
        items.push(PickItem {
            label: format!("Nueva sesión de {} en su carpeta", h.name),
            detail: h.command.clone(),
            action: open(&h.id, Some(h.command.clone())),
            enabled: true,
        });
        items.push(PickItem {
            label: "Shell en su carpeta".into(),
            detail: where_.clone(),
            action: open("shell", None),
            enabled: true,
        });
        let mut title = format!(" {} · {} ", h.name, trunc(&s.title, 50));
        if dir.is_none() {
            title.push_str("· carpeta desconocida ");
        }
        self.mode = Mode::Picker(Picker {
            title,
            items,
            filter: String::new(),
            sel: 0,
            wide: true,
        });
    }

    // ─────────────────────────── uso de modelos ───────────────────────────

    /// Envía una petición al hilo que lee los historiales (lo crea la primera vez). Un solo
    /// `Scanner` sirve a la vista de uso y al navegador de sesiones, con lectura incremental.
    fn send_usage(&mut self, req: UsageReq) -> bool {
        if self.usage.tx.is_none() {
            let (req_tx, req_rx) = mpsc::channel::<UsageReq>();
            let (res_tx, res_rx) = mpsc::channel();
            let wake = self.wake_tx.clone();
            let prices = self.cfg.prices.clone();
            let spawned = std::thread::Builder::new()
                .name("turan-usage".into())
                .spawn(move || {
                    let longest = USAGE_PERIODS.iter().map(|p| p.1).max().unwrap_or(30);
                    let mut sc = Scanner::new(usage::start_of_days_ago(longest));
                    while let Ok(first) = req_rx.recv() {
                        // Agrupa las peticiones acumuladas: una lectura atiende a todas.
                        let (mut report, mut sessions) = (false, false);
                        for r in std::iter::once(first).chain(req_rx.try_iter()) {
                            match r {
                                UsageReq::Report => report = true,
                                UsageReq::Sessions => sessions = true,
                            }
                        }
                        let t0 = Instant::now();
                        sc.refresh();
                        let mut out = Vec::new();
                        if sessions {
                            out.push(UsageRes::Sessions(sc.sessions()));
                        }
                        if report {
                            let now = usage::now();
                            let periods = USAGE_PERIODS
                                .iter()
                                .map(|(_, d)| {
                                    sc.summarize(usage::start_of_days_ago(*d), now, &prices)
                                })
                                .collect();
                            out.push(UsageRes::Report(UsageReport {
                                periods,
                                at: Instant::now(),
                                took: t0.elapsed(),
                            }));
                        }
                        for r in out {
                            if res_tx.send(r).is_err() {
                                return;
                            }
                        }
                        let _ = wake.try_send(());
                    }
                });
            if spawned.is_err() {
                self.flash("no se pudo iniciar el lector de historiales");
                return false;
            }
            self.usage.tx = Some(req_tx);
            self.usage.rx = Some(res_rx);
        }
        self.usage
            .tx
            .as_ref()
            .is_some_and(|tx| tx.send(req).is_ok())
    }

    /// Pide un recálculo de las estadísticas de uso.
    fn request_usage(&mut self) {
        if self.send_usage(UsageReq::Report) {
            self.usage.loading = true;
            self.usage.last_request = Some(Instant::now());
        }
    }

    /// Recoge resultados y, con la vista abierta, refresca cada 30 s. Devuelve si cambió algo.
    fn poll_usage(&mut self) -> bool {
        let mut changed = false;
        let mut sessions = None;
        if let Some(rx) = &self.usage.rx {
            while let Ok(r) = rx.try_recv() {
                match r {
                    UsageRes::Report(r) => {
                        self.usage.report = Some(r);
                        self.usage.loading = false;
                    }
                    UsageRes::Sessions(s) => sessions = Some(s),
                }
                changed = true;
            }
        }
        if let Some(s) = sessions {
            if std::mem::take(&mut self.usage.sessions_pending) {
                self.open_sessions_picker(s);
            }
        }
        if matches!(self.mode, Mode::Usage)
            && !self.usage.loading
            && self
                .usage
                .last_request
                .is_some_and(|t| t.elapsed() > Duration::from_secs(30))
        {
            self.request_usage();
            changed = true;
        }
        changed
    }

    fn key_usage(&mut self, k: KeyEvent) {
        self.mode = Mode::Usage;
        if self.is_prefix(&k) {
            self.mode = Mode::Prefix;
            return;
        }
        let u = &mut self.usage;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char(c @ '1'..='9') => {
                let i = c as usize - '1' as usize;
                if i < USAGE_PERIODS.len() {
                    u.period = i;
                    u.scroll = 0;
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                u.period = u.period.saturating_sub(1);
                u.scroll = 0;
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                u.period = (u.period + 1) % USAGE_PERIODS.len();
                u.scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => u.scroll = u.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => u.scroll = u.scroll.saturating_add(1),
            KeyCode::PageUp => u.scroll = u.scroll.saturating_sub(10),
            KeyCode::PageDown => u.scroll = u.scroll.saturating_add(10),
            KeyCode::Char('r') => self.request_usage(),
            _ => {}
        }
    }
}

fn is_waiting(text: &str, extra: &[String]) -> bool {
    let t = text.to_lowercase();
    DEFAULT_WAITING.iter().any(|p| t.contains(p))
        || extra.iter().any(|p| t.contains(&p.to_lowercase()))
}

// ─────────────────────────────── equipo ───────────────────────────────

/// Pausa entre pegar un mensaje y pulsar Enter: algunos agentes toman un Enter
/// inmediato como parte del pegado.
const ENTER_DELAY: Duration = Duration::from_millis(350);
/// Tras entregar un mensaje a un rol, espera antes de entregarle otro.
const DELIVERY_COOLDOWN: Duration = Duration::from_secs(3);
/// No se escribe en la pestaña visible si el usuario tecleó hace menos de esto.
const TYPING_GRACE: Duration = Duration::from_secs(4);

/// Rol, su estado y el panel (pestaña, panel) donde corre su agente.
type RoleTarget = (String, &'static str, Option<(usize, usize)>);

/// Estado del equipo dentro de la interfaz: entrega el buzón y publica `state.json`.
pub struct TeamRt {
    pub team: Team,
    pub state: team::TeamState,
    last_tick: Instant,
    last_write: Instant,
    /// Enter pendientes tras pegar un mensaje: (pestaña, panel, cuándo).
    enters: Vec<(usize, usize, Instant)>,
    cooldown: HashMap<String, Instant>,
    /// Mensajes para el usuario que aún no ha visto en la vista de equipo.
    pub unread: usize,
}

impl TeamRt {
    fn new(team: Team) -> Self {
        Self {
            team,
            state: team::TeamState::default(),
            last_tick: Instant::now() - Duration::from_secs(10),
            last_write: Instant::now() - Duration::from_secs(10),
            enters: Vec::new(),
            cooldown: HashMap::new(),
            unread: 0,
        }
    }
}

impl App {
    /// Estado de cada rol y panel donde corre su agente.
    fn role_targets(&self, rt: &TeamRt) -> Vec<RoleTarget> {
        rt.team
            .file
            .roles
            .iter()
            .map(|r| {
                let Some(ti) = self
                    .tabs
                    .iter()
                    .position(|t| t.role.as_deref() == Some(&r.id))
                else {
                    return (r.id.clone(), "cerrado", None);
                };
                let Some(a) = self.agents.iter().find(|a| a.tab == Some(ti)) else {
                    return (r.id.clone(), "sin agente", None);
                };
                let pi = a.pane.unwrap_or(0);
                let pane = self.tabs[ti].panes.get(pi);
                let busy = pane.is_some_and(|p| p.since_output() < Duration::from_millis(1500));
                let patterns = self
                    .harnesses
                    .iter()
                    .find(|h| h.id == a.harness)
                    .map(|h| h.waiting_patterns.as_slice())
                    .unwrap_or_default();
                // Se mira la pantalla ahora: escribir en un diálogo (permisos, confianza en
                // la carpeta…) respondería por el usuario.
                let dialog = pane.is_some_and(|p| is_waiting(&p.tail_text(10), patterns));
                let status = if busy {
                    AgentStatus::Working
                } else if a.status == AgentStatus::Waiting || dialog {
                    AgentStatus::Waiting
                } else {
                    AgentStatus::Idle
                };
                (r.id.clone(), status.label(), Some((ti, pi)))
            })
            .collect()
    }

    /// Entrega mensajes y actualiza el estado del equipo. Devuelve si hay que redibujar.
    fn team_tick(&mut self) -> bool {
        let Some(mut rt) = self.team.take() else {
            return false;
        };
        let now = Instant::now();
        let mut dirty = false;

        // Enter de los mensajes pegados hace un momento.
        let tabs = &self.tabs;
        rt.enters.retain(|&(t, p, at)| {
            if at > now {
                return true;
            }
            if let Some(pane) = tabs.get(t).and_then(|x| x.panes.get(p)) {
                pane.write(b"\r");
            }
            false
        });

        if now.duration_since(rt.last_tick) >= Duration::from_millis(500) {
            rt.last_tick = now;
            let secs = team::now_secs();
            let targets = self.role_targets(&rt);
            let mut changed = false;
            for (id, status, _) in &targets {
                let st = rt.state.roles.entry(id.clone()).or_default();
                if st.status != *status {
                    if *status == AgentStatus::Idle.label() {
                        st.idle_since = secs;
                    }
                    st.status = status.to_string();
                    changed = true;
                }
            }

            let dir = rt.team.dir();
            let mut served: Vec<String> = Vec::new();
            for msg in team::pending(&dir) {
                if msg.to == team::USER {
                    if team::mark_delivered(&dir, &msg).is_ok() {
                        rt.unread += 1;
                        self.flash(format!("✉ {}: {} (prefijo + e)", msg.from, msg.text));
                        dirty = true;
                    }
                    continue;
                }
                if served.contains(&msg.to) {
                    continue; // uno por rol y vuelta
                }
                let Some((_, status, target)) = targets.iter().find(|(id, ..)| *id == msg.to)
                else {
                    // El rol ya no existe en equipo.toml.
                    let _ = team::mark_delivered(&dir, &msg);
                    self.flash(format!(
                        "✉ descartado: '{}' no es un rol del equipo",
                        msg.to
                    ));
                    continue;
                };
                served.push(msg.to.clone());
                let Some((ti, pi)) = *target else { continue };
                let cooling = rt.cooldown.get(&msg.to).is_some_and(|&t| t > now);
                let typing = ti == self.active && self.last_input.elapsed() < TYPING_GRACE;
                if *status != AgentStatus::Idle.label() || cooling || typing {
                    continue;
                }
                let Some(pane) = self.tabs[ti].panes.get(pi) else {
                    continue;
                };
                let text = msg.render();
                let bytes = if pane.bracketed_paste() {
                    format!("\x1b[200~{text}\x1b[201~")
                } else {
                    text
                };
                pane.write(bytes.as_bytes());
                rt.enters.push((ti, pi, now + ENTER_DELAY));
                rt.cooldown.insert(msg.to.clone(), now + DELIVERY_COOLDOWN);
                let _ = team::mark_delivered(&dir, &msg);
                let st = rt.state.roles.entry(msg.to.clone()).or_default();
                st.delivered_at = secs;
                changed = true;
                if ti != self.active {
                    self.tabs[ti].attention = true;
                }
                if msg.from != team::SYSTEM {
                    self.flash(format!("✉ {} → {}", msg.from, msg.to));
                }
                dirty = true;
            }

            if changed || rt.last_write.elapsed() >= Duration::from_secs(3) {
                rt.state.updated = secs;
                if team::write_state(&dir, &rt.state).is_ok() {
                    rt.last_write = now;
                }
            }
        }
        self.team = Some(rt);
        dirty
    }

    fn open_team_view(&mut self) {
        let Some(rt) = self.team.as_ref() else {
            self.flash("este workspace no es un equipo (crea uno con `turan team init`)");
            return;
        };
        let dir = rt.team.dir();
        let board = team::read_board(&dir).unwrap_or_default();
        let targets = self.role_targets(rt);
        let mut items = Vec::new();
        for r in &rt.team.file.roles {
            let status = targets
                .iter()
                .find(|(id, ..)| *id == r.id)
                .map(|t| t.1)
                .unwrap_or("cerrado");
            let open = board
                .tasks
                .iter()
                .filter(|t| t.to.as_deref() == Some(&r.id) && t.status != team::TaskStatus::Done)
                .count();
            let tab = self
                .tabs
                .iter()
                .position(|t| t.role.as_deref() == Some(&r.id));
            items.push(PickItem {
                label: format!("{:<10} {:<13} {open} tareas abiertas", r.id, status),
                detail: r.title(),
                action: tab.map(Action::FocusTab).unwrap_or(Action::Help),
                enabled: tab.is_some(),
            });
        }
        for t in board
            .tasks
            .iter()
            .rev()
            .filter(|t| t.status != team::TaskStatus::Done)
            .take(30)
        {
            items.push(PickItem {
                label: format!(
                    "#{:<3} {:<10} {:<9} {}",
                    t.id,
                    t.to.as_deref().unwrap_or("-"),
                    t.status.label(),
                    trunc(&t.title, 70)
                ),
                detail: t.note.clone().unwrap_or_else(|| format!("de {}", t.from)),
                action: Action::Help,
                enabled: false,
            });
        }
        for m in team::delivered_to(&dir, team::USER, 20) {
            items.push(PickItem {
                label: format!(
                    "✉ {:<10} {}",
                    m.from,
                    trunc(&m.text.split_whitespace().collect::<Vec<_>>().join(" "), 80)
                ),
                detail: m.text.clone(),
                action: Action::Help,
                enabled: false,
            });
        }
        let title = format!(
            " Equipo {} · roles, tareas abiertas y mensajes para ti ",
            rt.team.name()
        );
        if let Some(rt) = self.team.as_mut() {
            rt.unread = 0;
        }
        self.mode = Mode::Picker(Picker {
            title,
            items,
            filter: String::new(),
            sel: 0,
            wide: true,
        });
    }
}
