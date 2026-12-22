//! Self-install for the single-file build (`--features bundle`, see package.ps1).
//!
//! The shared exe carries the hook exe inside it. Run from anywhere (e.g. Downloads),
//! it asks once, then copies itself and the hook to %USERPROFILE%\.claude\peek,
//! adds the hooks to ~/.claude/settings.json (with backup), registers autostart and
//! starts the installed copy. That folder is outside AppData on purpose (see lib.rs).

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const HOOK_EXE: &str = "peek-hook.exe";
pub const APP_EXE: &str = "peek.exe";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Peek";
const NO_WINDOW: u32 = 0x0800_0000;

#[cfg(feature = "bundle")]
static HOOK_BYTES: &[u8] = include_bytes!(env!("PEEK_HOOK_EXE"));
#[cfg(not(feature = "bundle"))]
static HOOK_BYTES: &[u8] = &[];

pub fn install_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").unwrap_or_default();
    PathBuf::from(home).join(".claude").join("peek")
}

/// True when the hook exe sits next to this exe, i.e. this copy is set up (installed or dev build).
pub fn is_set_up() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.join(HOOK_EXE).exists()))
        .unwrap_or(false)
}

pub fn can_install() -> bool {
    !HOOK_BYTES.is_empty()
}

/// True for the installed copy of the single-file build (not a dev build or a download).
pub fn is_installed() -> bool {
    can_install()
        && std::env::current_exe().is_ok_and(|me| same_file(&me, &install_dir().join(APP_EXE)))
}

/// Runs when the installed copy starts: cleans up after an update and, if the hook exe
/// isn't the one this version carries, replaces it and refreshes the hooks.
pub fn finish_update() {
    if !is_installed() {
        return;
    }
    let dir = install_dir();
    let hook = dir.join(HOOK_EXE);
    for exe in [APP_EXE, HOOK_EXE] {
        let _ = std::fs::remove_file(old_name(&dir.join(exe)));
    }
    if std::fs::read(&hook).is_ok_and(|b| b == HOOK_BYTES) {
        return;
    }
    let staged = dir.join("peek-hook-update.exe");
    if std::fs::write(&staged, HOOK_BYTES).is_ok() && swap_in(&staged, &hook).is_ok() {
        let _ = Command::new(&hook)
            .arg("install")
            .creation_flags(NO_WINDOW)
            .output();
    }
}

fn old_name(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

/// Puts `new` in the place of `exe`, which may be running: Windows lets a running exe be
/// renamed, but not overwritten. Returns where the old one went. Undone on failure.
pub fn swap_in(new: &Path, exe: &Path) -> std::io::Result<PathBuf> {
    let old = old_name(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e);
    }
    Ok(old)
}

fn message(text: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Peek"), flags) }
}

/// First run of the shared exe: ask, install, start the installed copy.
pub fn first_run() {
    let dir = install_dir();
    let ask = format!(
        "Set up Peek?\n\n\
         It shows the state of your Claude chats (Code tab of the Claude desktop app) \
         as a little critter in the taskbar.\n\n\
         This will:\n\
         • copy the app to {}\n\
         • add status hooks to ~/.claude/settings.json (a backup is made)\n\
         • start it with Windows and add it to the Start menu",
        dir.display()
    );
    if message(&ask, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    match install(&dir) {
        Ok(()) => {
            let _ = Command::new(dir.join(APP_EXE)).spawn();
            message(
                "Peek is running: look for the critter in the taskbar.\n\n\
                 Chats that are already open show up after their next message.\n\
                 Click the critter to see your sessions.\n\n\
                 To remove it, run \"peek.exe uninstall\" in a terminal.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Err(e) => {
            message(&format!("Setup failed:\n\n{e}"), MB_OK | MB_ICONERROR);
        }
    }
}

fn install(dir: &Path) -> Result<(), String> {
    close_running();
    std::fs::create_dir_all(dir.join("state")).map_err(|e| format!("{}: {e}", dir.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = dir.join(APP_EXE);
    let hook = dir.join(HOOK_EXE);
    if !same_file(&me, &app) {
        retry(|| std::fs::copy(&me, &app).map(|_| ()), &app)?;
    }
    retry(|| std::fs::write(&hook, HOOK_BYTES), &hook)?;

    let out = Command::new(&hook)
        .arg("install")
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| format!("{}: {e}", hook.display()))?;
    let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !msg.starts_with("Hooks installed") {
        return Err(msg);
    }

    let run = format!("\"{}\"", app.display());
    let ok = Command::new("reg")
        .args([
            "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &run, "/f",
        ])
        .creation_flags(NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err("Could not register autostart.".into());
    }
    if let Some(lnk) = start_menu_shortcut() {
        create_shortcut(&lnk, &app)
            .map_err(|e| format!("Start menu shortcut {}: {e}", lnk.display()))?;
    }
    Ok(())
}

/// The Start menu entry, which is also what makes Peek show up in Windows search.
fn start_menu_shortcut() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Peek.lnk"))
}

fn create_shortcut(lnk: &Path, target: &Path) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        link.SetDescription(w!("Peek: Claude Code at a glance"))?;
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

/// `peek.exe uninstall`: removes hooks and autostart, stops the app.
pub fn uninstall() {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(install_dir);
    let hook = dir.join(HOOK_EXE);
    let hooks = Command::new(&hook)
        .arg("uninstall")
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
        .unwrap_or_else(|e| format!("{}: {e}", hook.display()));
    let _ = Command::new("reg")
        .args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
        .creation_flags(NO_WINDOW)
        .status();
    if let Some(lnk) = start_menu_shortcut() {
        let _ = std::fs::remove_file(lnk);
    }
    close_running();
    message(
        &format!(
            "{hooks}\n\nAutostart and Start menu entry removed. You can now delete the folder:\n{}",
            dir.display()
        ),
        MB_OK | MB_ICONINFORMATION,
    );
}

/// Asks a running instance to quit and waits for it, so its exe can be replaced.
fn close_running() {
    unsafe {
        for _ in 0..30 {
            let Ok(hwnd) = FindWindowW(w!("PeekTaskbar"), PCWSTR::null()) else {
                return;
            };
            if hwnd == HWND::default() {
                return;
            }
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn retry(mut f: impl FnMut() -> std::io::Result<()>, path: &Path) -> Result<(), String> {
    for i in 0.. {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) if i >= 20 => return Err(format!("{}: {e}", path.display())),
            Err(_) => std::thread::sleep(Duration::from_millis(150)),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_in_replaces_and_undoes() {
        let dir = std::env::temp_dir().join(format!("peek-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (new, exe) = (dir.join("new.exe"), dir.join("app.exe"));
        std::fs::write(&exe, "1").unwrap();
        std::fs::write(&new, "2").unwrap();

        let old = swap_in(&new, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"2");
        assert_eq!(std::fs::read(&old).unwrap(), b"1");

        // Nothing staged: the current exe stays.
        assert!(swap_in(&new, &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
