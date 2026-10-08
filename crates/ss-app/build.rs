//! Embeds the application icons as Win32 resources, without needing a resource compiler: the
//! `.ico` files are repacked into a compiled `.res` file, which the MSVC linker takes directly.
//!
//! Icon group 1 (`assets/icon/app.ico`) is what Explorer shows for the exe and what GPUI uses for
//! the window (taskbar, Alt+Tab); group 2 (`live.ico`) is the tray icon while sharing.
//! Regenerate both with `node scripts/make-icons.mjs`.

use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;

/// Icon groups: (resource id of the group, file, first resource id of its images).
const GROUPS: &[(u16, &str, u16)] = &[(1, "assets/icon/app.ico", 101), (2, "assets/icon/live.ico", 201)];

fn main() {
    for (_, file, _) in GROUPS {
        println!("cargo:rerun-if-changed={file}");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let mut res = vec![];
    // A .res file starts with an empty entry.
    entry(&mut res, 0, 0, 0, &[]);
    for (group_id, file, first_image) in GROUPS {
        let ico = std::fs::read(file).unwrap_or_else(|e| panic!("{file}: {e}"));
        let images = parse_ico(&ico).unwrap_or_else(|| panic!("{file}: not a valid .ico"));
        // GRPICONDIR: like the .ico directory, but entries name a resource id instead of an offset.
        let mut group = vec![];
        group.extend_from_slice(&0u16.to_le_bytes());
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&(images.len() as u16).to_le_bytes());
        for (i, img) in images.iter().enumerate() {
            let id = first_image + i as u16;
            group.extend_from_slice(&img.dir[..12]); // width … bytes in resource
            group.extend_from_slice(&id.to_le_bytes());
            entry(&mut res, RT_ICON, id, 0x1010, img.data);
        }
        entry(&mut res, RT_GROUP_ICON, *group_id, 0x1030, &group);
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ss-app.res");
    std::fs::write(&out, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

struct IcoImage<'a> {
    /// The 16-byte ICONDIRENTRY (its first 12 bytes match GRPICONDIRENTRY).
    dir: &'a [u8],
    data: &'a [u8],
}

fn parse_ico(b: &[u8]) -> Option<Vec<IcoImage<'_>>> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize);
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    (0..u16_at(4)? as usize)
        .map(|i| {
            let e = 6 + i * 16;
            let (len, off) = (u32_at(e + 8)?, u32_at(e + 12)?);
            Some(IcoImage { dir: b.get(e..e + 16)?, data: b.get(off..off + len)? })
        })
        .collect()
}

/// Appends one resource with a numeric type and name (RESOURCEHEADER + data, DWORD-aligned).
fn entry(res: &mut Vec<u8>, ty: u16, name: u16, flags: u16, data: &[u8]) {
    let header_size = 32u32;
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&header_size.to_le_bytes());
    for v in [0xFFFF, ty, 0xFFFF, name] {
        res.extend_from_slice(&v.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // data version
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&(if ty == 0 { 0 } else { LANG_EN_US }).to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // version
    res.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    res.extend_from_slice(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}
