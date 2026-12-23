use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use strum::{EnumString, IntoStaticStr};

const PATH: &str = "/storage/dash.toml";

#[derive(Serialize, Deserialize, Default, Debug, PartialEq, Clone)]
#[serde(default)]
pub struct Prefs {
    /// accent color as "#rrggbb"; none keeps the theme's default
    pub color: Option<String>,
    pub shuffle: bool,
    /// recreates the shuffled order; with `song` it marks the place in it
    pub shuffle_seed: u32,
    #[serde(rename = "loop")]
    pub looping: bool,
    /// song to start from: the one that was playing, or the one picked in the library
    pub song: Option<PathBuf>,
    /// library folder picked to play (an artist or album); none plays the whole library
    pub folder: Option<PathBuf>,
    pub source: Source,
}

/// What plays. Its name, "local" or "bluetooth", is what the prefs file and the UI use.
#[derive(
    Serialize, Deserialize, Default, Debug, PartialEq, Clone, Copy, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum Source {
    #[default]
    Local,
    Bluetooth,
}

/// Missing file or bad TOML gives the defaults; the next change rewrites it.
pub fn load() -> Prefs {
    let path = Path::new(PATH);
    let Ok(text) = fs::read_to_string(path) else {
        return Prefs::default();
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        eprintln!("prefs: ignoring {}: {e}", path.display());
        Prefs::default()
    })
}

pub fn update(change: impl FnOnce(&mut Prefs)) {
    let before = load();
    let mut prefs = before.clone();
    change(&mut prefs);

    // Dont't write if there are no changes
    if prefs == before {
        return;
    }

    let saved = toml::to_string(&prefs)
        .map_err(std::io::Error::other)
        .and_then(|text| fs::write(PATH, text));
    if let Err(e) = saved {
        eprintln!("prefs: can't save {PATH}: {e}");
    }
}
