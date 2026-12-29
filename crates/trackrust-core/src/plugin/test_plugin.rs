//! A small CLAP gain plugin that is compiled into tests, so that they need neither an
//! installed plugin nor a file.
//!
//! It multiplies its input by the gain parameter and halves every channel but the first,
//! which makes mistakes in the channel order visible.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, PluginAudioPorts, PluginAudioPortsImpl,
};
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

struct TestGain<const CHANNELS: u32>;

struct Shared {
    /// The bits of an `f32`.
    gain: AtomicU32,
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
    }
}

impl<const CHANNELS: u32> DefaultPluginFactory for TestGain<CHANNELS> {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new(&format!("trackrust.test.gain{CHANNELS}"), "Test Gain")
            .with_vendor("TrackRust")
            .with_version("1.2.3")
    }

    fn new_shared(_: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        Ok(Shared {
            gain: AtomicU32::new(1.0_f32.to_bits()),
        })
    }

    fn new_main_thread<'a>(
        _: HostMainThreadHandle<'a>,
        shared: &'a Shared,
    ) -> Result<MainThread<'a, CHANNELS>, PluginError> {
        Ok(MainThread { shared })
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
        _: &MainThread<'a, CHANNELS>,
        shared: &'a Shared,
        _: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        Ok(Self { shared })
    }

    fn process(
        &mut self,
        _: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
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
