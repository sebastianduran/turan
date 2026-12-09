//! Detección de agentes en ejecución.
//!
//! Recorre los procesos del sistema, los compara con el registro de harnesses,
//! descarta subprocesos del mismo agente y atribuye cada agente al panel de turan
//! que lo lanzó (si su cadena de padres pasa por el shell de ese panel).

use crate::events::{self, AgentEvent};
use crate::harness::Harness;
use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// Generando salida o ejecutando herramientas.
    Working,
    /// Necesita una respuesta del usuario (permiso, confirmación…).
    Waiting,
    /// Esperando un nuevo prompt.
    Idle,
    Exited,
}

impl AgentStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "trabajando",
            Self::Waiting => "espera input",
            Self::Idle => "inactivo",
            Self::Exited => "terminado",
        }
    }
}

/// Un panel de turan cuyo shell puede ser antecesor de un agente.
#[derive(Debug, Clone)]
pub struct PaneRef {
    pub pid: u32,
    pub tab: usize,
    pub pane: usize,
    pub tab_name: String,
    /// Valor de `TURAN_PANE` en el entorno del panel. Sirve cuando la cadena de padres se
    /// rompe (Git Bash en Windows lanza los programas desde procesos intermedios que terminan).
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInfo {
    /// `harness:pid`
    pub id: String,
    pub harness: String,
    pub harness_name: String,
    pub pid: u32,
    pub command: String,
    pub cwd: Option<String>,
    pub status: AgentStatus,
    pub cpu: f32,
    pub memory_mb: u64,
    pub started_at: u64,
    pub uptime_secs: u64,
    pub last_event: Option<String>,
    pub last_message: Option<String>,
    /// Workspace de turan donde corre (si se lanzó desde turan).
    pub workspace: Option<String>,
    pub tab: Option<usize>,
    pub pane: Option<usize>,
    pub tab_name: Option<String>,
}

pub struct Detector {
    sys: System,
    harnesses: Vec<Harness>,
    self_pid: u32,
}

impl Detector {
    pub fn new(harnesses: Vec<Harness>) -> Self {
        Self {
            sys: System::new(),
            harnesses,
            self_pid: std::process::id(),
        }
    }

    pub fn harnesses(&self) -> &[Harness] {
        &self.harnesses
    }

    /// Antecesores de `pid` (padre, abuelo…), sin ciclos.
    pub fn ancestors(&self, pid: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = Pid::from_u32(pid);
        for _ in 0..64 {
            let Some(parent) = self.sys.process(cur).and_then(|p| p.parent()) else {
                break;
            };
            if parent == cur || out.contains(&parent.as_u32()) {
                break;
            }
            out.push(parent.as_u32());
            cur = parent;
        }
        out
    }

    pub fn scan(&mut self, panes: &[PaneRef]) -> Vec<AgentInfo> {
        // Solo lo que se usa: sin E/S de disco (en macOS es un proc_pid_rusage por proceso en
        // cada pasada), raíz, entorno ni usuario. argv, ejecutable y cwd se leen una vez por
        // proceso (en macOS son llamadas sysctl/proc_pidinfo; en Windows, leer su memoria).
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cwd(UpdateKind::OnlyIfNotSet),
        );
        let now = events::now_secs();
        let recent = events::read_recent(6 * 3600);

        let mut matched: HashMap<u32, usize> = HashMap::new();
        for (pid, p) in self.sys.processes() {
            let pid = pid.as_u32();
            if pid == self.self_pid {
                continue;
            }
            // Ruta completa si se conoce: permite excluir apps de escritorio por ubicación.
            let name = match p.exe() {
                Some(exe) => exe.to_string_lossy(),
                None => p.name().to_string_lossy(),
            };
            let argv: Vec<String> = p
                .cmd()
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
            if let Some(i) = self.harnesses.iter().position(|h| h.matches(&name, &argv)) {
                matched.insert(pid, i);
            }
        }

        // Agentes sin panel por la cadena de padres: se busca `TURAN_PANE` en su entorno
        // (se lee solo para ellos, y una vez por proceso).
        let orphans: Vec<Pid> = matched
            .keys()
            .filter(|&&pid| {
                let anc = self.ancestors(pid);
                !panes.iter().any(|r| anc.contains(&r.pid))
            })
            .map(|&pid| Pid::from_u32(pid))
            .collect();
        if !orphans.is_empty() && !panes.is_empty() {
            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&orphans),
                false,
                ProcessRefreshKind::nothing().with_environ(UpdateKind::OnlyIfNotSet),
            );
        }

        let mut out = Vec::new();
        for (&pid, &hi) in &matched {
            let ancestors = self.ancestors(pid);
            // Subproceso / hilo del mismo agente → se cuenta solo el raíz.
            if ancestors.iter().any(|a| matched.get(a) == Some(&hi)) {
                continue;
            }
            let Some(p) = self.sys.process(Pid::from_u32(pid)) else {
                continue;
            };
            let h = &self.harnesses[hi];
            let cwd = p.cwd().map(|c| c.to_string_lossy().into_owned());
            let started_at = p.start_time();
            let cpu = p.cpu_usage();
            let command = p
                .cmd()
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ");

            let event = latest_event(&recent, h, cwd.as_deref(), started_at);
            let status = match event.and_then(|e| events::status_for(&e.event)) {
                Some(s) if s != AgentStatus::Exited => s,
                _ if cpu > 3.0 => AgentStatus::Working,
                _ => AgentStatus::Idle,
            };

            let pane = panes
                .iter()
                .find(|r| ancestors.contains(&r.pid))
                .or_else(|| {
                    let key = p.environ().iter().find_map(|e| {
                        e.to_str()?.strip_prefix("TURAN_PANE=").map(str::to_string)
                    })?;
                    panes.iter().find(|r| r.key == key)
                });
            out.push(AgentInfo {
                id: format!("{}:{pid}", h.id),
                harness: h.id.clone(),
                harness_name: h.name.clone(),
                pid,
                command: if command.is_empty() {
                    p.name().to_string_lossy().into_owned()
                } else {
                    command
                },
                cwd,
                status,
                cpu,
                memory_mb: p.memory() / (1024 * 1024),
                started_at,
                uptime_secs: now.saturating_sub(started_at),
                last_event: event.map(|e| e.event.clone()),
                last_message: event.and_then(|e| e.message.clone()),
                workspace: None,
                tab: pane.map(|r| r.tab),
                pane: pane.map(|r| r.pane),
                tab_name: pane.map(|r| r.tab_name.clone()),
            });
        }
        out.sort_by(|a, b| a.started_at.cmp(&b.started_at).then(a.pid.cmp(&b.pid)));
        out
    }
}

/// Cierra un agente para retomar su conversación en otro sitio. Solo actúa si el PID sigue
/// siendo el mismo proceso (mismo `started_at`). Pide salir con SIGTERM donde existe, para que
/// el agente guarde su sesión, y si no, lo termina. Espera hasta 3 s. Devuelve si ya no corre.
pub fn terminate(pid: u32, started_at: u64) -> bool {
    use sysinfo::Signal;
    let pid = Pid::from_u32(pid);
    let mut sys = System::new();
    let refresh = |sys: &mut System| {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
    };
    refresh(&mut sys);
    let Some(p) = sys.process(pid) else {
        return true;
    };
    if p.start_time() != started_at {
        // El PID ya es de otro proceso: el agente terminó.
        return true;
    }
    if p.kill_with(Signal::Term) != Some(true) {
        p.kill();
    }
    for i in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        refresh(&mut sys);
        match sys.process(pid) {
            None => return true,
            Some(p) if p.start_time() != started_at => return true,
            Some(p) if i == 20 => {
                p.kill();
            }
            _ => {}
        }
    }
    false
}

fn latest_event<'a>(
    events: &'a [AgentEvent],
    h: &Harness,
    cwd: Option<&str>,
    started_at: u64,
) -> Option<&'a AgentEvent> {
    let cwd = cwd.map(|c| paths::normalize(Path::new(c)));
    events
        .iter()
        .rev()
        .filter(|e| e.harness == h.id && e.ts + 2 >= started_at)
        .find(|e| match (&cwd, &e.cwd) {
            (Some(a), Some(b)) => *a == paths::normalize(Path::new(b)),
            _ => true,
        })
}
