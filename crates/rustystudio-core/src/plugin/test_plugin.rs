//! A small CLAP gain plugin that is compiled into tests, so that they need neither an
//! installed plugin nor a file.
//!
//! It multiplies its input by the gain parameter and halves every channel but the first,
//! which makes mistakes in the channel order visible.
//!
//! With two channels, it can save its state, which consists of the gain. It refuses if it has to
//! process audio at the same time, as a stand-in for the plugins that crash. With any other
//! number of channels, it cannot save its state, like some real plugins. It is the same with its
//! latency, which it only makes up.
//!
//! There is an instrument as well, see [`instrument_slot`]. While a key is down, it plays its velocity
//! as a constant level, times the parameter, and half of that on the right side. So it is easy to
//! tell from every single frame which notes there are.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, PluginAudioPorts, PluginAudioPortsImpl,
};
use clack_extensions::latency::{HostLatency, PluginLatency, PluginLatencyImpl};
use clack_extensions::note_ports::{
    NoteDialect, NotePortInfo, NotePortInfoWriter, PluginNotePorts, PluginNotePortsImpl,
};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_extensions::state::{PluginState, PluginStateImpl};
use clack_host::entry::PluginEntry;
use clack_plugin::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};

use super::clap::ClapSlot;
use super::discovery::descriptors;
use super::{PluginProcessor, PluginSlot};

pub const GAIN_ID: u32 = 7;
/// A parameter that is read-only for the user.
pub const PLUGIN_ONLY_ID: u32 = 8;

/// The entry of a test plugin with `CHANNELS` input and output channels.
pub fn entry<const CHANNELS: u32>() -> PluginEntry {
    PluginEntry::load_from_clack::<SinglePluginEntry<TestGain<CHANNELS>>>(c"test")
        .expect("the test plugin loads")
}

pub fn descriptor<const CHANNELS: u32>() -> super::PluginDescriptor {
    descriptors(&entry::<CHANNELS>(), Path::new("test")).remove(0)
}

/// A loaded test plugin.
pub fn slot<const CHANNELS: u32>(
    sample_rate: u32,
    max_block_size: usize,
) -> (PluginSlot, Box<PluginProcessor>) {
    ClapSlot::from_entry(
        &entry::<CHANNELS>(),
        &descriptor::<CHANNELS>(),
        sample_rate,
        max_block_size,
    )
    .map(PluginSlot::from_clap)
    .expect("the test plugin starts")
}

/// The entry of the test instrument.
pub fn instrument_entry() -> PluginEntry {
    instrument_entry_for::<false>()
}

/// With `MIDI`, it only understands notes that come as MIDI messages.
fn instrument_entry_for<const MIDI: bool>() -> PluginEntry {
    PluginEntry::load_from_clack::<SinglePluginEntry<TestInstrument<MIDI>>>(c"test")
        .expect("the test instrument loads")
}

pub fn instrument_descriptor() -> super::PluginDescriptor {
    descriptors(&instrument_entry(), Path::new("test")).remove(0)
}

/// A loaded test instrument.
pub fn instrument_slot(
    sample_rate: u32,
    max_block_size: usize,
) -> (PluginSlot, Box<PluginProcessor>) {
    instrument_slot_for::<false>(sample_rate, max_block_size)
}

pub(super) fn instrument_slot_for<const MIDI: bool>(
    sample_rate: u32,
    max_block_size: usize,
) -> (PluginSlot, Box<PluginProcessor>) {
    let entry = instrument_entry_for::<MIDI>();
    let descriptor = descriptors(&entry, Path::new("test")).remove(0);
    ClapSlot::from_entry(&entry, &descriptor, sample_rate, max_block_size)
        .map(PluginSlot::from_clap)
        .expect("the test instrument starts")
}

/// The parameters of the instrument, in its own order, which is not that of their IDs.
pub const TONE_ID: u32 = 900;
pub const LEVEL_ID: u32 = 20;

/// How long the plugin takes to save its state. Enough for many blocks in tests.
pub const SAVING_TIME: Duration = Duration::from_millis(5);

/// What the plugin says about its latency at a sample rate.
pub fn latency(sample_rate: u32) -> u32 {
    sample_rate / 1_000
}

struct TestGain<const CHANNELS: u32>;

struct Shared {
    /// The bits of an `f32`.
    gain: AtomicU32,
    /// How many blocks it has processed.
    blocks: AtomicU32,
    latency: AtomicU32,
}

impl Shared {
    fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    fn handle_events(&self, events: &InputEvents) {
        for event in events {
            if let Some(event) = event.as_event::<ParamValueEvent>()
                && event.param_id() == ClapId::from_raw(GAIN_ID)
            {
                let gain = event.value() as f32;
                self.gain.store(gain.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

impl PluginShared<'_> for Shared {}

struct MainThread<'a, const CHANNELS: u32> {
    host: HostMainThreadHandle<'a>,
    shared: &'a Shared,
}

impl<'a, const CHANNELS: u32> PluginMainThread<'a, Shared> for MainThread<'a, CHANNELS> {}

impl<const CHANNELS: u32> Plugin for TestGain<CHANNELS> {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared;
    type MainThread<'a> = MainThread<'a, CHANNELS>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _: Option<&Shared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginParams>();
        if CHANNELS == 2 {
            builder
                .register::<PluginState>()
                .register::<PluginLatency>();
        }
    }
}

impl<const CHANNELS: u32> DefaultPluginFactory for TestGain<CHANNELS> {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new(&format!("rustystudio.test.gain{CHANNELS}"), "Test Gain")
            .with_vendor("RustyStudio")
            .with_version("1.2.3")
    }

    fn new_shared(_: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        Ok(Shared {
            gain: AtomicU32::new(1.0_f32.to_bits()),
            blocks: AtomicU32::new(0),
            latency: AtomicU32::new(0),
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared,
    ) -> Result<MainThread<'a, CHANNELS>, PluginError> {
        Ok(MainThread { host, shared })
    }
}

struct Processor<'a> {
    shared: &'a Shared,
}

impl<'a, const CHANNELS: u32> PluginAudioProcessor<'a, Shared, MainThread<'a, CHANNELS>>
    for Processor<'a>
{
    fn activate(
        _: HostAudioProcessorHandle<'a>,
        main: &MainThread<'a, CHANNELS>,
        shared: &'a Shared,
        configuration: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let latency = latency(configuration.sample_rate as u32);
        shared.latency.store(latency, Ordering::Relaxed);
        if CHANNELS == 2
            && let Some(extension) = main.host.get_extension::<HostLatency>()
        {
            extension.changed(&main.host);
        }
        Ok(Self { shared })
    }

    fn process(
        &mut self,
        _: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.shared.blocks.fetch_add(1, Ordering::Relaxed);
        self.shared.handle_events(events.input);
        let gain = self.shared.gain();
        let mut ports = audio.port_pair(0).ok_or(PluginError::Message("no ports"))?;
        let channels = ports
            .channels()?
            .into_f32()
            .ok_or(PluginError::Message("not f32"))?;
        for (index, pair) in channels.into_iter().enumerate() {
            let gain = if index == 0 { gain } else { gain / 2.0 };
            if let ChannelPair::InputOutput(input, output) = pair {
                for (output, input) in output.iter_mut().zip(input) {
                    *output = input * gain;
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, _: &mut OutputEvents) {
        self.shared.handle_events(input);
    }
}

impl<const CHANNELS: u32> PluginStateImpl for MainThread<'_, CHANNELS> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        let blocks = || self.shared.blocks.load(Ordering::Relaxed);
        let before = blocks();
        std::thread::sleep(SAVING_TIME);
        if blocks() != before {
            return Err(PluginError::Message("disturbed while saving"));
        }
        output.write_all(&self.shared.gain().to_le_bytes())?;
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        let mut gain = [0; 4];
        input.read_exact(&mut gain)?;
        let gain = f32::from_le_bytes(gain);
        self.shared.gain.store(gain.to_bits(), Ordering::Relaxed);
        Ok(())
    }
}

impl<const CHANNELS: u32> PluginLatencyImpl for MainThread<'_, CHANNELS> {
    fn get(&self) -> u32 {
        self.shared.latency.load(Ordering::Relaxed)
    }
}

impl<const CHANNELS: u32> PluginAudioPortsImpl for MainThread<'_, CHANNELS> {
    fn count(&self, _: bool) -> u32 {
        1
    }

    fn get(&self, _: u32, _: bool, writer: &mut AudioPortInfoWriter) {
        writer.set(&AudioPortInfo {
            id: ClapId::new(0),
            name: b"main",
            channel_count: CHANNELS,
            flags: AudioPortFlags::IS_MAIN,
            port_type: None,
            in_place_pair: None,
        });
    }
}

impl<const CHANNELS: u32> PluginMainThreadParams for MainThread<'_, CHANNELS> {
    fn count(&self) -> u32 {
        2
    }

    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        let (id, name, flags) = match index {
            0 => (GAIN_ID, "Gain", ParamInfoFlags::IS_AUTOMATABLE),
            _ => (PLUGIN_ONLY_ID, "Meter", ParamInfoFlags::IS_READONLY),
        };
        writer.set(&ParamInfo {
            id: ClapId::new(id),
            flags,
            cookie: Default::default(),
            name: name.as_bytes(),
            module: b"",
            min_value: 0.0,
            max_value: 2.0,
            default_value: 1.0,
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        (id.get() == GAIN_ID).then(|| self.shared.gain().into())
    }

    fn value_to_text(
        &self,
        _: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        use std::fmt::Write;
        write!(writer, "{value}")
    }

    fn text_to_value(&self, _: ClapId, _: &std::ffi::CStr) -> Option<f64> {
        None
    }

    fn flush(&self, input: &InputEvents, _: &mut OutputEvents) {
        self.shared.handle_events(input);
    }
}

struct TestInstrument<const MIDI: bool>;

struct InstrumentShared {
    /// The bits of an `f32`, for each parameter.
    tone: AtomicU32,
    level: AtomicU32,
}

impl InstrumentShared {
    fn param(&self, id: ClapId) -> Option<&AtomicU32> {
        match id.get() {
            TONE_ID => Some(&self.tone),
            LEVEL_ID => Some(&self.level),
            _ => None,
        }
    }

    fn handle(&self, event: &UnknownEvent) {
        if let Some(event) = event.as_event::<ParamValueEvent>()
            && let Some(param) = event.param_id().and_then(|id| self.param(id))
        {
            param.store((event.value() as f32).to_bits(), Ordering::Relaxed);
        }
    }

    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

impl PluginShared<'_> for InstrumentShared {}

struct InstrumentMainThread<'a, const MIDI: bool> {
    shared: &'a InstrumentShared,
}

impl<'a, const MIDI: bool> PluginMainThread<'a, InstrumentShared>
    for InstrumentMainThread<'a, MIDI>
{
}

impl<const MIDI: bool> Plugin for TestInstrument<MIDI> {
    type AudioProcessor<'a> = InstrumentProcessor<'a>;
    type Shared<'a> = InstrumentShared;
    type MainThread<'a> = InstrumentMainThread<'a, MIDI>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _: Option<&InstrumentShared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>();
    }
}

impl<const MIDI: bool> DefaultPluginFactory for TestInstrument<MIDI> {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("rustystudio.test.instrument", "Test Instrument")
            .with_vendor("RustyStudio")
            .with_version("1.0")
            .with_features([c"instrument", c"synthesizer"])
    }

    fn new_shared(_: HostSharedHandle<'_>) -> Result<InstrumentShared, PluginError> {
        Ok(InstrumentShared {
            tone: AtomicU32::new(0.0_f32.to_bits()),
            level: AtomicU32::new(0.5_f32.to_bits()),
        })
    }

    fn new_main_thread<'a>(
        _: HostMainThreadHandle<'a>,
        shared: &'a InstrumentShared,
    ) -> Result<InstrumentMainThread<'a, MIDI>, PluginError> {
        Ok(InstrumentMainThread { shared })
    }
}

struct InstrumentProcessor<'a> {
    shared: &'a InstrumentShared,
    /// The velocity of each key that is down, or 0.
    keys: [f32; 128],
}

impl InstrumentProcessor<'_> {
    fn handle(&mut self, event: &UnknownEvent) {
        let mut set = |key: usize, velocity: f32| {
            if let Some(level) = self.keys.get_mut(key) {
                *level = velocity;
            }
        };
        if let Some(note) = event.as_event::<NoteOnEvent>() {
            let key = note.key().into_specific().map_or(128, usize::from);
            set(key, note.velocity() as f32);
        } else if let Some(note) = event.as_event::<NoteOffEvent>() {
            set(note.key().into_specific().map_or(128, usize::from), 0.0);
        } else if let Some(message) = event.as_event::<MidiEvent>() {
            match message.data() {
                [0x90, key, velocity] => set(key.into(), f32::from(velocity) / 127.0),
                [0x80, key, _] => set(key.into(), 0.0),
                _ => {}
            }
        }
        self.shared.handle(event);
    }
}

impl<'a, const MIDI: bool>
    PluginAudioProcessor<'a, InstrumentShared, InstrumentMainThread<'a, MIDI>>
    for InstrumentProcessor<'a>
{
    fn activate(
        _: HostAudioProcessorHandle<'a>,
        _: &InstrumentMainThread<'a, MIDI>,
        shared: &'a InstrumentShared,
        _: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        Ok(Self {
            shared,
            keys: [0.0; 128],
        })
    }

    fn process(
        &mut self,
        _: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        if audio.input_port_count() != 0 {
            return Err(PluginError::Message("nobody has asked for an input"));
        }
        let mut ports = audio.port_pair(0).ok_or(PluginError::Message("no ports"))?;
        let mut channels = ports
            .channels()?
            .into_f32()
            .ok_or(PluginError::Message("not f32"))?;
        let mut sides = channels.iter_mut().filter_map(|pair| match pair {
            ChannelPair::OutputOnly(output) => Some(output),
            _ => None,
        });
        let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
            return Err(PluginError::Message("not in stereo"));
        };
        let mut events = events.input.iter().peekable();
        for (frame, (left, right)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            while let Some(event) = events.next_if(|e| e.header().time() as usize <= frame) {
                self.handle(event);
            }
            let sum = self.keys.iter().sum::<f32>() * self.shared.level();
            (*left, *right) = (sum, sum / 2.0);
        }
        // There must not be any that are later than the block.
        match events.next() {
            Some(_) => Err(PluginError::Message("an event after the end")),
            None => Ok(ProcessStatus::Continue),
        }
    }
}

impl PluginAudioProcessorParams for InstrumentProcessor<'_> {
    fn flush(&mut self, input: &InputEvents, _: &mut OutputEvents) {
        for event in input {
            self.shared.handle(event);
        }
    }
}

impl<const MIDI: bool> PluginStateImpl for InstrumentMainThread<'_, MIDI> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        for param in [&self.shared.tone, &self.shared.level] {
            output.write_all(&param.load(Ordering::Relaxed).to_le_bytes())?;
        }
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        for param in [&self.shared.tone, &self.shared.level] {
            let mut bits = [0; 4];
            input.read_exact(&mut bits)?;
            param.store(u32::from_le_bytes(bits), Ordering::Relaxed);
        }
        Ok(())
    }
}

impl<const MIDI: bool> PluginAudioPortsImpl for InstrumentMainThread<'_, MIDI> {
    fn count(&self, is_input: bool) -> u32 {
        if is_input { 0 } else { 1 }
    }

    fn get(&self, _: u32, _: bool, writer: &mut AudioPortInfoWriter) {
        writer.set(&AudioPortInfo {
            id: ClapId::new(0),
            name: b"main",
            channel_count: 2,
            flags: AudioPortFlags::IS_MAIN,
            port_type: None,
            in_place_pair: None,
        });
    }
}

impl<const MIDI: bool> PluginNotePortsImpl for InstrumentMainThread<'_, MIDI> {
    fn count(&self, is_input: bool) -> u32 {
        if is_input { 1 } else { 0 }
    }

    fn get(&self, _: u32, _: bool, writer: &mut NotePortInfoWriter) {
        let dialect = if MIDI {
            NoteDialect::Midi
        } else {
            NoteDialect::Clap
        };
        writer.set(&NotePortInfo {
            id: ClapId::new(0),
            name: b"notes",
            supported_dialects: dialect.into(),
            preferred_dialect: Some(dialect),
        });
    }
}

impl<const MIDI: bool> PluginMainThreadParams for InstrumentMainThread<'_, MIDI> {
    fn count(&self) -> u32 {
        2
    }

    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        let (id, name, default_value) = match index {
            0 => (TONE_ID, "Tone", 0.0),
            _ => (LEVEL_ID, "Level", 0.5),
        };
        writer.set(&ParamInfo {
            id: ClapId::new(id),
            flags: ParamInfoFlags::IS_AUTOMATABLE,
            cookie: Default::default(),
            name: name.as_bytes(),
            module: b"",
            min_value: 0.0,
            max_value: 1.0,
            default_value,
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        let bits = self.shared.param(id)?.load(Ordering::Relaxed);
        Some(f32::from_bits(bits).into())
    }

    fn value_to_text(
        &self,
        _: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        use std::fmt::Write;
        write!(writer, "{value}")
    }

    fn text_to_value(&self, _: ClapId, _: &std::ffi::CStr) -> Option<f64> {
        None
    }

    fn flush(&self, input: &InputEvents, _: &mut OutputEvents) {
        for event in input {
            self.shared.handle(event);
        }
    }
}
