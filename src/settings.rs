//! Adding and removing Peek's hooks in a Claude Code settings.json value.
//! Other hooks (and every other setting) are left exactly as they are.

use serde_json::{json, Map, Value};

/// (event, needs a tool matcher)
pub const EVENTS: &[(&str, bool)] = &[
    ("SessionStart", false),
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("PermissionRequest", true),
    ("Notification", false),
    ("PreCompact", false),
    ("Stop", false),
    ("SessionEnd", false),
];

/// A hook entry is ours if its command contains one of these (the second is the
/// app's earlier name, so updating replaces old entries too).
const MARKERS: &[&str] = &["peek-hook", "claude-status-hook"];

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hooks| {
        hooks.iter().any(|h| {
            h["command"]
                .as_str()
                .is_some_and(|c| MARKERS.iter().any(|m| c.contains(m)))
        })
    })
}

/// Removes our hook entries from `root` and, with `install`, adds one per event that
/// runs `command`. Empty event lists and an empty "hooks" object are removed.
pub fn update(root: &mut Value, command: &str, install: bool) -> Result<(), String> {
    let obj = root
        .as_object_mut()
        .ok_or("settings.json is not an object")?;
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("\"hooks\" is not an object")?;

    for (event, with_matcher) in EVENTS {
        let list = hooks
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(vec![]));
        let Some(arr) = list.as_array_mut() else {
            continue;
        };
        arr.retain(|e| !is_ours(e));
        if install {
            let mut entry = Map::new();
            if *with_matcher {
                entry.insert("matcher".into(), json!(".*"));
            }
            entry.insert(
                "hooks".into(),
                json!([{ "type": "command", "command": command, "timeout": 5 }]),
            );
            arr.push(Value::Object(entry));
        }
        if arr.is_empty() {
            hooks.shift_remove(*event);
        }
    }
    if hooks.is_empty() {
        obj.shift_remove("hooks");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = r#""C:\Users\me\.claude\peek\peek-hook.exe""#;

    fn foreign() -> Value {
        json!({
            "model": "opus",
            "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": "other.exe" } ] } ] }
        })
    }

    #[test]
    fn install_adds_every_event_and_keeps_other_hooks() {
        let mut v = foreign();
        update(&mut v, CMD, true).unwrap();
        for (event, matcher) in EVENTS {
            let list = v["hooks"][event].as_array().unwrap();
            let ours: Vec<_> = list.iter().filter(|e| is_ours(e)).collect();
            assert_eq!(ours.len(), 1, "{event}");
            assert_eq!(ours[0]["hooks"][0]["command"], CMD);
            assert_eq!(ours[0].get("matcher").is_some(), *matcher, "{event}");
        }
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "other.exe");
        assert_eq!(v["model"], "opus");
    }

    #[test]
    fn install_twice_does_not_duplicate() {
        let mut v = foreign();
        update(&mut v, CMD, true).unwrap();
        update(&mut v, CMD, true).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn install_replaces_entries_of_the_old_name() {
        let mut v = json!({ "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": "C:\\x\\claude-status-hook.exe" } ] } ] } });
        update(&mut v, CMD, true).unwrap();
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 1);
        assert_eq!(stop[0]["hooks"][0]["command"], CMD);
    }

    #[test]
    fn uninstall_restores_the_original() {
        let mut v = foreign();
        update(&mut v, CMD, true).unwrap();
        update(&mut v, CMD, false).unwrap();
        assert_eq!(v, foreign());

        let mut empty = json!({});
        update(&mut empty, CMD, true).unwrap();
        update(&mut empty, CMD, false).unwrap();
        assert_eq!(empty, json!({}));
    }

    #[test]
    fn rejects_non_objects() {
        assert!(update(&mut json!([]), CMD, true).is_err());
        assert!(update(&mut json!({ "hooks": 3 }), CMD, true).is_err());
    }
}
