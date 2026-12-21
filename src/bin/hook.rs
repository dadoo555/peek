//! Claude Code hook: reads the hook event JSON from stdin and updates the session's
//! state file. Prints nothing (stdout of some hooks is injected into the conversation)
//! and always exits 0 so it can never block Claude.
//!
//! `peek-hook.exe install`   adds the hooks to ~/.claude/settings.json (with backup)
//! `peek-hook.exe uninstall` removes them again

use peek::event::{self, Update};
use peek::{now_ms, session_file, settings, state_dir, Session};
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "install" | "uninstall" => {
            match edit_settings(arg == "install") {
                Ok(msg) | Err(msg) => eprintln!("{msg}"),
            }
            std::process::exit(0)
        }
        _ => {
            let _ = handle_event();
        }
    }
}

fn handle_event() -> Option<()> {
    let mut input = String::new();
    std::io::stdin()
        .take(8 << 20)
        .read_to_string(&mut input)
        .ok()?;
    let v: Value = serde_json::from_str(&input).ok()?;
    let path = session_file(v.get("session_id")?.as_str()?)?;
    let prev: Option<Session> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let host = std::env::var("CLAUDE_CODE_HOST_SESSION_ID").unwrap_or_default();

    let session = match event::apply(&v, prev.as_ref(), now_ms(), &host) {
        Update::Keep => return Some(()),
        Update::Delete => {
            let _ = std::fs::remove_file(&path);
            return Some(());
        }
        Update::Write(s) => s,
    };

    // Write to a temp file and rename, so the app never reads half a file.
    std::fs::create_dir_all(state_dir()).ok()?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(&session).ok()?).ok()?;
    for _ in 0..5 {
        if std::fs::rename(&tmp, &path).is_ok() {
            return Some(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

fn settings_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE").ok_or("USERPROFILE is not set")?;
    Ok(PathBuf::from(home).join(".claude").join("settings.json"))
}

fn edit_settings(install: bool) -> Result<String, String> {
    let path = settings_path()?;
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let mut root: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid settings.json: {e}"))?;

    let backup = path.with_file_name(format!("settings.json.bak-peek-{}", now_ms()));
    if path.exists() {
        std::fs::copy(&path, &backup).map_err(|e| format!("backup failed: {e}"))?;
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    settings::update(&mut root, &format!("\"{}\"", exe.display()), install)?;

    let out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    std::fs::write(&path, out + "\n").map_err(|e| format!("write failed: {e}"))?;
    Ok(format!(
        "{} {} (backup: {})",
        if install {
            "Hooks installed in"
        } else {
            "Hooks removed from"
        },
        path.display(),
        backup.display()
    ))
}
