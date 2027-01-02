//! The Wallpapers tab: browses and switches local Wallpaper Engine wallpapers
//! (Workshop, Scene, Video, Web, Default) with instant local thumbnails.

pub mod colours;
pub mod desk;
pub mod engine;
pub mod panel;
pub mod sources;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::calendar::dates::Day;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::monitors;
use crate::net;
use crate::render::image::decode_pixels;
use engine::{Installation, WeWallpaper};
use sources::{Picture, Section, THUMB};

/// One wallpaper switch at a time.
static JOB: Mutex<()> = Mutex::new(());

/// Turning past the tab takes less, and then reads nothing.
const OPEN_FIRST: Duration = Duration::from_millis(120);

const NOT_FOUND: &str = k!("Wallpaper Engine was not found on this PC");
const NOT_IN_LIST: &str = k!("That wallpaper is no longer on disk");

/// A wallpaper card in the tab.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pick {
    Picture(String),
}

/// Small pixels of a card, ready to upload (premultiplied BGRA).
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Pixels({}x{})", self.w, self.h)
    }
}

/// What the background jobs tell the tab.
#[derive(Debug)]
pub enum News {
    Pictures(Section, Vec<Picture>),
    /// What Wallpaper Engine currently shows.
    Current(Pick),
    Thumb(Pick, Pixels),
    /// The section's scan finished, or why not.
    Looked(Section, Result<(), String>),
    /// A switch finished, or why not.
    Changed(Result<(), String>),
    /// The daily switch finished, or why not.
    Daily(Result<(), String>),
}

/// Kept between runs in `data\wallpapers\kept.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// Last wallpaper chosen through PixelPerch.
    last: String,
    /// Last day number a daily Wallpaper Engine switch ran.
    daily_day: i64,
    /// Last daily wallpaper id.
    daily: String,
}

fn dir() -> PathBuf {
    let d = crate::config::data_dir().join("wallpapers");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn read_kept() -> Kept {
    std::fs::read(dir().join("kept.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_kept(kept: &Kept) {
    let path = dir().join("kept.json");
    let part = path.with_extension("part");
    if let Ok(bytes) = serde_json::to_vec(kept)
        && std::fs::write(&part, bytes).is_ok()
    {
        let _ = std::fs::rename(&part, &path);
    }
}

/// The largest screen's size.
pub fn screen_size() -> (u32, u32) {
    let sizes = monitors::enumerate().into_iter().map(|m| (m.rect.width().max(1) as u32, m.rect.height().max(1) as u32));
    sizes.max_by_key(|(w, h)| u64::from(*w) * u64::from(*h)).unwrap_or((1920, 1080))
}

fn send(tx: &EventSender, n: News) {
    tx.send(AppEvent::Wallpaper(n));
}

fn send_thumb(tx: &EventSender, pick: Pick, path: &Path) {
    let pixels = std::fs::read(path).ok().and_then(|b| decode_pixels(&b, THUMB.0).ok());
    if let Some((w, h, px)) = pixels {
        send(tx, News::Thumb(pick, Pixels { w, h, px }));
    }
}

fn pictures_for(all: &[WeWallpaper], section: Section) -> Vec<Picture> {
    all.iter().filter(|w| w.matches_section(section)).map(|w| Picture { id: w.id.clone(), title: w.title.clone() }).collect()
}

/// Scans Wallpaper Engine locally and sends the section's list, active item,
/// and decoded preview thumbnails.
pub fn look(tx: EventSender, section: Section, refresh: bool, open: Arc<AtomicBool>) {
    net::spawn("wallpapers", move || {
        std::thread::sleep(OPEN_FIRST);
        if !refresh && !open.load(Ordering::Relaxed) {
            return;
        }
        let Some(inst) = engine::discover() else {
            send(&tx, News::Pictures(section, Vec::new()));
            send(&tx, News::Looked(section, Err(NOT_FOUND.into())));
            return;
        };
        let all = engine::scan(&inst);
        let kept = read_kept();
        let prefer = (!kept.last.is_empty()).then_some(kept.last.as_str());
        if let Some(cur) = engine::current_id(&inst, &all, prefer).or_else(|| prefer.map(str::to_string)) {
            send(&tx, News::Current(Pick::Picture(cur)));
        }
        let list = pictures_for(&all, section);
        send(&tx, News::Pictures(section, list));
        send(&tx, News::Looked(section, Ok(())));
        for w in all.iter().filter(|w| w.matches_section(section)).take_while(|_| open.load(Ordering::Relaxed)) {
            if let Some(preview) = &w.preview {
                send_thumb(&tx, Pick::Picture(w.id.clone()), preview);
            }
        }
    });
}

fn switch_to(inst: &Installation, all: &[WeWallpaper], id: &str) -> Result<(), String> {
    let item = all.iter().find(|w| w.id == id).ok_or_else(|| NOT_IN_LIST.to_string())?;
    engine::apply(inst, &item.project_json)
}

/// Switches Wallpaper Engine to the clicked wallpaper.
pub fn choose(tx: EventSender, pick: Pick, _size: (u32, u32)) {
    net::spawn("wallpaper", move || {
        let _one = JOB.lock().unwrap_or_else(|e| e.into_inner());
        let Pick::Picture(id) = &pick;
        let done = match engine::discover() {
            Some(inst) => {
                let all = engine::scan(&inst);
                switch_to(&inst, &all, id)
            }
            None => Err(NOT_FOUND.into()),
        };
        if done.is_ok() {
            let mut kept = read_kept();
            kept.last = id.clone();
            write_kept(&kept);
            send(&tx, News::Current(pick));
        }
        send(&tx, News::Changed(done));
    });
}

/// Picks one Wallpaper Engine wallpaper for today from `section` when "Daily"
/// is turned on.
pub fn daily(tx: EventSender, section: Section, _size: (u32, u32)) {
    net::spawn("wallpaper", move || {
        let _one = JOB.lock().unwrap_or_else(|e| e.into_inner());
        let done = put_up_daily(section).inspect_err(|e| log::debug(e));
        if let Ok(Some(id)) = &done {
            send(&tx, News::Current(Pick::Picture(id.clone())));
        }
        send(&tx, News::Daily(done.map(|_| ())));
    });
}

fn pick_daily_id(list: &[Picture], day: i64) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let idx = day.rem_euclid(list.len() as i64) as usize;
    Some(list[idx].id.clone())
}

fn put_up_daily(section: Section) -> Result<Option<String>, String> {
    let day = Day::today().number();
    let mut kept = read_kept();
    let inst = engine::discover().ok_or_else(|| NOT_FOUND.to_string())?;
    let all = engine::scan(&inst);
    let list = pictures_for(&all, section);
    let Some(id) = pick_daily_id(&list, day) else {
        return Ok(None);
    };
    if kept.daily_day == day && kept.daily == id {
        return Ok(None);
    }
    switch_to(&inst, &all, &id)?;
    kept.daily_day = day;
    kept.daily = id.clone();
    kept.last = id.clone();
    write_kept(&kept);
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_pick_rotates_cleanly_across_days() {
        let list = [
            Picture { id: "ws-1".into(), title: "One".into() },
            Picture { id: "ws-2".into(), title: "Two".into() },
            Picture { id: "ws-3".into(), title: "Three".into() },
        ];
        assert_eq!(pick_daily_id(&[], 10), None);
        assert_eq!(pick_daily_id(&list, 0).as_deref(), Some("ws-1"));
        assert_eq!(pick_daily_id(&list, 1).as_deref(), Some("ws-2"));
        assert_eq!(pick_daily_id(&list, 3).as_deref(), Some("ws-1"));
    }

    #[test]
    fn kept_state_round_trips_and_handles_old_json() {
        let k = Kept { last: "ws-100".into(), daily_day: 42, daily: "ws-100".into() };
        assert_eq!(serde_json::from_str::<Kept>(&serde_json::to_string(&k).unwrap()).unwrap(), k);
        assert_eq!(serde_json::from_str::<Kept>("{\"yours\":[],\"daily\":\"OHR.X\"}").unwrap().daily, "OHR.X");
    }
}
