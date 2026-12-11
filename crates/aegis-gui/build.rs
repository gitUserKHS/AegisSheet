//! Gives the Windows exe its icon, version information and manifest (common controls v6,
//! per-monitor DPI v2, long paths). The resource file is written here byte by byte, so no
//! resource compiler and no extra crate is needed; the MSVC linker takes the `.res` as an input.

use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;
const LANG_EN_US: u16 = 0x0409;

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = dir.join("../../assets/aegis.ico");
    let manifest = dir.join("res/aegis-gui.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let ico = std::fs::read(&icon).expect("assets/aegis.ico");
    let man = std::fs::read(&manifest).expect("res/aegis-gui.manifest");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let res = resources(&ico, &man, &version).expect("assets/aegis.ico is not an icon file");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("aegis-gui.res");
    std::fs::write(&out, res).expect("write aegis-gui.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
    // the manifest comes from the resource file, not from the linker
    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
}

fn u16le(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn u32le(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn pad4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

/// One entry of a .res file: a 32-byte header with numeric type and name, then the data.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, lang: u16, data: &[u8]) {
    u32le(out, data.len() as u32);
    u32le(out, 32);
    u16le(out, 0xFFFF);
    u16le(out, kind);
    u16le(out, 0xFFFF);
    u16le(out, name);
    u32le(out, 0); // data version
    u16le(out, flags);
    u16le(out, lang);
    u32le(out, 0); // version
    u32le(out, 0); // characteristics
    out.extend_from_slice(data);
    pad4(out);
}

fn resources(ico: &[u8], manifest: &[u8], version: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    // a .res file starts with an empty entry
    entry(&mut out, 0, 0, 0, 0, &[]);
    // icon images (RT_ICON 1..n) and the group that lists them (RT_GROUP_ICON 1)
    let rd16 = |i: usize| -> Option<u16> { Some(u16::from_le_bytes(ico.get(i..i + 2)?.try_into().ok()?)) };
    let rd32 = |i: usize| -> Option<u32> { Some(u32::from_le_bytes(ico.get(i..i + 4)?.try_into().ok()?)) };
    if rd16(0)? != 0 || rd16(2)? != 1 {
        return None;
    }
    let n = rd16(4)? as usize;
    let mut group = Vec::new();
    u16le(&mut group, 0);
    u16le(&mut group, 1);
    u16le(&mut group, n as u16);
    for i in 0..n {
        let e = 6 + 16 * i;
        let (size, offset) = (rd32(e + 8)? as usize, rd32(e + 12)? as usize);
        let image = ico.get(offset..offset + size)?;
        entry(&mut out, RT_ICON, (i + 1) as u16, 0x1010, LANG_EN_US, image);
        group.extend_from_slice(ico.get(e..e + 8)?); // width, height, colours, reserved, planes, bits
        u32le(&mut group, size as u32);
        u16le(&mut group, (i + 1) as u16);
    }
    entry(&mut out, RT_GROUP_ICON, 1, 0x1030, LANG_EN_US, &group);
    entry(&mut out, RT_VERSION, 1, 0x0030, LANG_EN_US, &version_info(version));
    entry(&mut out, RT_MANIFEST, 1, 0x0030, LANG_EN_US, manifest);
    Some(out)
}

/// A VS_VERSIONINFO block: `key`, an optional binary or text value, then child blocks.
fn node(key: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    let value_len = if text { value.len() / 2 } else { value.len() };
    u16le(&mut v, value_len as u16);
    u16le(&mut v, if text { 1 } else { 0 });
    for c in key.encode_utf16().chain([0]) {
        u16le(&mut v, c);
    }
    pad4(&mut v);
    v.extend_from_slice(value);
    for c in children {
        pad4(&mut v);
        v.extend_from_slice(c);
    }
    let len = v.len() as u16;
    v[..2].copy_from_slice(&len.to_le_bytes());
    v
}

fn wide_z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

fn version_info(version: &str) -> Vec<u8> {
    let nums: Vec<u16> = version.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let n = |i: usize| nums.get(i).copied().unwrap_or(0) as u32;
    let (ms, ls) = ((n(0) << 16) | n(1), n(2) << 16);
    let mut fixed = Vec::new();
    for x in [0xFEEF04BD, 0x0001_0000, ms, ls, ms, ls, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0] {
        u32le(&mut fixed, x);
    }
    let dotted = format!("{}.{}.{}.0", n(0), n(1), n(2));
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "AegisSheet"),
        ("FileDescription", "AegisSheet Desktop Spreadsheet"),
        ("FileVersion", dotted.as_str()),
        ("InternalName", "aegis_gui"),
        ("LegalCopyright", "Copyright (c) 2026 AegisSheet (MIT License)"),
        ("OriginalFilename", "aegis_gui.exe"),
        ("ProductName", "AegisSheet"),
        ("ProductVersion", version),
    ]
    .iter()
    .map(|(k, v)| node(k, &wide_z(v), true, &[]))
    .collect();
    let table = node("040904B0", &[], true, &strings);
    let sfi = node("StringFileInfo", &[], true, &[table]);
    let mut trans = Vec::new();
    u16le(&mut trans, 0x0409);
    u16le(&mut trans, 1200);
    let var = node("Translation", &trans, false, &[]);
    let vfi = node("VarFileInfo", &[], true, &[var]);
    node("VS_VERSION_INFO", &fixed, false, &[sfi, vfi])
}
