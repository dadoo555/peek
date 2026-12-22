# Peek: developer guide

Everything you need to build, test, change and release Peek. For what Peek does, see the [README](README.md).

## Requirements

- Windows 10/11
- Rust (stable, MSVC toolchain) with `rustfmt` and `clippy`
- PowerShell 5.1 or 7

## Project layout

| Path | What |
|---|---|
| `src/main.rs` | The taskbar app (`peek.exe`): window, icon, progress bar, panel |
| `src/critter.rs` | Draws the pixel critter and the animations, at any icon size |
| `src/setup.rs` | Self-install and `uninstall` of the single-file build |
| `src/update.rs` | Silent self-update of installed release builds |
| `build.rs` | Embeds the critter as `peek.exe`'s file icon (a `.res` written by hand, no resource compiler) |
| `src/bin/hook.rs` | The Claude Code hook (`peek-hook.exe`) and its `install` / `uninstall` |
| `src/lib.rs` | Shared state model: `Session`, `State`, state folder |
| `src/event.rs` | How a hook event changes a session's state (pure, tested) |
| `src/settings.rs` | Adds and removes Peek's hooks in `settings.json` (pure, tested) |
| `install.ps1` | Developer install from source into `.\bin` |
| `package.ps1` | Builds the single self-installing `dist\Peek.exe` |
| `simulate.ps1` | Fake chats, to try Peek without Claude |
| `.github/workflows/ci.yml` | Tests on every PR, release on every push to `main` |

## How it works

1. Claude Code hooks in `~/.claude/settings.json` run `peek-hook.exe` on every event: SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PermissionRequest, Notification, PreCompact, Stop and SessionEnd. The hook writes one JSON file per session to the `state\` folder next to the exes.
   - The file includes the desktop app's own session id (`CLAUDE_CODE_HOST_SESSION_ID`).
   - The folder is deliberately outside AppData. The Claude desktop app is a packaged (MSIX) app, so files its child processes write to AppData can be virtualized and invisible to other programs.
2. `peek.exe` reads that folder every 0.7 s and updates the icon, the taskbar progress bar and the window title.
   - The window is a minimized pop-up with `WS_EX_APPWINDOW`, so it shows up as a taskbar button on every monitor.
   - Clicking the button restores it as the session panel.
3. Clicking a session opens `claude://code/continue?session=local_…`, the deep link the Claude app itself uses. Sessions without a desktop id, such as terminal sessions, just bring up the app.

### State rules

| Hook event | Session becomes |
|---|---|
| UserPromptSubmit, PreToolUse, PostToolUse | working |
| PreToolUse of AskUserQuestion / ExitPlanMode, PermissionRequest, permission Notification | waiting |
| Stop | done |
| SessionStart | idle |
| SessionEnd | removed |
| PreCompact (auto) | only while working: "compacting" |

**Background compaction.** The desktop app can compact a chat in the background while it is idle ("compacted while you were away"). That fires `PreCompact` with no `Stop` afterwards, so an automatic `PreCompact` is ignored unless the chat is already working. As a fallback, a chat that has been "compacting" for 5 min with no other signal counts as idle.

**No signal.** A chat that has been "working" for 15 min with no hook event and no transcript write shows as "no signal". This happens, for example, after you interrupt Claude with Esc.

### Icon logic

- **Animations.** A one-shot animation (24 frames × 150 ms) plays when a chat goes from working or waiting to done (green), or from any state to waiting (yellow). Several changes at once are queued, and each kind of animation plays only once. Sessions seen for the first time play nothing.
- **Steady state** (between animations):

| Situation | Steady icon |
|---|---|
| Any chat working | Working critter |
| Exactly one chat waiting and nothing recently done | Waiting (hopping) critter |
| Chats done or waiting, nothing working | Calm critter |
| Anything else | Idle |

- **Badges.**
  - Green: a chat finished less than 10 min ago.
  - Yellow: a chat is waiting and the critter isn't already the waiting one.
- **Progress bar.**
  - Animated while anything is working (Windows 11 draws it in the accent color).
  - Yellow while something waits and nothing is working.

## Build and run from source

```powershell
.\install.ps1 -Hooks -Autostart -StartMenu   # first time: build, copy to .\bin, add hooks, autostart, Start menu, start
.\install.ps1                                # after a change: rebuild, restart
.\bin\peek-hook.exe uninstall     # remove only Peek's hooks
```

Run `-Autostart` and `-StartMenu` from a normal terminal, not from a terminal inside the Claude app. Because the app is packaged, a shortcut written from inside it can end up in a private copy of the Startup or Start menu folder.

## Try it without Claude

```powershell
.\simulate.ps1 working -Id a   # fake chat "a" starts working
.\simulate.ps1 ready -Id a     # ...and finishes: green animation
.\simulate.ps1 waiting -Id b   # fake chat "b" asks something: yellow animation
.\simulate.ps1 clear           # remove all fake chats
.\bin\peek.exe --preview frames.bmp   # every icon frame side by side
```

## Tests

```powershell
cargo test                                   # unit tests
cargo fmt --check                            # formatting
cargo clippy --all-targets -- -D warnings    # lints
```

The tests cover:
- hook events turning into session states, including compaction;
- adding and removing hooks in `settings.json` without touching other hooks;
- the combined taskbar state, the animation triggers and the title text;
- that every icon frame renders at every size.

The Win32 UI itself (panel, taskbar button) isn't covered by automated tests. Check it by hand with `simulate.ps1`.

## The shareable exe

```powershell
.\package.ps1    # -> dist\Peek.exe
```

`package.ps1` builds `peek-hook.exe`, then builds `peek.exe` with the `bundle` feature, which embeds the hook exe (its path comes from `PEEK_HOOK_EXE`).

When the bundled exe starts outside a folder that already contains `peek-hook.exe`, it asks for confirmation, then:
- copies itself and the hook to `%USERPROFILE%\.claude\peek`;
- runs `peek-hook.exe install` (which backs up `settings.json`);
- registers autostart under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (value `Peek`);
- adds `Peek.lnk` to the Start menu (which also makes it show up in Windows search);
- starts the installed copy.

`peek.exe uninstall` reverses that.

### Self-update

Only an installed release build updates itself: one that runs from `%USERPROFILE%\.claude\peek` and was built with `PEEK_VERSION` set, as the release workflow does. Dev builds never do.

1. 20 s after the start and then every 6 h, a background thread reads the latest release from the GitHub API.
2. If its tag is newer, it downloads `Peek.exe`, compares it with the SHA-256 GitHub reports for the file and saves it as `peek-update.exe`. This catches broken downloads. It doesn't protect against a tampered release, because the exe is not signed.
3. Once the panel is closed and no animation plays, the running `peek.exe` is renamed to `peek.old.exe`, the new one takes its place and is started with `--updated`. If it can't be started, the old one is put back.
4. The new version replaces `peek-hook.exe` with the one it carries and runs its `install` again, in case the hook events changed.

Each release is tried only once (`update-tried.txt`), so a bad one can't cause a restart loop. The last error is in `update-error.txt`.

## Releases and contributing

- `main` is protected. Every change goes through a pull request, and the **CI / test** check must pass before merging.
- Every push to `main` (that is, every merged PR) builds `Peek.exe` and publishes a GitHub release tagged `v<major>.<minor>.<run number>`, with major and minor taken from `Cargo.toml`. A push that only changes docs (`*.md`, `docs/`, `LICENSE`) or CI config (`.github/`) makes no release. Installed copies update themselves to every release, so a merge reaches all users within hours. To start a new minor or major series, bump the version in `Cargo.toml`.
