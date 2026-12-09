//! Núcleo de **turan**: todo lo que no depende de la interfaz.
//!
//! - [`config`]: configuración de usuario (`config.toml`).
//! - [`harness`]: registro de harnesses de agentes (claude, codex, opencode…).
//! - [`workspace`]: workspaces persistentes con sus pestañas.
//! - [`detect`]: detección de agentes en ejecución a partir de los procesos del sistema.
//! - [`events`]: bus de eventos en disco alimentado por hooks (`turan hook …`).
//! - [`team`]: equipos de agentes (roles, buzón y tablero de tareas compartidos).
//! - [`usage`]: estadísticas de uso de modelos leídas de los registros locales de cada harness.

pub mod config;
pub mod detect;
pub mod events;
pub mod harness;
pub mod paths;
pub mod team;
pub mod usage;
pub mod workspace;

pub use config::Config;
pub use detect::{AgentInfo, AgentStatus, Detector, PaneRef};
pub use harness::Harness;
pub use workspace::{TabSpec, Workspace};
