//! What the speakers are playing, whatever plays it (a Bluetooth phone), for the analyzer.
use crate::spectrum::{Recent, Spectrum};
use futures::executor::block_on;
use pulseaudio::protocol::stream::{BufferAttr, StreamFlags};
use pulseaudio::protocol::{ChannelMap, RecordStreamParams, SampleFormat, SampleSpec};
use pulseaudio::{Client, RecordStream};
use std::sync::{Arc, Mutex};

const RATE: u32 = 48000;

/// Records the default output's monitor while on.
pub struct Monitor {
    stream: RecordStream,
    recent: Arc<Mutex<Recent>>,
}

impl Monitor {
    /// Starts off.
    pub fn new() -> Option<Self> {
        let recent = Arc::<Mutex<Recent>>::default();
        let r = recent.clone();
        // bytes of a float cut off at the end of the last read
        let mut pcm = Vec::new();
        let sink = move |data: &[u8]| {
            pcm.extend_from_slice(data);
            let whole = pcm.len() / 4 * 4;
            let samples = pcm[..whole]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b));
            r.lock().unwrap().push(samples, RATE);
            pcm.drain(..whole);
        };
        let params = RecordStreamParams {
            sample_spec: SampleSpec {
                format: SampleFormat::Float32Le,
                channels: 1,
                sample_rate: RATE,
            },
            channel_map: ChannelMap::mono(),
            source_name: Some(c"@DEFAULT_MONITOR@".into()),
            // PipeWire's default fragment is 2s, far too late for bars that follow the music
            buffer_attr: BufferAttr {
                fragment_size: 4096,
                ..Default::default()
            },
            flags: StreamFlags {
                start_corked: true,
                adjust_latency: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let client = Client::from_env(c"nowa-analyzer")
            .map_err(|e| eprintln!("monitor: {e}"))
            .ok()?;
        let stream = block_on(client.create_record_stream(params, sink))
            .map_err(|e| eprintln!("monitor: {e}"))
            .ok()?;
        Some(Self { stream, recent })
    }

    pub fn set(&self, on: bool) {
        let done = if on {
            block_on(self.stream.uncork())
        } else {
            block_on(self.stream.cork())
        };
        if let Err(e) = done {
            eprintln!("monitor: {e}");
        }
        self.recent.lock().unwrap().clear();
    }

    /// Analyzer of what's recorded.
    pub fn spectrum(&self) -> Spectrum {
        Spectrum::new(self.recent.clone())
    }
}
