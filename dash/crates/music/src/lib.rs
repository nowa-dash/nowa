//! Local music: finds songs on disk, reads their tags, plays them.
use lofty::config::{ParseOptions, ParsingMode};
use lofty::prelude::*;
use lofty::probe::Probe;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use monitor::Monitor;
pub use player::Player;
pub use spectrum::{BANDS, Spectrum};

mod monitor;
mod player;
mod spectrum;

/// The music folder: where the music partition is mounted on the device.
pub const LIBRARY: &str = "/storage/music";

pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Duration,
}

/// Songs laid out as `root/artist/album/song`. Unreadable folders are skipped.
pub fn scan(root: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut songs = Vec::new();
    for artist in list(root.as_ref()) {
        for album in list(&artist) {
            songs.extend(list(&album));
        }
    }
    songs
}

/// What's in a folder, sorted; nothing when it can't be read.
pub fn list(folder: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// Tags and length of a song; missing tags read as "None".
pub fn track(path: &Path) -> Option<Track> {
    // relaxed: some files have a broken tag frame, and strict parsing then fails the whole song
    let options = ParseOptions::new().parsing_mode(ParsingMode::Relaxed);
    let file = Probe::open(path).ok()?.options(options).read().ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let get = |f: fn(&lofty::tag::Tag) -> Option<std::borrow::Cow<'_, str>>| {
        tag.and_then(f)
            .map_or("None".to_string(), |s| s.into_owned())
    };
    Some(Track {
        title: get(|t| t.title()),
        artist: get(|t| t.artist()),
        album: get(|t| t.album()),
        duration: file.properties().duration(),
    })
}

pub fn format_time(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}
