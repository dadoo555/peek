//! peek: a "fake app" whose taskbar button shows what the Claude Code
//! sessions are doing. The button is a window that normally stays minimized; its icon
//! is an animated critter and its taskbar progress bar mirrors the overall state:
//!
//! * working  -> green indeterminate progress, critter glances around
//! * waiting  -> yellow full bar, critter hops and waves (needs you)
//! * ready    -> critter with a green badge (finished in the last minutes)
//! * idle     -> grey sleepy critter
//!
//! Clicking the button restores the window as a small panel listing the sessions;
//! it hides again when it loses focus. Clicking a session opens that chat in the
//! Claude app (claude://code/continue?session=local_...). Close it with right click >
//! Close window.

#![windows_subsystem = "windows"]

mod critter;
mod setup;
mod update;

use critter::{Effect, Look, Scene, EFFECT_FRAMES, EFFECT_FRAME_MS};
use peek::{is_host_session_id, now_ms, session_file, state_dir, Session, State};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TICK_MS: u32 = 100;
const SCAN_EVERY: Duration = Duration::from_millis(700);
/// "working" without any hook event or transcript write for this long counts as stale.
const STALE_MS: u64 = 15 * 60 * 1000;
/// A "compacting" session with no other event for this long is treated as idle.
const COMPACT_MAX_MS: u64 = 5 * 60 * 1000;
/// The green "done" badge shows for this long after a session finishes.
const READY_BADGE_MS: u64 = 10 * 60 * 1000;
/// Sessions not updated for this long are not shown at all.
const FORGET_MS: u64 = 12 * 60 * 60 * 1000;

const WM_APP_PLACE: u32 = WM_APP + 1;
const WM_APP_HIDE: u32 = WM_APP + 2;
/// Lives in the (large) Win32_UI_Controls feature of the windows crate.
const WM_MOUSELEAVE: u32 = 0x02A3;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Eff {
    Waiting,
    Working,
    Ready,
    Idle,
    Stale,
}

impl Eff {
    fn label(self) -> &'static str {
        match self {
            Eff::Waiting => "waiting for you",
            Eff::Working => "working",
            Eff::Ready => "done",
            Eff::Idle => "idle",
            Eff::Stale => "no signal",
        }
    }
    fn color(self) -> COLORREF {
        match self {
            Eff::Waiting => rgb(240, 165, 48),
            Eff::Working => rgb(108, 180, 255),
            Eff::Ready => rgb(91, 194, 122),
            Eff::Idle => rgb(150, 150, 150),
            Eff::Stale => rgb(120, 120, 120),
        }
    }
    /// The small critter shown next to this session in the panel.
    fn scene(self, recent_ready: bool) -> Scene {
        match self {
            Eff::Waiting => Scene::plain(Look::Waiting),
            Eff::Working => Scene::plain(Look::Working),
            Eff::Ready if recent_ready => Scene {
                done_badge: true,
                ..Scene::plain(Look::Calm)
            },
            Eff::Ready | Eff::Idle | Eff::Stale => Scene::plain(Look::Idle),
        }
    }
}

/// What the taskbar progress bar shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bar {
    Off,
    /// Green, animated: something is working.
    Busy,
    /// Yellow, full: something waits for you and nothing is working.
    Attention,
}

struct Row {
    s: Session,
    eff: Eff,
    recent_ready: bool,
}

struct Fonts {
    dpi: u32,
    title: HFONT,
    body: HFONT,
    small: HFONT,
}

struct App {
    taskbar: Option<ITaskbarList3>,
    rows: Vec<Row>,
    started: Instant,
    last_scan: Option<Instant>,
    icons: HashMap<(Scene, u32, i32), HICON>,
    shown_icon: Option<(Scene, u32)>,
    shown_progress: Option<Bar>,
    /// Last known state per session id, to spot transitions.
    last_eff: HashMap<String, Eff>,
    /// One-shot animation playing now, and the ones still to play.
    effect: Option<(Effect, Instant)>,
    effect_queue: VecDeque<Effect>,
    title: String,
    dpi: u32,
    fonts: Option<Fonts>,
    auto_hidden_at: Option<Instant>,
    /// Per painted row: (host session id, "" = unknown, opens the main window; session id).
    painted: Vec<(String, String)>,
    hover: Option<usize>,
    /// The mouse is over the hovered row's × (remove) button.
    hover_close: bool,
    /// Where the taskbar button was clicked to open the panel. The panel stays placed
    /// by it while open, even when it resizes (e.g. after removing a row).
    anchor: Option<POINT>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state unless it is already borrowed (re-entrant message).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

fn scale(v: i32, dpi: u32) -> i32 {
    (v as i64 * dpi as i64 / 96) as i32
}

// ---------------------------------------------------------------- state ----------

fn scan() -> Vec<Row> {
    let now = now_ms();
    let mut rows = Vec::new();
    let Ok(dir) = std::fs::read_dir(state_dir()) else {
        return rows;
    };
    for entry in dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(s) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Session>(&b).ok())
        else {
            continue;
        };
        let age = now.saturating_sub(s.updated);
        if age > FORGET_MS {
            if age > 7 * 24 * 60 * 60 * 1000 {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        let eff = match s.state {
            State::Waiting => Eff::Waiting,
            State::Ready => Eff::Ready,
            State::Idle => Eff::Idle,
            State::Working => {
                let transcript_age = std::fs::metadata(&s.transcript_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(u64::MAX);
                if s.activity.starts_with("compacting")
                    && age > COMPACT_MAX_MS
                    && transcript_age > COMPACT_MAX_MS
                {
                    // A compaction that never got a follow-up event: not really working.
                    Eff::Idle
                } else if age > STALE_MS && transcript_age > STALE_MS {
                    Eff::Stale
                } else {
                    Eff::Working
                }
            }
        };
        let recent_ready = eff == Eff::Ready && now.saturating_sub(s.since) < READY_BADGE_MS;
        rows.push(Row {
            s,
            eff,
            recent_ready,
        });
    }
    rows.sort_by(|a, b| a.eff.cmp(&b.eff).then(b.s.updated.cmp(&a.s.updated)));
    rows
}

/// The steady icon and bar for all sessions together (one-shot effects come on top).
///
/// * critter: working if anything works; hopping only if the one active chat waits;
///   awake if chats are done or waiting among several; grey and sleepy otherwise
/// * green badge: a chat finished recently; yellow badge: a chat waits for you
/// * bar: green while anything works, else yellow while anything waits
fn overall(rows: &[Row]) -> (Scene, Bar) {
    let waiting = rows.iter().filter(|r| r.eff == Eff::Waiting).count();
    let working = rows.iter().filter(|r| r.eff == Eff::Working).count();
    let done = rows.iter().filter(|r| r.recent_ready).count();
    let look = if working > 0 {
        Look::Working
    } else if waiting == 1 && done == 0 {
        Look::Waiting
    } else if waiting > 0 || done > 0 {
        Look::Calm
    } else {
        Look::Idle
    };
    let scene = Scene {
        look,
        effect: None,
        done_badge: done > 0,
        ask_badge: waiting > 0 && look != Look::Waiting,
    };
    let bar = if working > 0 {
        Bar::Busy
    } else if waiting > 0 {
        Bar::Attention
    } else {
        Bar::Off
    };
    (scene, bar)
}

/// One-shot effects for sessions whose state changed since the last scan.
/// Sessions seen for the first time (e.g. at startup) play nothing.
fn transitions(last: &mut HashMap<String, Eff>, rows: &[Row]) -> Vec<Effect> {
    let mut effects = Vec::new();
    for r in rows {
        let before = last.insert(r.s.session_id.clone(), r.eff);
        match (before, r.eff) {
            (Some(Eff::Working | Eff::Waiting), Eff::Ready) => effects.push(Effect::Done),
            (Some(b), Eff::Waiting) if b != Eff::Waiting => effects.push(Effect::Question),
            _ => {}
        }
    }
    last.retain(|id, _| rows.iter().any(|r| &r.s.session_id == id));
    effects
}

fn summary(rows: &[Row]) -> String {
    let count = |e: Eff| rows.iter().filter(|r| r.eff == e).count();
    let parts: Vec<String> = [Eff::Waiting, Eff::Working, Eff::Ready]
        .into_iter()
        .filter_map(|e| match count(e) {
            0 => None,
            n => Some(format!("{n} {}", e.label())),
        })
        .collect();
    if parts.is_empty() {
        "Peek · idle".into()
    } else {
        format!("Peek · {}", parts.join(" · "))
    }
}

fn elapsed(ms: u64) -> String {
    let min = ms / 60_000;
    match min {
        0 => "now".into(),
        1..=59 => format!("{min}m"),
        _ => format!("{}h {:02}m", min / 60, min % 60),
    }
}

fn folder_name(cwd: &str) -> String {
    std::path::Path::new(cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cwd.is_empty() {
                "(session)".into()
            } else {
                cwd.into()
            }
        })
}

// ---------------------------------------------------------------- icons ----------

unsafe fn make_icon(size: i32, bgra: &[u8]) -> HICON {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let Ok(color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        return HICON::default();
    };
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
    let mask_bits = vec![0u8; (((size + 15) / 16 * 2) * size) as usize];
    let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr() as *const _));
    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(HGDIOBJ(color.0));
    let _ = DeleteObject(HGDIOBJ(mask.0));
    icon
}

impl App {
    fn icon(&mut self, scene: Scene, frame: u32, size: i32) -> HICON {
        *self
            .icons
            .entry((scene, frame, size))
            .or_insert_with(|| unsafe {
                make_icon(size, &critter::render(scene, frame, size as u32))
            })
    }

    /// Advances the one-shot effects; returns the one to draw now and its frame.
    fn current_effect(&mut self) -> Option<(Effect, u32)> {
        let total = Duration::from_millis(EFFECT_FRAMES as u64 * EFFECT_FRAME_MS);
        if self.effect.is_some_and(|(_, t)| t.elapsed() >= total) {
            self.effect = None;
        }
        if self.effect.is_none() {
            self.effect = self.effect_queue.pop_front().map(|e| (e, Instant::now()));
        }
        self.effect
            .map(|(e, t)| (e, (t.elapsed().as_millis() as u64 / EFFECT_FRAME_MS) as u32))
    }

    fn fonts(&mut self) -> &Fonts {
        if self.fonts.as_ref().map(|f| f.dpi) != Some(self.dpi) {
            if let Some(old) = self.fonts.take() {
                unsafe {
                    for f in [old.title, old.body, old.small] {
                        let _ = DeleteObject(HGDIOBJ(f.0));
                    }
                }
            }
            let mk = |px: i32, weight: i32| unsafe {
                CreateFontW(
                    -scale(px, self.dpi),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    0,
                    w!("Segoe UI"),
                )
            };
            self.fonts = Some(Fonts {
                dpi: self.dpi,
                title: mk(14, 600),
                body: mk(13, 400),
                small: mk(12, 400),
            });
        }
        self.fonts.as_ref().unwrap()
    }
}

// ---------------------------------------------------------------- tick -----------

fn on_tick(hwnd: HWND) {
    let Some((icons, progress, title, repaint)) = with_app(|a| {
        let mut rescanned = false;
        if a.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) {
            let first = a.last_scan.is_none();
            a.rows = scan();
            a.last_scan = Some(Instant::now());
            rescanned = true;
            let effects = transitions(&mut a.last_eff, &a.rows);
            if !first {
                for e in effects {
                    // Several chats changing at once: one of each kind is enough.
                    if a.effect_queue.len() < 4 && !a.effect_queue.contains(&e) {
                        a.effect_queue.push_back(e);
                    }
                }
            }
        }
        let (steady, bar) = overall(&a.rows);
        let (scene, frame) = match a.current_effect() {
            Some((effect, frame)) => (
                Scene {
                    effect: Some(effect),
                    ..steady
                },
                frame,
            ),
            None => {
                let (frames, ms) = steady.timing();
                (
                    steady,
                    ((a.started.elapsed().as_millis() as u64 / ms) % frames as u64) as u32,
                )
            }
        };

        let icons = (a.shown_icon != Some((scene, frame))).then(|| {
            a.shown_icon = Some((scene, frame));
            let dpi = unsafe { GetDpiForSystem() };
            let big = unsafe { GetSystemMetricsForDpi(SM_CXICON, dpi) };
            let small = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
            (a.icon(scene, frame, big), a.icon(scene, frame, small))
        });
        let progress = match &a.taskbar {
            Some(tb) if a.shown_progress != Some(bar) => {
                a.shown_progress = Some(bar);
                Some((tb.clone(), bar))
            }
            _ => None,
        };
        let title = summary(&a.rows);
        let title = (title != a.title).then(|| {
            a.title = title.clone();
            title
        });
        (icons, progress, title, rescanned)
    }) else {
        return;
    };

    unsafe {
        if let Some((big, small)) = icons {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
        if let Some((tb, bar)) = progress {
            let _ = match bar {
                Bar::Busy => tb.SetProgressState(hwnd, TBPF_INDETERMINATE),
                Bar::Attention => {
                    let _ = tb.SetProgressValue(hwnd, 100, 100);
                    tb.SetProgressState(hwnd, TBPF_PAUSED)
                }
                Bar::Off => tb.SetProgressState(hwnd, TBPF_NOPROGRESS),
            };
        }
        if let Some(t) = title {
            let wide: Vec<u16> = t.encode_utf16().chain(Some(0)).collect();
            let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
        }
        if repaint && !IsIconic(hwnd).as_bool() {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

// ---------------------------------------------------------------- panel ----------

const HEADER: i32 = 38;
const ROW: i32 = 50;
const FOOTER: i32 = 30;
const WIDTH: i32 = 340;
const MAX_ROWS: usize = 8;

fn panel_height(rows: usize, dpi: u32) -> i32 {
    scale(HEADER + ROW * rows.clamp(1, MAX_ROWS) as i32 + FOOTER, dpi)
}

/// Screen rect for the panel next to the taskbar of the monitor where it was opened
/// (the anchor, else the cursor); also stores that dpi.
unsafe fn panel_rect() -> RECT {
    let pt = with_app(|a| a.anchor).flatten().unwrap_or_else(|| {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        pt
    });
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    let n = with_app(|a| {
        a.dpi = dx;
        a.rows.len()
    })
    .unwrap_or(0);

    let (w, h, gap) = (scale(WIDTH, dx), panel_height(n, dx), scale(10, dx));
    let (work, full) = (mi.rcWork, mi.rcMonitor);
    let clamp = |v: i32, lo: i32, hi: i32| v.max(lo).min(hi.max(lo));
    let mut x = clamp(pt.x - w / 2, work.left + gap, work.right - w - gap);
    let mut y = work.bottom - h - gap;
    if work.top > full.top {
        y = work.top + gap;
    } else if work.left > full.left {
        x = work.left + gap;
        y = clamp(pt.y - h / 2, work.top + gap, work.bottom - h - gap);
    } else if work.right < full.right {
        x = work.right - w - gap;
        y = clamp(pt.y - h / 2, work.top + gap, work.bottom - h - gap);
    }
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Before the restore animation: make the "normal" position the panel spot.
unsafe fn prepare_restore(hwnd: HWND) {
    let r = panel_rect();
    let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(primary, &mut mi);
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if GetWindowPlacement(hwnd, &mut wp).is_ok() {
        // Workspace coordinates are relative to the primary monitor's work area.
        let (ox, oy) = (
            mi.rcWork.left - mi.rcMonitor.left,
            mi.rcWork.top - mi.rcMonitor.top,
        );
        wp.rcNormalPosition = RECT {
            left: r.left - ox,
            top: r.top - oy,
            right: r.right - ox,
            bottom: r.bottom - oy,
        };
        let _ = SetWindowPlacement(hwnd, &wp);
    }
}

unsafe fn place(hwnd: HWND) {
    let r = panel_rect();
    let _ = SetWindowPos(
        hwnd,
        None,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    let _ = SetForegroundWindow(hwnd);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn text(
    hdc: HDC,
    s: &str,
    mut rc: RECT,
    font: HFONT,
    color: COLORREF,
    fmt: DRAW_TEXT_FORMAT,
) {
    SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, color);
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut wide,
        &mut rc,
        fmt | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | DT_VCENTER,
    );
}

unsafe fn fill(hdc: HDC, rc: RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, &rc, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn draw(a: &mut App, hdc: HDC, w: i32, h: i32) {
    let dpi = a.dpi;
    let s = |v: i32| scale(v, dpi);
    let (title_f, body_f, small_f) = {
        let f = a.fonts();
        (f.title, f.body, f.small)
    };
    fill(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        rgb(32, 32, 32),
    );
    SetBkMode(hdc, TRANSPARENT);

    let pad = s(16);
    text(
        hdc,
        "Claude sessions",
        RECT {
            left: pad,
            top: 0,
            right: w - pad,
            bottom: s(HEADER),
        },
        title_f,
        rgb(235, 235, 235),
        DT_LEFT,
    );
    fill(
        hdc,
        RECT {
            left: 0,
            top: s(HEADER) - 1,
            right: w,
            bottom: s(HEADER),
        },
        rgb(52, 52, 52),
    );

    let now = now_ms();
    let icon_size = s(28);
    if a.rows.is_empty() {
        text(
            hdc,
            "No active sessions",
            RECT {
                left: pad,
                top: s(HEADER),
                right: w - pad,
                bottom: s(HEADER + ROW),
            },
            body_f,
            rgb(150, 150, 150),
            DT_LEFT,
        );
    }
    let rows: Vec<(String, String, String, Eff, bool)> = a
        .rows
        .iter()
        .take(MAX_ROWS)
        .map(|r| {
            let mut status = r.eff.label().to_string();
            if !r.s.activity.is_empty() && matches!(r.eff, Eff::Working | Eff::Waiting) {
                status = format!("{status} · {}", r.s.activity);
            }
            (
                folder_name(&r.s.cwd),
                status,
                elapsed(now.saturating_sub(r.s.since)),
                r.eff,
                r.recent_ready,
            )
        })
        .collect();
    // What a click on row i opens, matching exactly what is on screen now.
    a.painted = a
        .rows
        .iter()
        .take(MAX_ROWS)
        .map(|r| (r.s.host_session_id.clone(), r.s.session_id.clone()))
        .collect();
    let frame_of = |scene: Scene, a: &App| {
        let (n, ms) = scene.timing();
        ((a.started.elapsed().as_millis() as u64 / ms) % n as u64) as u32
    };
    for (i, (name, status, ago, eff, recent)) in rows.into_iter().enumerate() {
        let top = s(HEADER + ROW * i as i32);
        if a.hover == Some(i) {
            fill(
                hdc,
                RECT {
                    left: s(4),
                    top: top + s(2),
                    right: w - s(4),
                    bottom: top + s(ROW) - s(2),
                },
                rgb(48, 48, 48),
            );
        }
        let scene = eff.scene(recent);
        let frame = frame_of(scene, a);
        let icon = a.icon(scene, frame, icon_size);
        let _ = DrawIconEx(
            hdc,
            pad,
            top + (s(ROW) - icon_size) / 2,
            icon,
            icon_size,
            icon_size,
            0,
            None,
            DI_NORMAL,
        );
        let tx = pad + icon_size + s(12);
        let mid = top + s(ROW) / 2;
        let hovered = a.hover == Some(i);
        // On the hovered row the × (remove from list) takes the place of the time.
        let right = if hovered {
            close_rect(w, top, dpi).left - s(8)
        } else {
            w - pad
        };
        if hovered {
            let rc = close_rect(w, top, dpi);
            let on = a.hover_close;
            fill(
                hdc,
                rc,
                if on {
                    rgb(196, 64, 64)
                } else {
                    rgb(64, 64, 64)
                },
            );
            text(
                hdc,
                "×",
                rc,
                title_f,
                if on {
                    rgb(255, 255, 255)
                } else {
                    rgb(200, 200, 200)
                },
                DT_CENTER,
            );
        } else {
            text(
                hdc,
                &ago,
                RECT {
                    left: w - pad - s(90),
                    top: top + s(6),
                    right: w - pad,
                    bottom: mid,
                },
                small_f,
                rgb(140, 140, 140),
                DT_RIGHT,
            );
        }
        let name_right = if hovered { right } else { w - pad - s(92) };
        text(
            hdc,
            &name,
            RECT {
                left: tx,
                top: top + s(6),
                right: name_right,
                bottom: mid,
            },
            title_f,
            rgb(240, 240, 240),
            DT_LEFT,
        );
        text(
            hdc,
            &status,
            RECT {
                left: tx,
                top: mid,
                right,
                bottom: top + s(ROW) - s(6),
            },
            small_f,
            eff.color(),
            DT_LEFT,
        );
    }

    let ft = h - s(FOOTER);
    fill(
        hdc,
        RECT {
            left: 0,
            top: ft,
            right: w,
            bottom: ft + 1,
        },
        rgb(52, 52, 52),
    );
    text(
        hdc,
        "Click to open · × removes from list · Quit: right-click › Close window",
        RECT {
            left: pad,
            top: ft,
            right: w - pad,
            bottom: h,
        },
        small_f,
        rgb(120, 120, 120),
        DT_LEFT,
    );
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    if w > 0 && h > 0 {
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        with_app(|a| draw(a, mem, w, h));
        let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
    }
    let _ = EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------- window ---------

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) {
            if let Ok(tb) =
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            {
                let _ = tb.HrInit();
                with_app(|a| {
                    a.taskbar = Some(tb);
                    a.shown_progress = None;
                });
            }
            return LRESULT(0);
        }
        match msg {
            WM_TIMER => {
                on_tick(hwnd);
                if update::is_staged() && is_quiet(hwnd) && update::apply() {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_RESTORE => {
                // A taskbar click right after we auto-hid is the same click: stay hidden.
                let just_hidden = with_app(|a| {
                    a.auto_hidden_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(400))
                })
                .unwrap_or(false);
                if just_hidden {
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                with_app(|a| a.anchor = Some(pt));
                prepare_restore(hwnd);
                let r = DefWindowProcW(hwnd, msg, wp, lp);
                let _ = PostMessageW(Some(hwnd), WM_APP_PLACE, WPARAM(0), LPARAM(0));
                r
            }
            WM_SIZE if wp.0 as u32 == SIZE_RESTORED => {
                let _ = PostMessageW(Some(hwnd), WM_APP_PLACE, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            WM_SIZE if wp.0 as u32 == SIZE_MINIMIZED => {
                with_app(|a| a.anchor = None);
                LRESULT(0)
            }
            WM_APP_PLACE => {
                if !IsIconic(hwnd).as_bool() {
                    place(hwnd);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !IsIconic(hwnd).as_bool() {
                    with_app(|a| a.auto_hidden_at = Some(Instant::now()));
                    let _ = PostMessageW(Some(hwnd), WM_APP_HIDE, WPARAM(0), LPARAM(0));
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_APP_HIDE => {
                if !IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let row = row_at(lp);
                let on_close = row.is_some_and(|i| over_close(hwnd, lp, i));
                let changed = with_app(|a| {
                    let close_changed = std::mem::replace(&mut a.hover_close, on_close) != on_close;
                    (std::mem::replace(&mut a.hover, row) != row) || close_changed
                });
                if changed.unwrap_or(false) {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if with_app(|a| a.hover.take().is_some()).unwrap_or(false) {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                let hand = with_app(|a| a.hover.is_some()).unwrap_or(false);
                let _ = SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                LRESULT(1)
            }
            WM_LBUTTONUP => {
                if let Some(i) = row_at(lp) {
                    if let Some((host, id)) = with_app(|a| a.painted.get(i).cloned()).flatten() {
                        if over_close(hwnd, lp, i) {
                            remove_session(hwnd, &id);
                        } else {
                            open_session(hwnd, &host);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                with_app(|a| a.dpi = (wp.0 & 0xFFFF) as u32);
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Nothing on screen that a restart would interrupt: panel closed, no animation.
unsafe fn is_quiet(hwnd: HWND) -> bool {
    IsIconic(hwnd).as_bool()
        && with_app(|a| a.effect.is_none() && a.effect_queue.is_empty()).unwrap_or(false)
}

/// Index of the painted session row under the mouse position in `lp` (client coords).
fn row_at(lp: LPARAM) -> Option<usize> {
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    with_app(|a| {
        let (top, row) = (scale(HEADER, a.dpi), scale(ROW, a.dpi));
        let i = if y >= top {
            ((y - top) / row) as usize
        } else {
            usize::MAX
        };
        (i < a.painted.len()).then_some(i)
    })
    .flatten()
}

/// The × (remove) button of a row whose top edge is `top`, in a client area `w` wide.
fn close_rect(w: i32, top: i32, dpi: u32) -> RECT {
    let (size, pad) = (scale(26, dpi), scale(12, dpi));
    let y = top + (scale(ROW, dpi) - size) / 2;
    RECT {
        left: w - pad - size,
        top: y,
        right: w - pad,
        bottom: y + size,
    }
}

/// Whether the mouse position in `lp` is on row `i`'s × button.
unsafe fn over_close(hwnd: HWND, lp: LPARAM, i: usize) -> bool {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let Some(dpi) = with_app(|a| a.dpi) else {
        return false;
    };
    let top = scale(HEADER + ROW * i as i32, dpi);
    let b = close_rect(rc.right, top, dpi);
    x >= b.left && x < b.right && y >= b.top && y < b.bottom
}

/// Removes a session from the list by deleting its state file. It comes back by itself
/// on its next hook event, i.e. when that chat does something again.
unsafe fn remove_session(hwnd: HWND, session_id: &str) {
    if let Some(path) = session_file(session_id) {
        let _ = std::fs::remove_file(path);
    }
    with_app(|a| {
        a.rows.retain(|r| r.s.session_id != session_id);
        a.last_eff.remove(session_id);
        a.hover = None;
        a.hover_close = false;
        a.last_scan = None;
    });
    on_tick(hwnd);
    // Shrink the panel. It keeps its anchor, so it stays where it was opened instead
    // of re-centering on the cursor (which sits on the × at the right edge).
    place(hwnd);
}

/// Opens the session's chat in the Claude app through its own deep link, or just
/// brings the app up when the session has no desktop id (e.g. a terminal session).
unsafe fn open_session(hwnd: HWND, host_id: &str) {
    let url = if is_host_session_id(host_id) {
        format!("claude://code/continue?session={host_id}")
    } else {
        "claude://code/main-window".to_string()
    };
    let wide: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    // We hold the foreground right now; let the app take it for its window.
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    ShellExecuteW(
        Some(hwnd),
        w!("open"),
        PCWSTR(wide.as_ptr()),
        PCWSTR::null(),
        PCWSTR::null(),
        SW_SHOWNORMAL,
    );
    let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
}

/// `peek.exe --preview out.bmp`: writes every icon frame side by side (debug aid).
fn write_preview(path: &str) -> std::io::Result<()> {
    let size = 64usize;
    let plain = Scene::plain;
    let fx = |e: Effect, look: Look| Scene {
        effect: Some(e),
        ..plain(look)
    };
    let frames: Vec<(Scene, u32)> = vec![
        (plain(Look::Idle), 0),
        (plain(Look::Working), 0),
        (plain(Look::Working), 1),
        (plain(Look::Waiting), 0),
        (plain(Look::Waiting), 4),
        (
            Scene {
                done_badge: true,
                ..plain(Look::Calm)
            },
            0,
        ),
        (
            Scene {
                done_badge: true,
                ask_badge: true,
                ..plain(Look::Working)
            },
            0,
        ),
        (
            Scene {
                ask_badge: true,
                ..plain(Look::Calm)
            },
            0,
        ),
        (fx(Effect::Done, Look::Working), 0),
        (fx(Effect::Done, Look::Working), 1),
        (fx(Effect::Done, Look::Working), 2),
        (fx(Effect::Done, Look::Working), 3),
        (fx(Effect::Question, Look::Working), 0),
        (fx(Effect::Question, Look::Working), 1),
        (fx(Effect::Question, Look::Working), 2),
        (fx(Effect::Question, Look::Working), 3),
    ];
    let (w, h) = (size * frames.len(), size);
    let mut px = vec![0u8; w * h * 4];
    for (i, (scene, f)) in frames.iter().enumerate() {
        let img = critter::render(*scene, *f, size as u32);
        for y in 0..size {
            for x in 0..size {
                let src = (y * size + x) * 4;
                let dst = (y * w + i * size + x) * 4;
                let bg = if (x / 8 + y / 8 + i) % 2 == 0 {
                    48.0
                } else {
                    64.0
                };
                let a = img[src + 3] as f32 / 255.0;
                for c in 0..3 {
                    px[dst + c] = (img[src + c] as f32 * a + bg * (1.0 - a)) as u8;
                }
                px[dst + 3] = 255;
            }
        }
    }
    let mut out = Vec::new();
    let data = (w * h * 4) as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + data).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out.extend_from_slice(&px);
    std::fs::write(path, out)
}

/// Takes the "Peek is running" mutex, which is held until this process ends. Tries
/// `tries` times, 100 ms apart.
unsafe fn claim_single_instance(tries: u32) -> bool {
    for i in 0..tries {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let mutex = CreateMutexW(None, true, w!("Local\\peek-taskbar"));
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        if let Ok(h) = mutex {
            let _ = CloseHandle(h);
        }
    }
    false
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--preview") {
        let _ = write_preview(args.get(2).map(String::as_str).unwrap_or("preview.bmp"));
        return;
    }
    if args.get(1).map(String::as_str) == Some("uninstall") {
        setup::uninstall();
        return;
    }
    // The shared single-file build, started from outside its install folder: set up first.
    if setup::can_install() && !setup::is_set_up() {
        setup::first_run();
        return;
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // After an update the old version may need a moment to quit.
        let updated = args.get(1).map(String::as_str) == Some(update::UPDATED_ARG);
        if !claim_single_instance(if updated { 100 } else { 1 }) {
            // Started again (e.g. from the Start menu): open the running one's panel.
            if let Ok(hwnd) = FindWindowW(w!("PeekTaskbar"), PCWSTR::null()) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(
                    Some(hwnd),
                    WM_SYSCOMMAND,
                    WPARAM(SC_RESTORE as usize),
                    LPARAM(0),
                );
            }
            return;
        }
        setup::finish_update();
        update::start();
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(w!("TaskbarButtonCreated")),
            Ordering::Relaxed,
        );

        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class = w!("PeekTaskbar");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            w!("Peek"),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            WIDTH,
            200,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };

        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            4,
        );
        let border = rgb(60, 60, 60);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);

        APP.with(|c| {
            *c.borrow_mut() = Some(App {
                taskbar: None,
                rows: Vec::new(),
                started: Instant::now(),
                last_scan: None,
                icons: HashMap::new(),
                shown_icon: None,
                shown_progress: None,
                last_eff: HashMap::new(),
                effect: None,
                effect_queue: VecDeque::new(),
                title: String::new(),
                dpi: GetDpiForWindow(hwnd),
                fonts: None,
                auto_hidden_at: None,
                painted: Vec::new(),
                hover: None,
                hover_close: false,
                anchor: None,
            })
        });

        on_tick(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
        SetTimer(Some(hwnd), 1, TICK_MS, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, eff: Eff, recent_ready: bool) -> Row {
        Row {
            s: Session {
                session_id: id.into(),
                state: State::Idle,
                cwd: String::new(),
                activity: String::new(),
                since: 0,
                updated: 0,
                transcript_path: String::new(),
                host_session_id: String::new(),
            },
            eff,
            recent_ready,
        }
    }

    #[test]
    fn overall_mixes_states() {
        let (scene, bar) = overall(&[]);
        assert_eq!((scene, bar), (Scene::plain(Look::Idle), Bar::Off));

        // One working, one done: working critter, green badge, busy bar.
        let (scene, bar) = overall(&[row("a", Eff::Working, false), row("b", Eff::Ready, true)]);
        assert_eq!(scene.look, Look::Working);
        assert!(scene.done_badge && !scene.ask_badge);
        assert_eq!(bar, Bar::Busy);

        // The only active chat waits: the critter itself hops, no extra badge.
        let (scene, bar) = overall(&[row("a", Eff::Waiting, false), row("b", Eff::Ready, false)]);
        assert_eq!(scene.look, Look::Waiting);
        assert!(!scene.ask_badge);
        assert_eq!(bar, Bar::Attention);

        // Waiting among several: calm critter with the yellow badge.
        let (scene, _) = overall(&[row("a", Eff::Waiting, false), row("b", Eff::Waiting, false)]);
        assert_eq!(scene.look, Look::Calm);
        assert!(scene.ask_badge);
    }

    #[test]
    fn transitions_fire_once_and_skip_new_sessions() {
        let mut last = HashMap::new();
        assert!(transitions(&mut last, &[row("a", Eff::Working, false)]).is_empty());
        assert_eq!(
            transitions(&mut last, &[row("a", Eff::Ready, true)]),
            vec![Effect::Done]
        );
        assert!(transitions(&mut last, &[row("a", Eff::Ready, true)]).is_empty());
        assert_eq!(
            transitions(&mut last, &[row("a", Eff::Waiting, false)]),
            vec![Effect::Question]
        );
        // A session that appears already waiting plays nothing.
        assert!(transitions(
            &mut last,
            &[row("a", Eff::Waiting, false), row("b", Eff::Waiting, false)]
        )
        .is_empty());
        // Removed sessions are forgotten.
        transitions(&mut last, &[]);
        assert!(last.is_empty());
    }

    #[test]
    fn summary_and_elapsed() {
        assert_eq!(summary(&[]), "Peek · idle");
        let rows = [
            row("a", Eff::Waiting, false),
            row("b", Eff::Working, false),
            row("c", Eff::Working, false),
        ];
        assert_eq!(summary(&rows), "Peek · 1 waiting for you · 2 working");
        assert_eq!(elapsed(10_000), "now");
        assert_eq!(elapsed(5 * 60_000), "5m");
        assert_eq!(elapsed(125 * 60_000), "2h 05m");
    }
}
