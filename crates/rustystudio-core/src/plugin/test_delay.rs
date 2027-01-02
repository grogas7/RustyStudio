//! A small CLAP plugin for tests that really delays its sound, and says by how much.
//!
//! Its output is its input from [`DELAY_ID`] samples ago, times the gain. A new delay only applies once the
//! plugin has been restarted, which it asks for, as CLAP wants it. The gain changes with the very sample
//! that an event is for, so the sound shows when it came. In addition, an [`EventLog`] has all events.
//!
//! [`TestLine`] and [`EventLog`] are for the VST3 test plugin as well.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, PluginAudioPorts, PluginAudioPortsImpl,
};
use clack_extensions::latency::{HostLatency, PluginLatency, PluginLatencyImpl};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_host::entry::PluginEntry;
use clack_plugin::events::event_types::ParamValueEvent;
use clack_plugin::prelude::*;

use super::clap::ClapSlot;
use super::discovery::descriptors;
use super::{PluginProcessor, PluginSlot};

pub const GAIN_ID: u32 = 7;
/// In samples.
pub const DELAY_ID: u32 = 30;
pub const MAX_DELAY: u32 = 1_000_000;

thread_local! {
    /// The delay of plugins that are created on this thread.
    static DELAY: Cell<u32> = const { Cell::new(0) };
    /// What the last plugin that was created on this thread gets.
    static LOG: RefCell<Arc<EventLog>> = RefCell::default();
}

pub fn entry() -> PluginEntry {
    PluginEntry::load_from_clack::<SinglePluginEntry<TestDelay>>(c"test")
        .expect("the test plugin loads")
}

pub fn descriptor() -> super::PluginDescriptor {
    descriptors(&entry(), Path::new("test")).remove(0)
}

/// A loaded plugin with a delay in samples.
pub fn slot(
    delay: u32,
    sample_rate: u32,
    max_block_size: usize,
) -> (PluginSlot, Box<PluginProcessor>) {
    DELAY.set(delay);
    ClapSlot::from_entry(&entry(), &descriptor(), sample_rate, max_block_size)
        .map(PluginSlot::from_clap)
        .expect("the test plugin starts")
}

/// What the test plugin gets that was created last on this thread.
pub fn last_log() -> Arc<EventLog> {
    LOG.with_borrow(Arc::clone)
}

pub(super) fn set_last_log(log: &Arc<EventLog>) {
    LOG.set(Arc::clone(log));
}

/// A new value for a parameter, as the plugin has received it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Received {
    /// Which of its blocks, beginning with 0.
    pub block: usize,
    /// The sample of the block.
    pub offset: usize,
    pub param_id: u32,
    pub value: f64,
}

/// Everything that a test plugin has received. The audio thread adds to it, without allocating.
pub struct EventLog {
    blocks: AtomicUsize,
    len: AtomicUsize,
    events: Vec<[AtomicU64; 4]>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self {
            blocks: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
            events: (0..10_000).map(|_| Default::default()).collect(),
        }
    }
}

impl EventLog {
    pub(super) fn add(&self, offset: usize, param_id: u32, value: f64) {
        let block = self.blocks.load(Ordering::Relaxed);
        if let Some(event) = self.events.get(self.len.fetch_add(1, Ordering::Relaxed)) {
            let fields = [
                block as u64,
                offset as u64,
                param_id.into(),
                value.to_bits(),
            ];
            for (to, from) in event.iter().zip(fields) {
                to.store(from, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn end_block(&self) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns everything since the last call, and counts the blocks from 0 again.
    pub fn take(&self) -> Vec<Received> {
        self.blocks.store(0, Ordering::Relaxed);
        let len = self.len.swap(0, Ordering::Relaxed);
        let events = self.events.iter().take(len).map(|event| {
            let [block, offset, param_id, value] =
                event.each_ref().map(|field| field.load(Ordering::Relaxed));
            Received {
                block: block as usize,
                offset: offset as usize,
                param_id: param_id as u32,
                value: f64::from_bits(value),
            }
        });
        events.collect()
    }
}

/// Delays both sides by a number of frames.
pub(super) struct TestLine {
    frames: Vec<[f32; 2]>,
    next: usize,
}

impl TestLine {
    pub fn new(delay: u32) -> Self {
        Self {
            frames: vec![[0.0; 2]; delay as usize],
            next: 0,
        }
    }

    /// Takes a frame, and returns the one that is due.
    pub fn next(&mut self, frame: [f32; 2]) -> [f32; 2] {
        let length = self.frames.len();
        let Some(place) = self.frames.get_mut(self.next) else {
            return frame;
        };
        self.next = (self.next + 1) % length;
        std::mem::replace(place, frame)
    }
}

struct TestDelay;

struct Shared<'a> {
    host: HostSharedHandle<'a>,
    /// The bits of an `f32`.
    gain: AtomicU32,
    /// The delay that applies since the last start, and the one that is to.
    delay: AtomicU32,
    next_delay: AtomicU32,
    log: Arc<EventLog>,
}

impl Shared<'_> {
    fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    fn handle(&self, event: &UnknownEvent) {
        let Some(event) = event.as_event::<ParamValueEvent>() else {
            return;
        };
        let (time, value) = (event.header().time() as usize, event.value());
        match event.param_id().map(ClapId::get) {
            Some(GAIN_ID) => self.gain.store((value as f32).to_bits(), Ordering::Relaxed),
            Some(DELAY_ID) => {
                self.next_delay.store(value as u32, Ordering::Relaxed);
                if value as u32 != self.delay.load(Ordering::Relaxed) {
                    self.host.request_restart();
                }
            }
            _ => return,
        }
        let param_id = event.param_id().map_or(0, ClapId::get);
        self.log.add(time, param_id, value);
    }
}

impl<'a> PluginShared<'a> for Shared<'a> {}

struct MainThread<'a> {
    host: HostMainThreadHandle<'a>,
    shared: &'a Shared<'a>,
}

impl<'a> PluginMainThread<'a, Shared<'a>> for MainThread<'a> {}

impl Plugin for TestDelay {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared<'a>;
    type MainThread<'a> = MainThread<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _: Option<&Shared<'_>>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginParams>()
            .register::<PluginLatency>();
    }
}

impl DefaultPluginFactory for TestDelay {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("rustystudio.test.delay", "Test Delay")
            .with_vendor("RustyStudio")
            .with_version("1.0")
    }

    fn new_shared(host: HostSharedHandle<'_>) -> Result<Shared<'_>, PluginError> {
        let log = Arc::new(EventLog::default());
        set_last_log(&log);
        Ok(Shared {
            host,
            gain: AtomicU32::new(1.0_f32.to_bits()),
            delay: AtomicU32::new(0),
            next_delay: AtomicU32::new(DELAY.get()),
            log,
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared<'a>,
    ) -> Result<MainThread<'a>, PluginError> {
        Ok(MainThread { host, shared })
    }
}

struct Processor<'a> {
    shared: &'a Shared<'a>,
    line: TestLine,
}

impl<'a> PluginAudioProcessor<'a, Shared<'a>, MainThread<'a>> for Processor<'a> {
    fn activate(
        _: HostAudioProcessorHandle<'a>,
        main: &MainThread<'a>,
        shared: &'a Shared<'a>,
        _: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let delay = shared.next_delay.load(Ordering::Relaxed);
        shared.delay.store(delay, Ordering::Relaxed);
        if let Some(extension) = main.host.get_extension::<HostLatency>() {
            extension.changed(&main.host);
        }
        Ok(Self {
            shared,
            line: TestLine::new(delay),
        })
    }

    fn process(
        &mut self,
        _: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        let mut ports = audio.port_pair(0).ok_or(PluginError::Message("no ports"))?;
        let mut channels = ports
            .channels()?
            .into_f32()
            .ok_or(PluginError::Message("not f32"))?;
        let mut sides = channels.iter_mut().filter_map(|pair| match pair {
            ChannelPair::InputOutput(input, output) => Some((input, output)),
            _ => None,
        });
        let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
            return Err(PluginError::Message("not in stereo"));
        };
        let inputs = left.0.iter().zip(right.0.iter());
        let outputs = left.1.iter_mut().zip(right.1.iter_mut());
        let mut events = events.input.iter().peekable();
        for (frame, (input, output)) in inputs.zip(outputs).enumerate() {
            while let Some(event) = events.next_if(|e| e.header().time() as usize <= frame) {
                self.shared.handle(event);
            }
            let gain = self.shared.gain();
            let [left, right] = self.line.next([*input.0, *input.1]);
            (*output.0, *output.1) = (left * gain, right * gain);
        }
        self.shared.log.end_block();
        // There must not be any that are later than the block.
        match events.next() {
            Some(_) => Err(PluginError::Message("an event after the end")),
            None => Ok(ProcessStatus::Continue),
        }
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, _: &mut OutputEvents) {
        for event in input {
            self.shared.handle(event);
        }
    }
}

impl PluginLatencyImpl for MainThread<'_> {
    fn get(&self) -> u32 {
        self.shared.delay.load(Ordering::Relaxed)
    }
}

impl PluginAudioPortsImpl for MainThread<'_> {
    fn count(&self, _: bool) -> u32 {
        1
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

impl PluginMainThreadParams for MainThread<'_> {
    fn count(&self) -> u32 {
        2
    }

    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        let (id, name, stepped, max_value, default_value) = match index {
            0 => (GAIN_ID, "Gain", ParamInfoFlags::empty(), 2.0, 1.0),
            _ => {
                let max = f64::from(MAX_DELAY);
                (DELAY_ID, "Delay", ParamInfoFlags::IS_STEPPED, max, 0.0)
            }
        };
        writer.set(&ParamInfo {
            id: ClapId::new(id),
            flags: ParamInfoFlags::IS_AUTOMATABLE | stepped,
            cookie: Default::default(),
            name: name.as_bytes(),
            module: b"",
            min_value: 0.0,
            max_value,
            default_value,
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        match id.get() {
            GAIN_ID => Some(self.shared.gain().into()),
            DELAY_ID => Some(self.shared.next_delay.load(Ordering::Relaxed).into()),
            _ => None,
        }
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
