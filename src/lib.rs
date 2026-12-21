//! Shared state model between the hook binary (writer) and the taskbar app (reader).
//!
//! Each Claude Code session gets one JSON file in the state directory, written by
//! `peek-hook.exe` on every hook event and read by `peek.exe`.
//! The directory is `state\` next to the executables (both live in one folder), never
//! under %LOCALAPPDATA%: the Claude desktop app is packaged, so writes from its child
//! processes into AppData may be virtualized and invisible to a normal process.

pub mod event;
pub mod settings;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn state_dir() -> PathBuf {
    std::env::var_os("PEEK_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(std::env::current_exe().ok()?.parent()?.join("state")))
        .unwrap_or_else(|| PathBuf::from("state"))
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Working,
    Waiting,
    Ready,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    pub session_id: String,
    pub state: State,
    #[serde(default)]
    pub cwd: String,
    /// Short detail: tool name, "permissão: Bash", "pergunta"...
    #[serde(default)]
    pub activity: String,
    /// Unix ms when the current state began.
    pub since: u64,
    /// Unix ms of the last hook event.
    pub updated: u64,
    #[serde(default)]
    pub transcript_path: String,
    /// The desktop app's own id for the session (`local_<uuid>`), taken from the
    /// hook's CLAUDE_CODE_HOST_SESSION_ID; used to open the chat via
    /// `claude://code/continue?session=<id>`. Empty for sessions outside the app.
    #[serde(default)]
    pub host_session_id: String,
}

/// Same rule the desktop app applies to `?session=` in its deep links.
pub fn is_host_session_id(id: &str) -> bool {
    id.strip_prefix("local_").is_some_and(|rest| {
        (1..=64).contains(&rest.len())
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// File for a session id; ids are UUIDs, anything else is filtered out.
pub fn session_file(id: &str) -> Option<PathBuf> {
    let clean: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!clean.is_empty()).then(|| state_dir().join(format!("{clean}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_session_ids() {
        assert!(is_host_session_id(
            "local_0f1e2d3c-aaaa-bbbb-cccc-1234567890ab"
        ));
        assert!(!is_host_session_id("local_"));
        assert!(!is_host_session_id("0f1e2d3c-aaaa"));
        assert!(!is_host_session_id("local_a/b"));
        assert!(!is_host_session_id(&format!("local_{}", "a".repeat(65))));
    }

    #[test]
    fn session_file_strips_path_tricks() {
        let f = session_file("..\\..\\x/y:z").unwrap();
        assert_eq!(f.file_name().unwrap(), "xyz.json");
        assert_eq!(f.parent().unwrap(), state_dir());
        assert!(session_file("../\\").is_none());
    }

    #[test]
    fn state_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&State::Waiting).unwrap(),
            "\"waiting\""
        );
    }
}
