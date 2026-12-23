//! Connects the music crate to the music page: playback controls and now-playing info, from the library
//! or a Bluetooth phone.
use crate::bluetooth::{Bluetooth, Playing};
use crate::prefs::{self, Source};
use crate::{AppWindow, LibraryState, MusicState};
use music::{Monitor, Player, format_time};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// `phone` is none without Bluetooth, and then the library is the only source.
pub fn start(ui: &AppWindow, phone: Option<Bluetooth>) {
    let saved = prefs::load();
    let state = ui.global::<MusicState>();
    state.set_is_loop_enabled(saved.looping);
    state.set_is_shuffle_enabled(saved.shuffle);
    let player = match Player::new() {
        Ok(p) => Arc::new(p),
        Err(e) => return eprintln!("music: no audio output: {e}"),
    };
    player.pause();
    let controls = Arc::new(Controls {
        phone,
        looping: saved.looping.into(),
        shuffle: saved.shuffle.into(),
        ..Default::default()
    });

    let (p, c, w) = (player.clone(), controls.clone(), ui.as_weak());
    state.on_set_source(move |name| {
        let Ok(source) = name.parse::<Source>() else {
            return eprintln!("music: no source {name}");
        };
        let on = source == Source::Bluetooth;
        let ui = w.unwrap();
        let state = ui.global::<MusicState>();
        // one source plays at a time: the library pauses; on the library, the poll blocks the phones and
        // pairing stops, so no new one gets in either
        p.pause();
        if let Some(b) = &c.phone {
            if !on {
                b.discoverable(false);
            }
            // only with a choice: a run without BlueZ keeps Bluetooth for the next
            prefs::update(|p| p.source = source);
        }
        *c.source.lock().unwrap() = source;
        state.set_source(name);
        state.set_is_playing(false);
    });

    let (p, c, w) = (player.clone(), controls.clone(), ui.as_weak());
    state.on_play_pause(move || {
        if let Some(b) = c.active_phone() {
            // the phone's status comes back through the poll
            let playing = w.unwrap().global::<MusicState>().get_is_playing();
            return b.press(if playing { "Pause" } else { "Play" });
        }
        let playing = p.is_paused();
        if playing {
            p.play();
        } else {
            p.pause();
        }
        w.unwrap().global::<MusicState>().set_is_playing(playing);
    });
    let (c, w) = (controls.clone(), ui.as_weak());
    state.on_toggle_loop(move || {
        let on = !c.looping.fetch_xor(true, Ordering::Relaxed);
        w.unwrap().global::<MusicState>().set_is_loop_enabled(on);
        prefs::update(|p| p.looping = on);
    });
    let (c, w) = (controls.clone(), ui.as_weak());
    state.on_toggle_shuffle(move || {
        let on = !c.shuffle.fetch_xor(true, Ordering::Relaxed);
        w.unwrap().global::<MusicState>().set_is_shuffle_enabled(on);
        prefs::update(|p| p.shuffle = on);
    });
    let (p, c) = (player.clone(), controls.clone());
    state.on_next_track(move || {
        if let Some(b) = c.active_phone() {
            return b.press("Next");
        }
        c.skip.store(NEXT, Ordering::Relaxed);
        p.skip_one();
    });
    let (p, c) = (player.clone(), controls.clone());
    state.on_previous_track(move || {
        if let Some(b) = c.active_phone() {
            return b.press("Previous");
        }
        // like a CD player: the first press goes back to the start of the song
        if p.get_pos() > Duration::from_secs(3) {
            seek(&p, Duration::ZERO);
        } else {
            c.skip.store(PREVIOUS, Ordering::Relaxed);
            p.skip_one();
        }
    });
    let (p, c) = (player.clone(), controls.clone());
    state.on_set_progress(move |progress| {
        // shortcut: BlueZ can't seek the phone (AVRCP only fast-forwards), so the bar does nothing on Bluetooth
        if c.active_phone().is_some() {
            return;
        }
        let duration = Duration::from_millis(c.duration_ms.load(Ordering::Relaxed));
        seek(&p, duration.mul_f32(progress.clamp(0.0, 1.0)));
    });

    let library = ui.global::<LibraryState>();
    library.on_list(|artist, album| {
        let songs = album != "";
        let names: Vec<SharedString> = music::list(&folder(&artist, &album))
            .iter()
            .filter_map(|p| if songs { p.file_stem() } else { p.file_name() })
            .map(|n| n.to_string_lossy().as_ref().into())
            .collect();
        ModelRc::new(VecModel::from(names))
    });
    let (p, c) = (player.clone(), controls.clone());
    library.on_play(move |artist, album, song| {
        let folder = folder(&artist, &album);
        let song = usize::try_from(song)
            .ok()
            .and_then(|i| music::list(&folder).into_iter().nth(i));
        // the playback loop starts over from the prefs, like at startup; a new shuffled order every pick
        prefs::update(|p| {
            p.folder = Some(folder);
            p.song = song;
            p.shuffle_seed = fastrand::u32(..);
        });
        c.pick.store(true, Ordering::Relaxed);
        p.play();
    });

    spectrum(ui, Monitor::new());

    // back on the source of the last run; without BlueZ this run, the library is the only one
    let source = if controls.phone.is_some() {
        saved.source
    } else {
        Source::Local
    };
    state.invoke_set_source(<&str>::from(source).into());

    if let Some(phone) = controls.phone.clone() {
        let (c, w) = (controls.clone(), ui.as_weak());
        thread::spawn(move || show_phone(&phone, &w, &c));
    }
    let w = ui.as_weak();
    thread::spawn(move || play_library(&player, &w, &controls));
}

const NEXT: u8 = 1;
const PREVIOUS: u8 = 2;

/// What the buttons tell the playback loop.
#[derive(Default)]
struct Controls {
    /// NEXT or PREVIOUS when the song was skipped, 0 when it ended by itself
    skip: AtomicU8,
    /// length of the song that's playing, for seeking
    duration_ms: AtomicU64,
    /// what plays: set by the source switch, read by the playback threads
    source: Mutex<Source>,
    /// the loop and shuffle toggles, for the playback thread
    looping: AtomicBool,
    shuffle: AtomicBool,
    phone: Option<Bluetooth>,
    /// something was picked in the library: the playback loop starts over from the prefs
    pick: AtomicBool,
}

impl Controls {
    fn source(&self) -> Source {
        *self.source.lock().unwrap()
    }

    /// The phone, while it's the source.
    fn active_phone(&self) -> Option<&Bluetooth> {
        self.phone
            .as_ref()
            .filter(|_| self.source() == Source::Bluetooth)
    }
}

fn seek(player: &Player, pos: Duration) {
    // a seek with nothing playing would wait and apply to the next song
    if !player.empty()
        && let Err(e) = player.try_seek(pos)
    {
        eprintln!("music: seek failed: {e}");
    }
}

/// Plays the library, starting over from the prefs at every pick on the library page.
fn play_library(player: &Player, ui: &Weak<AppWindow>, controls: &Controls) {
    loop {
        play_saved(player, ui, controls);
        // nothing plays, or a pick ended it: wait for one
        while !controls.pick.swap(false, Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(250));
        }
    }
}

/// Plays the folder in the prefs from its song on, over and over, keeping the now-playing info up to date.
/// When a song ends, loop plays it again and shuffle follows the shuffled order; next and previous skip loop.
/// Returns at a pick, or when nothing plays.
fn play_saved(player: &Player, ui: &Weak<AppWindow>, controls: &Controls) {
    let saved = prefs::load();
    let songs = songs_in(saved.folder.as_deref());
    // songs played before this one, for previous
    let mut history = Vec::new();
    let mut seed = saved.shuffle_seed;
    // a song that's gone starts the folder over
    let mut next = songs
        .iter()
        .position(|p| Some(p) == saved.song.as_ref())
        .unwrap_or(0);
    // songs in a row that failed to load; all of them failing stops playback instead of spinning.
    // Twice the songs, because a reshuffle can bring up the same bad files again
    let mut failed = 0;
    while let Some(path) = songs.get(next).cloned()
        && failed < 2 * songs.len()
    {
        let current = next;
        // tags first: a song without them shouldn't be left playing while the next one queues
        let loaded = music::track(&path).filter(|_| player.append_file(&path).is_ok());
        let Some(track) = loaded else {
            // songs that fail to load just move on
            failed += 1;
            next = following(
                current,
                songs.len(),
                controls.shuffle.load(Ordering::Relaxed),
                &mut seed,
            );
            continue;
        };
        failed = 0;
        prefs::update(|p| {
            p.song = Some(path.clone());
            p.shuffle_seed = seed;
        });
        let duration = track.duration.as_secs();
        controls
            .duration_ms
            .store(track.duration.as_millis() as u64, Ordering::Relaxed);
        controls.skip.store(0, Ordering::Relaxed);
        while !player.empty() {
            if controls.pick.load(Ordering::Relaxed) {
                player.skip_one();
                return;
            }
            // every time, so switching back from the phone shows the song again
            if controls.source() == Source::Local {
                let now = Playing {
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    duration,
                    position: player.get_pos().as_secs(),
                    playing: !player.is_paused(),
                };
                show(ui, Source::Local, now);
            }
            // also the most silence between two songs
            thread::sleep(Duration::from_millis(250));
        }
        let skip = controls.skip.load(Ordering::Relaxed);
        if skip == PREVIOUS {
            // nothing before the first song: play it again
            next = history.pop().unwrap_or(current);
            continue;
        }
        history.push(current);
        next = if skip != NEXT && controls.looping.load(Ordering::Relaxed) {
            current
        } else {
            following(
                current,
                songs.len(),
                controls.shuffle.load(Ordering::Relaxed),
                &mut seed,
            )
        };
    }
}

/// The library folder of an artist, or of one of its albums; no artist is the whole library.
fn folder(artist: &str, album: &str) -> PathBuf {
    Path::new(music::LIBRARY).join(artist).join(album)
}

/// The library's songs in `folder`, scanned now so music added since shows up; the whole library when
/// it's none or has none.
fn songs_in(folder: Option<&Path>) -> Vec<PathBuf> {
    let all = music::scan(music::LIBRARY);
    let Some(folder) = folder else { return all };
    let picked: Vec<_> = all
        .iter()
        .filter(|s| s.starts_with(folder))
        .cloned()
        .collect();
    if picked.is_empty() { all } else { picked }
}

/// Runs while there's Bluetooth: see [`Bluetooth::poll`]. While the phone is the source, shows what it plays.
fn show_phone(phone: &Bluetooth, ui: &Weak<AppWindow>, controls: &Controls) {
    loop {
        let on = controls.source() == Source::Bluetooth;
        let playing = phone.poll(on);
        if on {
            let now = playing.unwrap_or_else(|| Playing {
                title: "No phone connected".into(),
                artist: "Pick one in the library".into(),
                ..Default::default()
            });
            show(ui, Source::Bluetooth, now);
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Now-playing info from `source`; dropped if the source was switched meanwhile.
fn show(ui: &Weak<AppWindow>, source: Source, now: Playing) {
    let progress = if now.duration > 0 {
        (now.position as f32 / now.duration as f32).min(1.0)
    } else {
        0.0
    };
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let state = ui.global::<MusicState>();
        if state.get_source() != <&str>::from(source) {
            return;
        }
        state.set_track_title(now.title.into());
        state.set_artist_name(now.artist.into());
        state.set_album_name(now.album.into());
        state.set_current_time(format_time(now.position).into());
        state.set_total_time(format_time(now.duration).into());
        state.set_progress(progress);
        state.set_is_playing(now.playing);
    });
}

/// The song after `current`. Shuffled, every song comes up once before `seed` changes to a new order.
fn following(current: usize, len: usize, shuffle: bool, seed: &mut u32) -> usize {
    if !shuffle || len < 2 {
        return (current + 1) % len;
    }
    let shuffled = |seed: u32| {
        let mut order: Vec<usize> = (0..len).collect();
        fastrand::Rng::with_seed(seed.into()).shuffle(&mut order);
        order
    };
    if let Some(next) = shuffled(*seed)
        .into_iter()
        .skip_while(|&s| s != current)
        .nth(1)
    {
        return next;
    }
    loop {
        *seed = fastrand::u32(..);
        let first = shuffled(*seed)[0];
        // not the song that just ended
        if first != current {
            return first;
        }
    }
}

/// Drives the analyzer bars from what the speakers play, whatever plays it (`monitor`, none without
/// PipeWire). Bars jump up and fall back smoothly, like a real one.
fn spectrum(ui: &AppWindow, monitor: Option<Monitor>) {
    let state = ui.global::<MusicState>();
    let bands = Rc::new(VecModel::from(vec![0.0; music::BANDS]));
    state.set_spectrum(bands.clone().into());
    // the monitor goes along with its analyzer: dropping it stops the recording
    let mut live = monitor.map(|m| (m.spectrum(), m));
    state.on_spectrum_tick(move || {
        let now = live
            .as_mut()
            .map_or([0.0; music::BANDS], |(s, _)| s.bands());
        for (i, target) in now.into_iter().enumerate() {
            let old = bands.row_data(i).unwrap_or_default();
            let level = target.max(old - 0.07);
            if level != old {
                bands.set_row_data(i, level);
            }
        }
    });
}
