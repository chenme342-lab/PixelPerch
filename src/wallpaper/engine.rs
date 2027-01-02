//! Wallpaper Engine integration: discovers the local installation and Steam
//! Workshop libraries, scans subscribed/default wallpapers, reads the active
//! wallpaper from `config.json`, and switches wallpapers via the official CLI.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use serde_json::Value;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::w;

use super::sources::Section;
use crate::log;

const WORKSHOP_APP_ID: &str = "431960";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Kind of a Wallpaper Engine project (`project.json`'s `type` field).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Scene,
    Video,
    Web,
    Other,
}

impl Kind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "scene" => Self::Scene,
            "video" => Self::Video,
            "web" => Self::Web,
            _ => Self::Other,
        }
    }
}

/// A discovered local Wallpaper Engine installation.
#[derive(Clone, Debug)]
pub struct Installation {
    pub dir: PathBuf,
    pub exe: PathBuf,
    pub workshop_dirs: Vec<PathBuf>,
}

/// One scanned Wallpaper Engine wallpaper item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeWallpaper {
    /// Stable identifier: `ws-<folder>` or `def-<folder>`.
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub dir: PathBuf,
    pub project_json: PathBuf,
    pub preview: Option<PathBuf>,
    pub is_default: bool,
    pub modified: u64,
}

impl WeWallpaper {
    pub fn matches_section(&self, section: Section) -> bool {
        match section {
            Section::Workshop => !self.is_default,
            Section::Scene => !self.is_default && self.kind == Kind::Scene,
            Section::Video => !self.is_default && self.kind == Kind::Video,
            Section::Web => !self.is_default && self.kind == Kind::Web,
            Section::Default => self.is_default,
        }
    }
}

/// Returns the executable path of a currently running Wallpaper Engine process
/// (`wallpaper64.exe` or `wallpaper32.exe`), if any.
fn running_exe() -> Option<PathBuf> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found: Option<PathBuf> = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case("wallpaper64.exe") || name.eq_ignore_ascii_case("wallpaper32.exe") {
                    if let Some(path) = crate::taskmgr::sys::exe_path(entry.th32ProcessID) {
                        found = Some(PathBuf::from(path));
                        break;
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// Reads `HKCU\Software\Valve\Steam\SteamPath`, if Steam is installed.
fn steam_path_from_registry() -> Option<PathBuf> {
    let mut buf = [0u16; 512];
    let mut bytes = (buf.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let len = (bytes as usize / 2).saturating_sub(1);
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    let s = String::from_utf16_lossy(&buf[..end]);
    (!s.trim().is_empty()).then(|| PathBuf::from(s.replace('/', "\\")))
}

/// Extracts Steam library root paths from `libraryfolders.vdf`.
pub fn parse_vdf_paths(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in vdf.lines() {
        let mut parts = Vec::new();
        let mut rest = line;
        while let Some(start) = rest.find('"') {
            rest = &rest[start + 1..];
            let Some(end) = rest.find('"') else { break };
            parts.push(&rest[..end]);
            rest = &rest[end + 1..];
        }
        if parts.len() >= 2 && parts[0].eq_ignore_ascii_case("path") {
            let p = parts[1].replace("\\\\", "\\").replace('/', "\\");
            if !p.is_empty() {
                out.push(PathBuf::from(p));
            }
        }
    }
    out
}

fn steam_libraries() -> Vec<PathBuf> {
    let mut libs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        let key = p.to_string_lossy().to_lowercase();
        if !key.is_empty() && seen.insert(key) {
            libs.push(p);
        }
    };
    if let Some(steam) = steam_path_from_registry() {
        let vdf = steam.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = std::fs::read_to_string(&vdf) {
            for p in parse_vdf_paths(&text) {
                push(p);
            }
        }
        push(steam);
    }
    for drive in ['C', 'D', 'E', 'F'] {
        for sub in [r"Program Files (x86)\Steam", r"Program Files\Steam", "Steam", "SteamLibrary"] {
            let p = PathBuf::from(format!("{drive}:\\{sub}"));
            if p.join("steamapps").is_dir() {
                push(p);
            }
        }
    }
    libs
}

fn pick_exe_in(dir: &Path) -> Option<PathBuf> {
    for name in ["wallpaper64.exe", "wallpaper32.exe"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Locates Wallpaper Engine and its Steam Workshop content directories.
pub fn discover() -> Option<Installation> {
    let libs = steam_libraries();
    let (dir, exe) = if let Some(exe) = running_exe() {
        let dir = exe.parent()?.to_path_buf();
        (dir, exe)
    } else {
        let found = libs.iter().find_map(|lib| {
            let d = lib.join("steamapps").join("common").join("wallpaper_engine");
            let e = pick_exe_in(&d)?;
            Some((d, e))
        })?;
        found
    };

    let mut workshop_dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut add_ws = |ws: PathBuf| {
        if ws.is_dir() {
            let key = ws.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                workshop_dirs.push(ws);
            }
        }
    };
    if let Some(steamapps) = dir.parent().and_then(Path::parent) {
        add_ws(steamapps.join("workshop").join("content").join(WORKSHOP_APP_ID));
    }
    for lib in libs {
        add_ws(lib.join("steamapps").join("workshop").join("content").join(WORKSHOP_APP_ID));
    }

    Some(Installation { dir, exe, workshop_dirs })
}

fn dir_modified(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// Parses a single wallpaper's `project.json`.
pub fn parse_project(dir: &Path, raw: &str, is_default: bool) -> Option<WeWallpaper> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let v: Value = serde_json::from_str(text).ok()?;
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let id = format!("{}-{folder}", if is_default { "def" } else { "ws" });
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(folder);
    let kind = v.get("type").and_then(Value::as_str).map(Kind::parse).unwrap_or(Kind::Other);
    let preview_name = v.get("preview").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let preview = preview_name
        .map(|n| dir.join(n))
        .filter(|p| p.is_file())
        .or_else(|| ["preview.jpg", "preview.png", "preview.gif"].into_iter().map(|n| dir.join(n)).find(|p| p.is_file()));
    let project_json = dir.join("project.json");
    let modified = dir_modified(&project_json).max(dir_modified(dir));
    Some(WeWallpaper { id, title, kind, dir: dir.to_path_buf(), project_json, preview, is_default, modified })
}

fn scan_folder(root: &Path, is_default: bool, out: &mut Vec<WeWallpaper>, seen: &mut HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let pj = dir.join("project.json");
        let Ok(raw) = std::fs::read_to_string(&pj) else { continue };
        if let Some(w) = parse_project(&dir, &raw, is_default)
            && seen.insert(w.id.clone())
        {
            out.push(w);
        }
    }
}

/// Scans all subscribed Workshop wallpapers (newest first) and built-in
/// default wallpapers (alphabetical).
pub fn scan(inst: &Installation) -> Vec<WeWallpaper> {
    let mut workshop = Vec::new();
    let mut defaults = Vec::new();
    let mut seen = HashSet::new();
    for ws in &inst.workshop_dirs {
        scan_folder(ws, false, &mut workshop, &mut seen);
    }
    workshop.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));

    let def_dir = inst.dir.join("projects").join("defaultprojects");
    scan_folder(&def_dir, true, &mut defaults, &mut seen);
    defaults.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));

    workshop.extend(defaults);
    workshop
}

fn norm_path(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Extracts wallpaper file paths from Wallpaper Engine's `config.json`
/// (`selectedwallpapers` across monitors, newest monitor entry first).
pub fn selected_files_from_config(raw: &str) -> Vec<String> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Ok(Value::Object(root)) = serde_json::from_str(text) else { return Vec::new() };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, val) in root {
        if key.starts_with('?') {
            continue;
        }
        let Some(Value::Object(sel)) = val.pointer("/general/wallpaperconfig/selectedwallpapers") else { continue };
        for (mon, entry) in sel {
            if let Some(file) = entry.get("file").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                pairs.push((mon.clone(), file.to_string()));
            }
        }
    }
    // Sort Monitor1 before Monitor0 so active laptop/secondary slots take precedence when Monitor0 is stale.
    pairs.sort_by(|a, b| b.0.cmp(&a.0));
    pairs.into_iter().map(|(_, f)| f).collect()
}

/// Matches a `selectedwallpapers` file path against scanned wallpaper directories.
pub fn match_selected(files: &[String], list: &[WeWallpaper], prefer_id: Option<&str>) -> Option<String> {
    let matched: Vec<String> = files
        .iter()
        .filter_map(|f| {
            let nf = norm_path(f);
            list.iter()
                .find(|w| {
                    let nd = norm_path(&w.dir.to_string_lossy());
                    nf == nd || nf.starts_with(&format!("{nd}/"))
                })
                .map(|w| w.id.clone())
        })
        .collect();
    if let Some(pref) = prefer_id
        && matched.iter().any(|id| id == pref)
    {
        return Some(pref.to_string());
    }
    matched.into_iter().next()
}

/// Reads the currently active wallpaper ID from Wallpaper Engine's `config.json`.
pub fn current_id(inst: &Installation, list: &[WeWallpaper], prefer_id: Option<&str>) -> Option<String> {
    let raw = std::fs::read_to_string(inst.dir.join("config.json")).ok()?;
    let files = selected_files_from_config(&raw);
    match_selected(&files, list, prefer_id)
}

/// Tells Wallpaper Engine to open `project_json` using the matching running
/// executable (or the discovered one if not running yet).
pub fn apply(inst: &Installation, project_json: &Path) -> Result<(), String> {
    let exe = running_exe().unwrap_or_else(|| inst.exe.clone());
    let status = Command::new(&exe)
        .args(["-control", "openWallpaper", "-file"])
        .arg(project_json)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| {
            log::debug(&format!("wallpaper engine launch failed ({}): {e}", exe.display()));
            k!("Wallpaper Engine didn't answer").to_string()
        })?;
    if !status.success() {
        log::debug(&format!("wallpaper engine exited with {status}"));
        return Err(k!("Wallpaper Engine didn't take the wallpaper").to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_library_folders_vdf() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "D:\\steam"
    }
    "1"
    {
        "path"      "E:\\SteamLibrary"
    }
}
"#;
        assert_eq!(parse_vdf_paths(vdf), [PathBuf::from(r"D:\steam"), PathBuf::from(r"E:\SteamLibrary")]);
    }

    #[test]
    fn parses_project_json_with_bom_and_case_insensitive_types() {
        let dir = Path::new(r"D:\steam\steamapps\workshop\content\431960\12345");
        let raw = "\u{feff}{\"title\": \"Snow Prayer\", \"type\": \"Scene\", \"preview\": \"preview.gif\"}";
        let w = parse_project(dir, raw, false).expect("parsed");
        assert_eq!(w.id, "ws-12345");
        assert_eq!(w.title, "Snow Prayer");
        assert_eq!(w.kind, Kind::Scene);
        assert!(w.matches_section(Section::Workshop));
        assert!(w.matches_section(Section::Scene));
        assert!(!w.matches_section(Section::Video));
        assert!(!w.matches_section(Section::Default));

        let def = parse_project(Path::new(r"D:\we\projects\defaultprojects\beach"), "{\"title\":\"\",\"type\":\"Video\"}", true).expect("default");
        assert_eq!((def.id.as_str(), def.title.as_str(), def.kind), ("def-beach", "beach", Kind::Video));
        assert!(def.matches_section(Section::Default));
        assert!(!def.matches_section(Section::Workshop));
    }

    #[test]
    fn extracts_and_matches_selected_wallpaper_from_config_json() {
        let cfg = r#"{
            "?installdirectory": "D:/steam/steamapps/common/wallpaper_engine",
            "user": {
                "general": {
                    "wallpaperconfig": {
                        "selectedwallpapers": {
                            "Monitor0": { "file": "D:/steam/steamapps/workshop/content/431960/100/index.html" },
                            "Monitor1": { "file": "D:/steam/steamapps/workshop/content/431960/200/scene.pkg" }
                        }
                    }
                }
            }
        }"#;
        let files = selected_files_from_config(cfg);
        assert_eq!(files.len(), 2);
        let mk = |id: &str, folder: &str| WeWallpaper {
            id: id.into(),
            title: id.into(),
            kind: Kind::Scene,
            dir: PathBuf::from(format!(r"D:\steam\steamapps\workshop\content\431960\{folder}")),
            project_json: PathBuf::from(format!(r"D:\steam\steamapps\workshop\content\431960\{folder}\project.json")),
            preview: None,
            is_default: false,
            modified: 0,
        };
        let list = [mk("ws-100", "100"), mk("ws-200", "200")];
        assert_eq!(match_selected(&files, &list, None).as_deref(), Some("ws-200"));
        assert_eq!(match_selected(&files, &list, Some("ws-100")).as_deref(), Some("ws-100"));
    }
}
