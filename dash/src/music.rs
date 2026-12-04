//! Connects the music crate to the music page: playback controls and now-playing info.
use crate::{AppWindow, prefs};
use music::{Player, format_time};
use slint::{ComponentHandle, Model, VecModel, Weak};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub fn start(ui: &AppWindow) {
    let saved = prefs::load();
    ui.set_is_loop_enabled(saved.looping);
    ui.set_is_shuffle_enabled(saved.shuffle);
    let player = match Player::new() {
        Ok(p) => Arc::new(p),
        Err(e) => return eprintln!("music: no audio output: {e}"),
    };
    player.pause();

    let (p, w) = (player.clone(), ui.as_weak());
    ui.on_play_pause(move || {
        let playing = p.is_paused();
        if playing {
            p.play();
        } else {
            p.pause();
        }
        w.unwrap().set_is_playing(playing);
    });
    let w = ui.as_weak();
    ui.on_toggle_loop(move || {
        let ui = w.unwrap();
        let on = !ui.get_is_loop_enabled();
        ui.set_is_loop_enabled(on);
        prefs::update(|p| p.looping = on);
    });
    let w = ui.as_weak();
    ui.on_toggle_shuffle(move || {
        let ui = w.unwrap();
        let on = !ui.get_is_shuffle_enabled();
        ui.set_is_shuffle_enabled(on);
        prefs::update(|p| p.shuffle = on);
    });
    let controls = Arc::new(Controls::default());
    let (p, c) = (player.clone(), controls.clone());
    ui.on_next_track(move || {
        c.skip.store(NEXT, Ordering::Relaxed);
        p.skip_one();
    });
    let (p, c) = (player.clone(), controls.clone());
    ui.on_previous_track(move || {
        // like a CD player: the first press goes back to the start of the song
        if p.get_pos() > Duration::from_secs(3) {
            seek(&p, Duration::ZERO);
        } else {
            c.skip.store(PREVIOUS, Ordering::Relaxed);
            p.skip_one();
        }
    });
    let (p, c) = (player.clone(), controls.clone());
    ui.on_set_progress(move |progress| {
        let duration = Duration::from_millis(c.duration_ms.load(Ordering::Relaxed));
        seek(&p, duration.mul_f32(progress.clamp(0.0, 1.0)));
    });

    spectrum(ui, player.clone());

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
}

fn seek(player: &Player, pos: Duration) {
    // a seek with nothing playing would wait and apply to the next song
    if !player.empty()
        && let Err(e) = player.try_seek(pos)
    {
        eprintln!("music: seek failed: {e}");
    }
}

/// Plays the library in order, over and over, keeping the now-playing info up to date. When a song ends, loop
/// plays it again and shuffle picks a random one; next and previous skip loop.
fn play_library(player: &Player, ui: &Weak<AppWindow>, controls: &Controls) {
    let songs = music::scan(music::LIBRARY);
    // songs played before this one, for previous
    let mut history = Vec::new();
    // start with the song the last run was on; a song that's gone starts the library over
    let saved = prefs::load().song;
    let mut next = songs
        .iter()
        .position(|p| Some(p) == saved.as_ref())
        .unwrap_or(0);
    // songs in a row that failed to load; all of them failing ends playback instead of spinning
    let mut failed = 0;
    while let Some(path) = songs.get(next).cloned()
        && failed < songs.len()
    {
        let current = next;
        // songs that fail to load just move on
        next = (current + 1) % songs.len();
        // tags first: a song without them shouldn't be left playing while the next one queues
        let Some(track) = music::track(&path) else {
            failed += 1;
            continue;
        };
        if player.append_file(&path).is_err() {
            failed += 1;
            continue;
        }
        failed = 0;
        prefs::update(|p| p.song = Some(path.clone()));
        let duration = track.duration.as_secs();
        controls
            .duration_ms
            .store(track.duration.as_millis() as u64, Ordering::Relaxed);
        controls.skip.store(0, Ordering::Relaxed);
        let _ = ui.upgrade_in_event_loop(move |ui| {
            ui.set_track_title(track.title.into());
            ui.set_artist_name(track.artist.into());
            ui.set_album_name(track.album.into());
            ui.set_total_time(format_time(duration).into());
        });
        while !player.empty() {
            let secs = player.get_pos().as_secs();
            let progress = if duration > 0 {
                secs as f32 / duration as f32
            } else {
                0.0
            };
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.set_current_time(format_time(secs).into());
                ui.set_progress(progress);
            });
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
        // the toggles live in the UI, read them on its thread
        let (tx, rx) = mpsc::channel();
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let _ = tx.send((ui.get_is_loop_enabled(), ui.get_is_shuffle_enabled()));
        });
        let (looping, shuffle) = rx.recv().unwrap_or_default();
        if skip != NEXT && looping {
            next = current;
        } else if shuffle && songs.len() > 1 {
            // any song but this one
            next = (current + 1 + fastrand::usize(..songs.len() - 1)) % songs.len();
        }
    }
}

/// Drives the analyzer bars from what's playing. Bars jump up and fall back smoothly, like a real one.
fn spectrum(ui: &AppWindow, player: Arc<Player>) {
    let bands = Rc::new(VecModel::from(vec![0.0; music::BANDS]));
    ui.set_spectrum(bands.clone().into());
    let mut spectrum = player.spectrum();
    ui.on_spectrum_tick(move || {
        // paused, the analyzer still holds the last moment played
        let now = if player.is_paused() {
            [0.0; music::BANDS]
        } else {
            spectrum.bands()
        };
        for (i, target) in now.into_iter().enumerate() {
            let old = bands.row_data(i).unwrap_or_default();
            let level = target.max(old - 0.07);
            if level != old {
                bands.set_row_data(i, level);
            }
        }
    });
}
