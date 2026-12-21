//! The little pixel critter drawn as the taskbar icon, on a 16x16 grid that is
//! supersampled to any icon size.
//!
//! What is drawn is a [`Scene`]: a base look (what the sessions are doing overall),
//! two badges (a chat finished / a chat asks something) and, briefly, a one-shot
//! [`Effect`] when a single chat changes state.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Look {
    /// Nothing going on: grey, sleepy.
    Idle,
    /// Something is running: eyes glance around.
    Working,
    /// The only chat needs you: hops and waves until you look.
    Waiting,
    /// Awake, nothing running (chats finished or waiting among several).
    Calm,
}

/// One-shot animation played when a chat changes state. It takes over the whole icon,
/// flashing in a 4-frame cycle: big colored tile with a symbol, the same tile "popping"
/// smaller and lighter, then twice the critter on a dark tile with a colored frame.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Effect {
    /// A chat finished: green tile with a check mark, critter jumping.
    Done,
    /// A chat asks something / needs permission: yellow tile with "?", critter shaking.
    Question,
}

pub const EFFECT_FRAMES: u32 = 24;
pub const EFFECT_FRAME_MS: u64 = 150;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Scene {
    pub look: Look,
    pub effect: Option<Effect>,
    /// Green dot, bottom right: some chat finished recently.
    pub done_badge: bool,
    /// Yellow dot, top right: some chat is waiting for you.
    pub ask_badge: bool,
}

impl Scene {
    pub fn plain(look: Look) -> Self {
        Scene {
            look,
            effect: None,
            done_badge: false,
            ask_badge: false,
        }
    }

    /// (frame count, ms per frame) of the looping base animation.
    pub fn timing(self) -> (u32, u64) {
        if self.effect.is_some() {
            return (EFFECT_FRAMES, EFFECT_FRAME_MS);
        }
        match self.look {
            Look::Idle | Look::Calm => (1, 1000),
            Look::Working => (4, 650),
            Look::Waiting => (10, 170),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Pose {
    dx: i32,
    dy: i32,
    left_up: bool,
    right_up: bool,
    eye_dx: i32,
    sleepy: bool,
    gray: bool,
    /// Sparkles around the critter: color and which of the two layouts.
    sparkles: Option<([u8; 3], bool)>,
    /// Badge radius multiplier, to make the effect's badge pulse.
    done_r: f32,
    ask_r: f32,
}

const BODY: [u8; 3] = [217, 119, 87];
const BODY_GRAY: [u8; 3] = [128, 128, 128];
const EYE: [u8; 3] = [35, 25, 20];
const GREEN: [u8; 3] = [76, 194, 110];
const YELLOW: [u8; 3] = [245, 190, 50];
const RING: [u8; 3] = [24, 24, 24];
const GREEN_LIGHT: [u8; 3] = [140, 230, 160];
const YELLOW_LIGHT: [u8; 3] = [255, 224, 120];
const WHITE: [u8; 3] = [255, 255, 255];
const DARK_TILE: [u8; 3] = [38, 38, 38];

#[rustfmt::skip]
const CHECK: [&str; 16] = [
    "................",
    "................",
    "................",
    "............###.",
    "...........###..",
    "..........###...",
    ".........###....",
    ".##.....###.....",
    ".###...###......",
    "..###.###.......",
    "...#####........",
    "....###.........",
    ".....#..........",
    "................",
    "................",
    "................",
];

#[rustfmt::skip]
const QUESTION: [&str; 16] = [
    "................",
    "................",
    ".....######.....",
    "....########....",
    "....###..###....",
    "....###..###....",
    ".........###....",
    "........###.....",
    ".......###......",
    "......###.......",
    "......###.......",
    "................",
    "......###.......",
    "......###.......",
    "................",
    "................",
];

/// Inside a rounded square spanning `lo..hi` on both axes, corner radius `r`.
fn in_rounded(x: f32, y: f32, lo: f32, hi: f32, r: f32) -> bool {
    if x < lo || x > hi || y < lo || y > hi {
        return false;
    }
    let cx = x.clamp(lo + r, hi - r);
    let cy = y.clamp(lo + r, hi - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

/// Color of one sample of a full-icon effect frame.
fn effect_sample(
    e: Effect,
    frame: u32,
    g: &[[u8; 16]; 16],
    gray: bool,
    x: f32,
    y: f32,
    sz: f32,
) -> Option<[u8; 3]> {
    let (color, light, glyph, ink) = match e {
        Effect::Done => (GREEN, GREEN_LIGHT, &CHECK, WHITE),
        Effect::Question => (YELLOW, YELLOW_LIGHT, &QUESTION, EYE),
    };
    let radius = sz * 0.22;
    match frame % 4 {
        phase @ (0 | 1) => {
            let inset = if phase == 1 { sz * 0.08 } else { 0.0 };
            if !in_rounded(x, y, inset, sz - inset, radius) {
                return None;
            }
            let span = sz - 2.0 * inset;
            let gx = (((x - inset) / span * 16.0) as usize).min(15);
            let gy = (((y - inset) / span * 16.0) as usize).min(15);
            let on = glyph[gy].as_bytes()[gx] == b'#';
            Some(if on {
                ink
            } else if phase == 0 {
                color
            } else {
                light
            })
        }
        _ => {
            if !in_rounded(x, y, 0.0, sz, radius) {
                return None;
            }
            let gx = ((x * 16.0 / sz) as usize).min(15);
            let gy = ((y * 16.0 / sz) as usize).min(15);
            let border = sz * 0.1;
            match g[gy][gx] {
                1 if gray => Some(BODY_GRAY),
                1 => Some(BODY),
                2 => Some(EYE),
                _ if !in_rounded(x, y, border, sz - border, radius - border) => Some(color),
                3 => Some(color),
                _ => Some(DARK_TILE),
            }
        }
    }
}

fn pose(scene: Scene, frame: u32) -> Pose {
    let mut p = Pose::default();
    match scene.effect {
        Some(Effect::Done) => {
            let up = frame.is_multiple_of(2);
            p.dy = if up { -2 } else { 0 };
            p.left_up = true;
            p.right_up = true;
            p.sparkles = Some((GREEN, up));
            p.done_r = if up { 1.15 } else { 0.85 };
        }
        Some(Effect::Question) => {
            let left = frame.is_multiple_of(2);
            p.dx = if left { -1 } else { 1 };
            p.left_up = left;
            p.right_up = !left;
            p.sparkles = Some((YELLOW, left));
            p.ask_r = if left { 1.15 } else { 0.85 };
        }
        None => match scene.look {
            Look::Idle => {
                p.sleepy = true;
                p.gray = true;
            }
            Look::Calm => {}
            Look::Working => p.eye_dx = [0, 1, 0, -1][frame as usize % 4],
            Look::Waiting => {
                let (dy, l, r) = [
                    (-2, true, true),
                    (0, false, false),
                    (-2, true, true),
                    (0, false, false),
                    (0, true, false),
                    (0, false, true),
                    (0, true, false),
                    (0, false, true),
                    (0, false, false),
                    (0, false, false),
                ][frame as usize % 10];
                p.dy = dy;
                p.left_up = l;
                p.right_up = r;
            }
        },
    }
    if scene.done_badge && p.done_r == 0.0 {
        p.done_r = 1.0;
    }
    if scene.ask_badge && p.ask_r == 0.0 {
        p.ask_r = 1.0;
    }
    p
}

/// Grid cells: 0 empty, 1 body, 2 eye, 3 sparkle.
fn grid(p: &Pose) -> [[u8; 16]; 16] {
    let mut g = [[0u8; 16]; 16];

    if let Some((_, layout_a)) = p.sparkles {
        // Small plus-shaped sparkles around the critter, two alternating layouts.
        let centers: &[(i32, i32)] = if layout_a {
            &[(1, 1), (14, 2), (0, 12), (15, 13)]
        } else {
            &[(4, 0), (11, 1), (1, 7), (14, 9)]
        };
        for &(r, c) in centers {
            for (dr, dc) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
                let (rr, cc) = (r + dr, c + dc);
                if (0..16).contains(&rr) && (0..16).contains(&cc) {
                    g[rr as usize][cc as usize] = 3;
                }
            }
        }
    }

    let mut set = |r: i32, c: i32, v: u8| {
        let (r, c) = (r + p.dy, c + p.dx);
        if (0..16).contains(&r) && (0..16).contains(&c) {
            g[r as usize][c as usize] = v;
        }
    };
    for r in 3..=10 {
        for c in 3..=12 {
            set(r, c, 1);
        }
    }
    for c in [4, 6, 9, 11] {
        set(11, c, 1);
        set(12, c, 1);
    }
    let left: &[(i32, i32)] = if p.left_up {
        &[(5, 1), (5, 2), (4, 1), (3, 1)]
    } else {
        &[(7, 1), (7, 2), (8, 1), (8, 2)]
    };
    let right: &[(i32, i32)] = if p.right_up {
        &[(5, 13), (5, 14), (4, 14), (3, 14)]
    } else {
        &[(7, 13), (7, 14), (8, 13), (8, 14)]
    };
    for &(r, c) in left.iter().chain(right) {
        set(r, c, 1);
    }
    let first_eye_row = if p.sleepy { 6 } else { 5 };
    for r in first_eye_row..=6 {
        set(r, 5 + p.eye_dx, 2);
        set(r, 10 + p.eye_dx, 2);
    }
    g
}

/// Renders a frame as top-down BGRA (straight alpha), `size` x `size`.
pub fn render(scene: Scene, frame: u32, size: u32) -> Vec<u8> {
    let p = pose(scene, frame);
    let g = grid(&p);
    let n = size as usize;
    let sz = size as f32;
    const SS: usize = 4;
    let ring = (sz / 16.0).max(1.0);
    // (center x, center y, radius, color), drawn on top of the critter.
    let badges: Vec<(f32, f32, f32, [u8; 3])> =
        [(p.done_r, sz * 0.78, GREEN), (p.ask_r, sz * 0.22, YELLOW)]
            .into_iter()
            .filter(|(r, _, _)| *r > 0.0)
            .map(|(r, cy, color)| (sz * 0.78, cy, sz * 0.21 * r, color))
            .collect();
    let sparkle = p.sparkles.map(|(c, _)| c).unwrap_or(GREEN);
    let mut out = vec![0u8; n * n * 4];
    // A running effect owns the whole icon; badges come back afterwards.
    let badges = if scene.effect.is_some() {
        Vec::new()
    } else {
        badges
    };

    for y in 0..n {
        for x in 0..n {
            let (mut r, mut gr, mut b, mut hits) = (0f32, 0f32, 0f32, 0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let fx = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let fy = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    let badge = badges.iter().find_map(|&(cx, cy, br, color)| {
                        let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                        (d <= br).then_some(if d > br - ring { RING } else { color })
                    });
                    let color = if let Some(e) = scene.effect {
                        effect_sample(e, frame, &g, p.gray, fx, fy, sz)
                    } else {
                        badge.or_else(|| {
                            let gx = ((fx * 16.0 / sz) as usize).min(15);
                            let gy = ((fy * 16.0 / sz) as usize).min(15);
                            match g[gy][gx] {
                                1 if p.gray => Some(BODY_GRAY),
                                1 => Some(BODY),
                                2 => Some(EYE),
                                3 => Some(sparkle),
                                _ => None,
                            }
                        })
                    };
                    if let Some(c) = color {
                        r += c[0] as f32;
                        gr += c[1] as f32;
                        b += c[2] as f32;
                        hits += 1.0;
                    }
                }
            }
            if hits > 0.0 {
                let i = (y * n + x) * 4;
                out[i] = (b / hits) as u8;
                out[i + 1] = (gr / hits) as u8;
                out[i + 2] = (r / hits) as u8;
                out[i + 3] = (255.0 * hits / (SS * SS) as f32) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(img: &[u8], size: u32, x: u32, y: u32) -> u8 {
        img[((y * size + x) * 4 + 3) as usize]
    }

    #[test]
    fn every_scene_renders_at_any_size() {
        let looks = [Look::Idle, Look::Working, Look::Waiting, Look::Calm];
        for look in looks {
            for effect in [None, Some(Effect::Done), Some(Effect::Question)] {
                let scene = Scene {
                    effect,
                    done_badge: true,
                    ask_badge: true,
                    ..Scene::plain(look)
                };
                let (frames, ms) = scene.timing();
                assert!(frames >= 1 && ms > 0);
                for size in [16, 24, 32, 64] {
                    for f in 0..frames {
                        let img = render(scene, f, size);
                        assert_eq!(img.len(), (size * size * 4) as usize);
                        assert!(img.chunks(4).any(|p| p[3] == 255), "nothing drawn");
                    }
                }
            }
        }
    }

    #[test]
    fn effects_fill_the_whole_icon() {
        // The plain critter leaves the middle of the top edge empty; an effect frame
        // covers it, in the effect's color.
        let plain = render(Scene::plain(Look::Calm), 0, 32);
        assert_eq!(alpha(&plain, 32, 16, 1), 0);
        for (effect, color) in [(Effect::Done, GREEN), (Effect::Question, YELLOW)] {
            let img = render(
                Scene {
                    effect: Some(effect),
                    ..Scene::plain(Look::Calm)
                },
                0,
                32,
            );
            let i = ((32 + 16) * 4) as usize;
            assert_eq!([img[i + 2], img[i + 1], img[i]], color, "{effect:?}");
            assert_eq!(img[i + 3], 255);
        }
    }

    #[test]
    fn glyphs_are_16_wide() {
        for g in [&CHECK, &QUESTION] {
            assert!(g.iter().all(|row| row.len() == 16));
        }
    }
}
