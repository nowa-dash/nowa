//! Plays songs through the default audio output.
use crate::spectrum::{Recent, Spectrum, Tap};
use rodio::{Decoder, DeviceSinkBuilder};
use std::fs::File;
use std::io::BufReader;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// rodio's player (play, pause, queue, position, seek, ...) that also feeds a [`Spectrum`].
pub struct Player {
    player: rodio::Player,
    recent: Arc<Mutex<Recent>>,
}

impl Player {
    pub fn new() -> Result<Self, rodio::DeviceSinkError> {
        // shortcut: the output stream is leaked, fine for the one player that lives as long as the app;
        // keep it in Player if players ever come and go
        let sink = Box::leak(Box::new(DeviceSinkBuilder::open_default_sink()?));
        Ok(Self {
            player: rodio::Player::connect_new(sink.mixer()),
            recent: Default::default(),
        })
    }

    /// Queues a song after the ones already queued.
    pub fn append_file(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut decoder = Decoder::builder()
            .with_data(BufReader::new(file))
            .with_byte_len(len)
            .with_seekable(true);
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            decoder = decoder.with_hint(ext);
        }
        self.player
            .append(Tap::new(decoder.build()?, self.recent.clone()));
        Ok(())
    }

    /// Skips the song that's playing, if any.
    // rodio's skip_one counts the queue down even when it's empty, wrapping the count so empty() never turns true again.
    // shortcut: a song ending by itself between the check and the skip still wraps it, remove this when rodio fixes it
    pub fn skip_one(&self) {
        if !self.player.empty() {
            self.player.skip_one();
        }
    }

    /// Analyzer of what this player is playing.
    pub fn spectrum(&self) -> Spectrum {
        Spectrum::new(self.recent.clone())
    }
}

impl Deref for Player {
    type Target = rodio::Player;

    fn deref(&self) -> &rodio::Player {
        &self.player
    }
}
