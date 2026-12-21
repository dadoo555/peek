//! How one Claude Code hook event changes a session's state. Pure, so it can be tested;
//! the hook binary only does the file I/O around it.

use crate::{is_host_session_id, Session, State};
use serde_json::Value;

/// Tools that block on the user, so "working" would be wrong while they run.
const ASK_TOOLS: &[&str] = &["AskUserQuestion", "ExitPlanMode"];

/// Activity of a session running /compact by hand.
pub const MANUAL_COMPACT: &str = "compacting (manual)";

#[derive(Debug, PartialEq)]
pub enum Update {
    /// Leave the state file as it is.
    Keep,
    /// The session ended: remove its file.
    Delete,
    Write(Session),
}

/// The new state of the session after `event` (the hook's stdin JSON).
/// `prev` is the session's current state, `now` Unix ms, `host_id` the value of
/// CLAUDE_CODE_HOST_SESSION_ID (may be empty or invalid).
pub fn apply(event: &Value, prev: Option<&Session>, now: u64, host_id: &str) -> Update {
    let s = |k: &str| event.get(k).and_then(Value::as_str).unwrap_or("");
    let tool = s("tool_name");

    let (state, activity) = match s("hook_event_name") {
        // After a compaction the session "starts" again. Mid-turn the turn just goes on,
        // so keep the state; only a manual /compact ends in idle.
        "SessionStart" if s("source") == "compact" => match prev {
            Some(p) if p.activity != MANUAL_COMPACT => return Update::Keep,
            _ => (State::Idle, String::new()),
        },
        "SessionStart" => (State::Idle, String::new()),
        "UserPromptSubmit" => (State::Working, String::new()),
        "PreToolUse" if ASK_TOOLS.contains(&tool) => (State::Waiting, "question".into()),
        "PreToolUse" => (State::Working, tool.to_string()),
        "PostToolUse" => (State::Working, String::new()),
        "PreCompact" if s("trigger") == "manual" => (State::Working, MANUAL_COMPACT.into()),
        // The desktop app also writes the summary in the background while the chat is idle
        // ("compacted while you were away"); no Stop follows that, so it must not become
        // "working". Only a compaction inside a running turn shows up.
        "PreCompact" => match prev {
            Some(p) if p.state == State::Working => (State::Working, "compacting".into()),
            _ => return Update::Keep,
        },
        "PermissionRequest" => (State::Waiting, format!("permission: {tool}")),
        "Notification" => {
            // The idle reminder ("waiting for your input") comes after Stop: keep "ready".
            let kind = s("notification_type");
            let msg = s("message").to_lowercase();
            let is_permission =
                kind == "permission_prompt" || (kind.is_empty() && msg.contains("permission"));
            if !is_permission || prev.is_some_and(|p| p.state == State::Waiting) {
                return Update::Keep;
            }
            (State::Waiting, "permission".into())
        }
        "Stop" => (State::Ready, String::new()),
        "SessionEnd" => return Update::Delete,
        _ => return Update::Keep,
    };

    // Empty new values keep the old ones (not every event carries every field).
    let keep = |new: &str, old: Option<&String>| {
        if new.is_empty() {
            old.cloned().unwrap_or_default()
        } else {
            new.to_string()
        }
    };
    let host = if is_host_session_id(host_id) {
        host_id
    } else {
        ""
    };
    Update::Write(Session {
        session_id: s("session_id").to_string(),
        state,
        cwd: keep(s("cwd"), prev.map(|p| &p.cwd)),
        activity,
        since: match prev {
            Some(p) if p.state == state => p.since,
            _ => now,
        },
        updated: now,
        transcript_path: keep(s("transcript_path"), prev.map(|p| &p.transcript_path)),
        host_session_id: keep(host, prev.map(|p| &p.host_session_id)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOST: &str = "local_0f1e2d3c-aaaa-bbbb-cccc-1234567890ab";

    /// Feeds events in order, like the hook would, and returns the last state.
    fn run(events: &[Value]) -> Option<Session> {
        let mut cur: Option<Session> = None;
        for (i, e) in events.iter().enumerate() {
            match apply(e, cur.as_ref(), 1000 + i as u64, HOST) {
                Update::Keep => {}
                Update::Delete => cur = None,
                Update::Write(s) => cur = Some(s),
            }
        }
        cur
    }

    fn ev(name: &str, extra: Value) -> Value {
        let mut v = json!({ "session_id": "s1", "hook_event_name": name, "cwd": "C:\\work\\app" });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        v
    }

    fn state_of(events: &[Value]) -> (State, String) {
        let s = run(events).expect("session exists");
        (s.state, s.activity)
    }

    #[test]
    fn prompt_tool_and_stop() {
        let e = [
            ev("SessionStart", json!({ "source": "startup" })),
            ev("UserPromptSubmit", json!({})),
            ev("PreToolUse", json!({ "tool_name": "Bash" })),
        ];
        assert_eq!(state_of(&e), (State::Working, "Bash".into()));
        let mut e = e.to_vec();
        e.push(ev("Stop", json!({})));
        assert_eq!(state_of(&e).0, State::Ready);
    }

    #[test]
    fn questions_and_permissions_wait() {
        let q = [
            ev("UserPromptSubmit", json!({})),
            ev("PreToolUse", json!({ "tool_name": "AskUserQuestion" })),
        ];
        assert_eq!(state_of(&q), (State::Waiting, "question".into()));
        let p = [
            ev("UserPromptSubmit", json!({})),
            ev("PermissionRequest", json!({ "tool_name": "Bash" })),
        ];
        assert_eq!(state_of(&p), (State::Waiting, "permission: Bash".into()));
    }

    #[test]
    fn idle_reminder_keeps_ready() {
        let e = [
            ev("Stop", json!({})),
            ev(
                "Notification",
                json!({ "notification_type": "idle_prompt", "message": "Claude is waiting for your input" }),
            ),
        ];
        assert_eq!(state_of(&e).0, State::Ready);
    }

    #[test]
    fn permission_notification_waits_once() {
        let e = [
            ev("UserPromptSubmit", json!({})),
            ev("PermissionRequest", json!({ "tool_name": "Edit" })),
            ev(
                "Notification",
                json!({ "notification_type": "permission_prompt" }),
            ),
        ];
        // Already waiting with the more precise activity: the notification changes nothing.
        assert_eq!(state_of(&e), (State::Waiting, "permission: Edit".into()));
    }

    #[test]
    fn idle_background_compaction_is_ignored() {
        let e = [
            ev("Stop", json!({})),
            ev("PreCompact", json!({ "trigger": "auto" })),
            ev("SessionStart", json!({ "source": "compact" })),
        ];
        assert_eq!(state_of(&e).0, State::Ready);
    }

    #[test]
    fn compaction_mid_turn_keeps_working() {
        let e = [
            ev("UserPromptSubmit", json!({})),
            ev("PreCompact", json!({ "trigger": "auto" })),
            ev("SessionStart", json!({ "source": "compact" })),
        ];
        assert_eq!(state_of(&e), (State::Working, "compacting".into()));
    }

    #[test]
    fn manual_compact_ends_idle() {
        let e = [
            ev("Stop", json!({})),
            ev("PreCompact", json!({ "trigger": "manual" })),
            ev("SessionStart", json!({ "source": "compact" })),
        ];
        assert_eq!(state_of(&e).0, State::Idle);
    }

    #[test]
    fn session_end_deletes() {
        let e = [
            ev("UserPromptSubmit", json!({})),
            ev("SessionEnd", json!({})),
        ];
        assert!(run(&e).is_none());
    }

    #[test]
    fn since_survives_same_state_and_fields_are_kept() {
        let e = [
            ev("UserPromptSubmit", json!({ "transcript_path": "t.jsonl" })),
            json!({ "session_id": "s1", "hook_event_name": "PreToolUse", "tool_name": "Read" }),
        ];
        let s = run(&e).unwrap();
        assert_eq!(s.since, 1000, "still working since the prompt");
        assert_eq!(s.updated, 1001);
        assert_eq!(s.cwd, "C:\\work\\app", "cwd kept from the earlier event");
        assert_eq!(s.transcript_path, "t.jsonl");
        assert_eq!(s.host_session_id, HOST);
    }

    #[test]
    fn invalid_host_id_is_dropped() {
        let e = ev("UserPromptSubmit", json!({}));
        let Update::Write(s) = apply(&e, None, 1, "local_../../evil") else {
            panic!()
        };
        assert_eq!(s.host_session_id, "");
    }

    #[test]
    fn unknown_event_changes_nothing() {
        assert_eq!(
            apply(&ev("SubagentStop", json!({})), None, 1, HOST),
            Update::Keep
        );
    }
}
