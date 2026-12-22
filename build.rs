//! Gives peek.exe the critter as its file icon. Windows shows that icon in Explorer,
//! the Start menu and search, and on combined taskbar buttons (by default the
//! taskbars of secondary monitors), which ignore the window's own animated icon.
//!
//! The icon is drawn by the same code as the taskbar icon and written as a compiled
//! resource file (.res), which the MSVC linker takes as a plain input: no resource
//! compiler needed.

#[allow(dead_code)]
#[path = "src/critter.rs"]
mod critter;

use std::path::PathBuf;

const SIZES: [u32; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/critter.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let scene = critter::Scene::plain(critter::Look::Calm);
    let images: Vec<Vec<u8>> = SIZES
        .iter()
        .map(|&s| icon_dib(&critter::render(scene, 0, s), s))
        .collect();

    // A .res file starts with an empty entry.
    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes()); // reserved
    group.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    group.extend_from_slice(&(SIZES.len() as u16).to_le_bytes());
    for (i, (img, &size)) in images.iter().zip(&SIZES).enumerate() {
        let id = i as u16 + 1;
        entry(&mut res, RT_ICON, id, 0x1010, img);
        let dim = if size >= 256 { 0 } else { size as u8 };
        group.extend_from_slice(&[dim, dim, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes()); // planes
        group.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        group.extend_from_slice(&(img.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);

    let path = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("peek.res");
    std::fs::write(&path, res).unwrap();
    println!("cargo:rustc-link-arg-bin=peek={}", path.display());
}

/// One resource in a .res file: header with numeric type and name, then the data.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // header size
    for id in [kind, name] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // language: neutral
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// Top-down BGRA as an icon image: 32-bit DIB of double height, bottom-up, followed
/// by the 1-bit AND mask (set where fully transparent).
fn icon_dib(bgra: &[u8], size: u32) -> Vec<u8> {
    let n = size as usize;
    let mask_stride = n.div_ceil(32) * 4;
    let mut out = Vec::new();
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((n * n * 4 + mask_stride * n) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution, palette
    for y in (0..n).rev() {
        out.extend_from_slice(&bgra[y * n * 4..(y + 1) * n * 4]);
    }
    for y in (0..n).rev() {
        let mut row = vec![0u8; mask_stride];
        for x in 0..n {
            if bgra[(y * n + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}
