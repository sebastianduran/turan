//! Eventos de agentes enviados por hooks (`turan hook <harness> <evento>`).
//! Se guardan como JSON Lines en `events.jsonl`; turan y la extensión de VS Code los leen.

use crate::detect::AgentStatus;
use crate::paths;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{SystemTime, UNIX_EPOCH};

const TAIL_BYTES: u64 = 256 * 1024;
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentEvent {
    pub ts: u64,
    pub harness: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn append(ev: &AgentEvent) -> Result<()> {
    let path = paths::events_file();
    std::fs::create_dir_all(path.parent().unwrap())?;
    compact_if_large(&path);
    let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
    let mut line = serde_json::to_string(ev)?;
    line.push('\n');
    f.write_all(line.as_bytes())?;
    Ok(())
}

/// Eventos de los últimos `max_age` segundos (lee solo la cola del fichero).
pub fn read_recent(max_age: u64) -> Vec<AgentEvent> {
    let path = paths::events_file();
    let Ok(mut f) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len > TAIL_BYTES {
        let _ = f.seek(SeekFrom::Start(len - TAIL_BYTES));
    }
    let mut text = String::new();
    let mut raw = Vec::new();
    if f.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    text.push_str(&String::from_utf8_lossy(&raw));
    let cutoff = now_secs().saturating_sub(max_age);
    text.lines()
        .filter_map(|l| serde_json::from_str::<AgentEvent>(l).ok())
        .filter(|e| e.ts >= cutoff)
        .collect()
}

fn compact_if_large(path: &std::path::Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_BYTES {
        return;
    }
    if let Ok(text) = std::fs::read_to_string(path) {
        let lines: Vec<&str> = text.lines().collect();
        let keep = lines[lines.len().saturating_sub(1000)..].join("\n");
        let _ = std::fs::write(path, keep + "\n");
    }
}

/// `UserPromptSubmit`, `user-prompt-submit` → `user_prompt_submit`.
pub fn normalize_event(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c == '-' || c == ' ' {
            out.push('_');
        } else if c.is_uppercase() {
            if i > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Estado que implica un evento, si implica alguno.
pub fn status_for(event: &str) -> Option<AgentStatus> {
    match normalize_event(event).as_str() {
        "stop"
        | "subagent_stop"
        | "done"
        | "idle"
        | "agent_turn_complete"
        | "turn_complete"
        | "session_start" => Some(AgentStatus::Idle),
        "notification" | "permission" | "permission_request" | "waiting" | "needs_input"
        | "approval_requested" => Some(AgentStatus::Waiting),
        "user_prompt_submit" | "prompt" | "pre_tool_use" | "post_tool_use" | "start"
        | "working" | "busy" => Some(AgentStatus::Working),
        "session_end" | "exit" => Some(AgentStatus::Exited),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize_event("UserPromptSubmit"), "user_prompt_submit");
        assert_eq!(
            normalize_event("agent-turn-complete"),
            "agent_turn_complete"
        );
        assert_eq!(status_for("Stop"), Some(AgentStatus::Idle));
        assert_eq!(status_for("Notification"), Some(AgentStatus::Waiting));
        assert_eq!(status_for("PreToolUse"), Some(AgentStatus::Working));
        assert_eq!(status_for("whatever"), None);
    }
}
