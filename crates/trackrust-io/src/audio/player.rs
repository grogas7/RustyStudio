//! Chooses the device and source for a [`PlaybackEngine`] and switches between them.

use std::path::Path;
use std::time::Duration;

use trackrust_core::message::{BackendKind, DeviceInfo, RtCommand, SourceInfo, TelemetryWriter};

use super::backend::open_backend;
use super::{AudioBackend, AudioCallback, AudioError, PlaybackEngine, Source};

type OpenBackend = dyn Fn(BackendKind) -> Result<Box<dyn AudioBackend>, AudioError>;

/// A playback engine together with its current backend and source.
pub struct Player {
    engine: PlaybackEngine,
    /// `None` until a device has been opened.
    backend: Option<BackendKind>,
    source: Source,
    open_backend: Box<OpenBackend>,
}

impl Player {
    /// Creates a player without a device. See [`open`](Self::open).
    pub fn new(telemetry: TelemetryWriter) -> Self {
        Self::with_backends(telemetry, Box::new(open_backend))
    }

    fn with_backends(telemetry: TelemetryWriter, open_backend: Box<OpenBackend>) -> Self {
        Self {
            engine: PlaybackEngine::new(Box::new(NoDevice), Vec::new(), telemetry),
            backend: None,
            source: Source::TestTone,
            open_backend,
        }
    }

    /// Opens `source`, paused, on the best backend that can play it: ASIO if this build
    /// has it, then WASAPI. Calls `on_fallback` for each backend that is passed over.
    pub fn open(
        &mut self,
        source: Source,
        mut on_fallback: impl FnMut(BackendKind, &AudioError),
    ) -> Result<(), AudioError> {
        let mut backends = BackendKind::ALL.iter().rev().peekable();
        while let Some(backend) = backends.next() {
            match self.switch(*backend, source.clone(), false) {
                Err(error) if backends.peek().is_some() => on_fallback(*backend, &error),
                result => return result,
            }
        }
        Err(AudioError::DeviceNotFound)
    }

    /// Loads a WAV file, paused at its start. Falls back to WASAPI if the current
    /// backend runs at another sample rate, calling `on_fallback`.
    pub fn load(
        &mut self,
        path: &Path,
        on_fallback: impl FnOnce(BackendKind, &AudioError),
    ) -> Result<(), AudioError> {
        let backend = self.backend.ok_or(AudioError::DeviceNotFound)?;
        let source = Source::load(path)?;
        let sample_rate = self.engine.device_info().sample_rate;
        match source.samples_at(sample_rate) {
            Ok(samples) => {
                self.engine.set_source(samples)?;
                self.source = source;
                Ok(())
            }
            Err(error) if backend != BackendKind::Wasapi => {
                self.switch(BackendKind::Wasapi, source, false)?;
                on_fallback(backend, &error);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Moves playback to another backend, continuing where it was.
    pub fn set_backend(&mut self, backend: BackendKind) -> Result<(), AudioError> {
        if self.backend == Some(backend) {
            return Ok(());
        }
        self.switch(backend, self.source.clone(), true)
    }

    pub fn engine(&self) -> &PlaybackEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut PlaybackEngine {
        &mut self.engine
    }

    /// The backend in use, or `None` if no device could be opened.
    pub fn backend(&self) -> Option<BackendKind> {
        self.backend
    }

    pub fn source_info(&self) -> SourceInfo {
        self.source.info(self.engine.source())
    }

    /// Reopens the stream with another backend, source or both. `resume` keeps the
    /// position and play state, otherwise playback is paused at the start. On failure
    /// the previous stream is restored.
    fn switch(
        &mut self,
        backend: BackendKind,
        source: Source,
        resume: bool,
    ) -> Result<(), AudioError> {
        // Close the old stream first: the new device may be the same hardware, and
        // only one ASIO driver can be loaded at a time.
        let old_rate = self.engine.device_info().sample_rate;
        let _ = self.engine.stop();
        let old_position = self.engine.position();
        let old_playing = self.engine.is_playing();

        let opened = (self.open_backend)(backend).and_then(|device| {
            let sample_rate = device.device_info().sample_rate;
            Ok((device, source.samples_at(sample_rate)?, sample_rate))
        });
        let error = match opened {
            Ok((device, samples, sample_rate)) => {
                let (position, playing) = if resume {
                    let position = rescale(old_position, old_rate, sample_rate);
                    (position.min(samples.len()), old_playing)
                } else {
                    (0, false)
                };
                let (old_device, old_samples) =
                    self.engine.replace(device, samples, position, playing);
                match self.engine.start() {
                    Ok(()) => {
                        self.backend = Some(backend);
                        self.source = source;
                        return Ok(());
                    }
                    Err(error) => {
                        self.engine
                            .replace(old_device, old_samples, old_position, old_playing);
                        error
                    }
                }
            }
            Err(error) => error,
        };

        if self.backend.is_some() && self.engine.start().is_err() {
            // The old device is gone too.
            self.engine.send(RtCommand::Pause)?;
        }
        Err(error)
    }
}

/// Converts a position between sample rates.
fn rescale(position: usize, from: u32, to: u32) -> usize {
    if from == to || from == 0 {
        return position;
    }
    (position as f64 * f64::from(to) / f64::from(from)) as usize
}

/// Stands in until a real device has been opened.
struct NoDevice;

impl AudioBackend for NoDevice {
    fn start(&mut self, _: AudioCallback) -> Result<(), AudioError> {
        Err(AudioError::DeviceNotFound)
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        Ok(())
    }

    fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
        Err(AudioError::DeviceNotFound)
    }

    fn reported_latency(&self) -> Duration {
        Duration::ZERO
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            name: "no device".into(),
            sample_rate: 0,
            channels: 0,
            buffer_size: 0,
            backend_name: "none".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use trackrust_core::message::{TelemetryReader, telemetry_channel};

    /// The audio callback of whichever [`FakeDevice`] is running.
    type Running = Arc<Mutex<Option<AudioCallback>>>;

    /// Runs at the sample rate given to [`player`], or fails to start if that is 1.
    struct FakeDevice {
        sample_rate: u32,
        running: Running,
    }

    impl AudioBackend for FakeDevice {
        fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
            if self.sample_rate == 1 {
                return Err(AudioError::StreamError("busy".into()));
            }
            *self.running.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            *self.running.lock().unwrap() = None;
            Ok(())
        }
        fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
            Ok(())
        }
        fn reported_latency(&self) -> Duration {
            Duration::ZERO
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "fake".into(),
                sample_rate: self.sample_rate,
                channels: 1,
                buffer_size: 100,
                backend_name: "test".into(),
            }
        }
    }

    /// A player whose devices run at `rates`, one after the other.
    fn player(rates: &'static [u32]) -> (Player, Running, TelemetryReader) {
        let running = Running::default();
        let devices = Arc::clone(&running);
        let rates = Mutex::new(rates.iter());
        let open = move |_| -> Result<Box<dyn AudioBackend>, AudioError> {
            let next = rates.lock().unwrap().next();
            Ok(Box::new(FakeDevice {
                sample_rate: *next.ok_or(AudioError::DeviceNotFound)?,
                running: Arc::clone(&devices),
            }))
        };
        let (writer, reader) = telemetry_channel();
        let mut player = Player::with_backends(writer, Box::new(open));
        player
            .switch(BackendKind::Wasapi, Source::TestTone, false)
            .unwrap();
        (player, running, reader)
    }

    fn run_callback(running: &Running) {
        running.lock().unwrap().as_mut().expect("running")(&mut [0.0; 100]);
    }

    #[test]
    fn switching_backend_continues_at_the_same_time() {
        let (mut player, running, mut telemetry) = player(&[8_000, 16_000]);
        player.engine_mut().send(RtCommand::Play).unwrap();
        run_callback(&running);
        assert_eq!(telemetry.read().position, 100);

        let source = player.source.clone();
        player.switch(BackendKind::Wasapi, source, true).unwrap();
        run_callback(&running);
        let now = *telemetry.read();
        assert_eq!((now.position, now.playing), (300, true));
        assert_eq!(now.sample_rate, 16_000);
        assert_eq!(player.source_info().frames, 32_000);
    }

    #[test]
    fn failed_switches_restore_the_previous_stream() {
        // The second device cannot start, and there is no third.
        let (mut player, running, mut telemetry) = player(&[8_000, 1]);
        player.engine_mut().send(RtCommand::Play).unwrap();
        for _ in 0..2 {
            let source = player.source.clone();
            assert!(player.switch(BackendKind::Wasapi, source, true).is_err());
        }
        run_callback(&running);
        let now = *telemetry.read();
        assert_eq!((now.position, now.playing), (100, true));
        assert_eq!(now.sample_rate, 8_000);
    }

    #[test]
    fn loading_a_file_keeps_the_device_and_pauses_at_the_start() {
        let path = std::env::temp_dir().join(format!("trackrust-{}-load.wav", std::process::id()));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        writer.write_sample(16_384_i16).unwrap();
        writer.finalize().unwrap();

        // Opening a second device would fail.
        let (mut player, running, mut telemetry) = player(&[8_000]);
        player.engine_mut().send(RtCommand::Play).unwrap();
        run_callback(&running);
        let result = player.load(&path, |_, _| panic!("no fallback needed"));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(result, Ok(()));

        run_callback(&running);
        let now = *telemetry.read();
        assert_eq!((now.position, now.playing), (0, false));
        assert_eq!(player.source_info().peaks, [0.5]);

        // A bad file changes nothing.
        assert!(player.load(Path::new("missing.wav"), |_, _| {}).is_err());
        assert_eq!(player.source_info().peaks, [0.5]);
    }

    #[test]
    fn without_a_device_playing_is_an_error() {
        let (writer, mut reader) = telemetry_channel();
        let mut player =
            Player::with_backends(writer, Box::new(|_| Err(AudioError::DeviceNotFound)));
        let result = player.open(Source::TestTone, |_, _| {});
        assert_eq!(result, Err(AudioError::DeviceNotFound));
        assert!(player.engine_mut().send(RtCommand::Play).is_err());
        assert!(!reader.read().playing);
    }
}
