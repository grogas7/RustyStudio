//! The parameters of a plugin or an [instrument](crate::instrument) on the audio thread: their
//! current values, which of them follow automation at the moment, and what changes within a block.
//!
//! There are two ways for a new value to get here:
//!
//! - What the user sets by hand comes from the control thread through the lock-free queue of
//!   the plugin's slot.
//! - Automation is evaluated on the audio thread itself. It cannot use that queue, which has a
//!   single sender, but there is nothing to send from one thread to another anyway.
//!
//! Both end up in the same list of [events](ParamEvent), which the plugin gets together with the next
//! block. While automation has a parameter, this table remembers the value that was set by
//! hand, and returns to it in the first block without automation. It belongs to the plugin
//! rather than to a snapshot of the arrangement, so it does not matter why automation has
//! ended: because of stopping, or because the lane was turned off, removed or undone.
//!
//! # Within a block
//!
//! Every event has the frame of the block that it is for. So a curve is not one step per block, which could be
//! heard, but one for every [`PARAM_INTERVAL`] frames. Values that change nothing are left out.
//!
//! - **Automation** has its value at each of these frames.
//! - **Dragging a control** sends a few values per second. Each of them is approached on a straight line within
//!   the block, in the same steps. So there is nothing to hear of it either.
//! - **Everything else** that the user sets, such as a number that was typed, applies from the first frame on.
//!
//! Whether anything comes of it is up to the plugin. Many of them only look at the last value of a block, and
//! then it is one step per block again.
//!
//! # Limits
//!
//! A plugin gets at most [`MAX_PARAM_EVENTS`] of these steps per block. If there are so many curves that this is
//! not enough, [all of them](event_interval) have longer steps, and none is left out. The steps of a control do
//! without if there is no room. What applies at the beginning of the block comes in addition: at most as many
//! values as the queue delivers per block, and one for each lane.

use super::ParamInfo;
use crate::automation::MAX_AUTOMATION_LANES;
use crate::message::ParamSnapshot;

/// The frames between two values of a curve. At 48 kHz, that is 0.7 ms.
pub const PARAM_INTERVAL: usize = 32;

/// The most steps within a block, for all parameters of a plugin together.
pub const MAX_PARAM_EVENTS: usize = 128;

/// The values from the queue of a plugin that it gets per block. Any more wait for the next block.
pub(super) const MAX_CHANGES_PER_BLOCK: usize = 128;

/// The most events that there ever are in a block.
pub(super) const MAX_BLOCK_EVENTS: usize =
    MAX_PARAM_EVENTS + MAX_CHANGES_PER_BLOCK + MAX_AUTOMATION_LANES;

/// The frames between two values if a number of curves share a block: [`PARAM_INTERVAL`], or a multiple of it.
pub(crate) fn event_interval(curves: usize, frames: usize) -> usize {
    let steps = frames.div_ceil(PARAM_INTERVAL).max(1);
    let fits = |factor: &usize| curves * steps.div_ceil(*factor) <= MAX_PARAM_EVENTS;
    let factor = (1..steps).find(fits).unwrap_or(steps);
    PARAM_INTERVAL * factor
}

/// A new value for a parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ParamEvent<T> {
    /// The frame of the block from which on it applies.
    pub offset: usize,
    pub id: u32,
    pub format: T,
    pub value: f64,
    /// Whether it comes from automation, or from its end.
    pub automated: bool,
    /// Where the parameter is in the table. `None` if it is not for the user, such as those that a plugin's
    /// own editor changes.
    index: Option<usize>,
    /// Whether the plugin gets it even if it seems to have this value already.
    always: bool,
}

/// `T` is what the format of the plugin needs to address a parameter.
///
/// Apart from [`new`](Self::new), all of this is for the audio thread: it does not allocate,
/// free, lock or panic.
pub(crate) struct ParamTable<T> {
    /// In the order of their IDs.
    params: Vec<Param<T>>,
    /// Where the first parameters are, in the plugin's own order.
    reported: Vec<usize>,
    /// The IDs of all parameters in the plugin's own order.
    ids: Vec<u32>,
    /// Neither of these ever grows beyond its capacity.
    automated: Vec<Automated>,
    events: Vec<ParamEvent<T>>,
    /// How many of the events are steps within the block.
    steps: usize,
}

struct Param<T> {
    id: u32,
    format: T,
    min: f64,
    max: f64,
    /// Whether only whole numbers are valid.
    stepped: bool,
    value: f64,
}

/// A parameter that follows automation.
struct Automated {
    /// Where the parameter is in the table.
    index: usize,
    /// What the user has set by hand.
    manual: f64,
    /// Whether it still does so in the next block.
    goes_on: bool,
}

impl<T: Copy> ParamTable<T> {
    pub fn new(params: impl IntoIterator<Item = (ParamInfo, T)>) -> Self {
        let params = params.into_iter().map(|(info, format)| Param {
            id: info.id,
            format,
            min: info.min,
            max: info.max,
            stepped: info.stepped,
            value: info.current,
        });
        let mut params: Vec<Param<T>> = params.collect();
        let ids: Vec<u32> = params.iter().map(|param| param.id).collect();
        params.sort_by_key(|param| param.id);
        let mut table = Self {
            params,
            reported: Vec::new(),
            ids,
            automated: Vec::with_capacity(MAX_AUTOMATION_LANES),
            events: Vec::with_capacity(MAX_BLOCK_EVENTS),
            steps: 0,
        };
        let first = table.ids.iter().take(ParamSnapshot::CAPACITY);
        table.reported = first.filter_map(|id| table.index(*id)).collect();
        table
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.params.binary_search_by_key(&id, |param| param.id).ok()
    }

    /// The ID of a parameter, given its place in the plugin's own order.
    pub fn id_at(&self, place: usize) -> Option<u32> {
        self.ids.get(place).copied()
    }

    pub fn format(&self, id: u32) -> Option<T> {
        Some(self.params.get(self.index(id)?)?.format)
    }

    /// All parameters with their current values, in the order of their IDs.
    pub fn values(&self) -> impl Iterator<Item = (u32, f64)> {
        self.params.iter().map(|param| (param.id, param.value))
    }

    /// The current values of the first parameters.
    pub fn snapshot(&self) -> ParamSnapshot {
        let values = self.reported.iter();
        ParamSnapshot::new(values.filter_map(|index| Some(self.params.get(*index)?.value)))
    }

    fn push(&mut self, event: ParamEvent<T>) {
        if self.events.len() < self.events.capacity() {
            self.events.push(event);
        }
    }

    /// Takes note of a value that the user has set, for the next block. If the parameter follows automation, it
    /// has to wait until that ends. `glide` is the length of the block if the parameter is to get there with
    /// its end instead of at once. `format` is for parameters that the table does not know.
    pub fn set_manual(&mut self, id: u32, format: T, value: f64, glide: Option<usize>) {
        let index = self.index(id);
        let mut automated = self.automated.iter_mut();
        if let Some(automated) = automated.find(|automated| Some(automated.index) == index) {
            automated.manual = value;
            return;
        }
        // Only the last one of a block counts.
        let before = self.events.len();
        self.events.retain(|event| event.id != id);
        if before - self.events.len() > 1 {
            self.steps = self.steps.saturating_sub(before - self.events.len());
        }
        let event = ParamEvent {
            offset: 0,
            id,
            format,
            value,
            automated: false,
            index,
            always: true,
        };
        let param = index.and_then(|index| self.params.get(index));
        let from = param
            .filter(|param| !param.stepped)
            .map(|param| param.value);
        let steps = glide.unwrap_or(0).div_ceil(PARAM_INTERVAL);
        let (Some(from), 2..) = (from, steps) else {
            return self.push(event);
        };
        if self.steps + steps > MAX_PARAM_EVENTS {
            return self.push(event);
        }
        self.steps += steps;
        for step in 1..steps {
            self.push(ParamEvent {
                offset: (step - 1) * PARAM_INTERVAL,
                value: from + (value - from) * step as f64 / steps as f64,
                always: false,
                ..event
            });
        }
        self.push(ParamEvent {
            offset: (steps - 1) * PARAM_INTERVAL,
            ..event
        });
    }

    /// Takes note of a value that the plugin itself reports. While a parameter follows
    /// automation, that may only be an echo, so it does not count as set by hand. Returns
    /// whether it is a change that the user has made in the plugin's own window.
    pub fn set_by_plugin(&mut self, id: u32, value: f64) -> bool {
        let Some(index) = self.index(id) else {
            return false;
        };
        let Some(param) = self.params.get_mut(index) else {
            return false;
        };
        let is_new = param.value != value;
        param.value = value;
        is_new && !self.automated.iter().any(|a| a.index == index)
    }

    /// Lets a parameter have a value from a frame of the next block on, whatever the user has set. To be
    /// called again for every block, or the parameter returns to the value set by hand.
    pub fn automate(&mut self, id: u32, offset: usize, value: f64) {
        let Some(index) = self.index(id) else {
            return;
        };
        let Some(param) = self.params.get(index) else {
            return;
        };
        let value = if param.stepped { value.round() } else { value };
        // Unlike `clamp`, this cannot panic if a plugin reports an invalid range.
        let value = value.max(param.min).min(param.max);
        let (format, manual) = (param.format, param.value);
        let mut automated = self.automated.iter_mut();
        if let Some(automated) = automated.find(|automated| automated.index == index) {
            automated.goes_on = true;
        } else if self.automated.len() < self.automated.capacity() {
            self.automated.push(Automated {
                index,
                manual,
                goes_on: true,
            });
        } else {
            return;
        }
        self.push_automated(index, id, format, offset, value);
    }

    /// Lets a parameter return to what the user has set at a frame of the next block, because automation ends
    /// there. Does nothing if it does not follow any.
    pub fn release(&mut self, id: u32, offset: usize) {
        let index = self.index(id);
        let mut automated = self.automated.iter_mut();
        let Some(automated) = automated.find(|automated| Some(automated.index) == index) else {
            return;
        };
        automated.goes_on = true;
        let (index, manual) = (automated.index, automated.manual);
        if let Some(format) = self.params.get(index).map(|param| param.format) {
            self.push_automated(index, id, format, offset, manual);
        }
    }

    fn push_automated(&mut self, index: usize, id: u32, format: T, offset: usize, value: f64) {
        if self.steps < MAX_PARAM_EVENTS {
            self.steps += 1;
            self.push(ParamEvent {
                offset,
                id,
                format,
                value,
                automated: true,
                index: Some(index),
                always: false,
            });
        }
    }

    /// Completes the events of the next block, after everything else. Parameters without automation any more
    /// return to the value set by hand.
    pub fn finish(&mut self) {
        let Self {
            params,
            automated,
            events,
            ..
        } = self;
        automated.retain_mut(|automated| {
            let goes_on = std::mem::take(&mut automated.goes_on);
            if !goes_on
                && let Some(param) = params.get(automated.index)
                && events.len() < events.capacity()
            {
                events.push(ParamEvent {
                    offset: 0,
                    id: param.id,
                    format: param.format,
                    value: automated.manual,
                    automated: true,
                    index: Some(automated.index),
                    always: false,
                });
            }
            goes_on
        });
        // Does not allocate, unlike a stable one. No parameter has two at the same frame.
        events.sort_unstable_by_key(|event| (event.offset, event.id));
        events.retain(|event| {
            let param = event.index.and_then(|index| params.get_mut(index));
            let Some(param) = param else {
                return true;
            };
            let is_new = event.always || param.value != event.value;
            param.value = event.value;
            is_new
        });
    }

    /// The events of the block, in the order of their frames. Valid after [`finish`](Self::finish).
    pub fn events(&self) -> &[ParamEvent<T>] {
        &self.events
    }

    /// Those of a part of the block, from the frame `start` on.
    pub fn events_in(&self, start: usize, frames: usize) -> impl Iterator<Item = ParamEvent<T>> {
        let events = self.events.iter().copied();
        events
            .filter(move |event| (start..start + frames).contains(&event.offset))
            .map(move |event| ParamEvent {
                offset: event.offset - start,
                ..event
            })
    }

    /// Whether a parameter has another event in the block after this one.
    pub fn changes_after(&self, offset: usize, id: u32) -> bool {
        let mut events = self.events.iter();
        events.any(|event| event.id == id && event.offset > offset)
    }

    /// To be called once the plugin has got everything.
    pub fn clear(&mut self) {
        self.events.clear();
        self.steps = 0;
    }

    /// To be called instead if the plugin was left alone in this block. What the user has set still waits in
    /// the queue.
    pub fn postpone(&mut self) {
        self.clear();
        for automated in &mut self.automated {
            automated.goes_on = false;
        }
    }

    /// The values that the user has set for the parameters that follow automation.
    pub fn manual_values(&self) -> impl Iterator<Item = (T, u32, f64)> {
        self.automated.iter().filter_map(|automated| {
            let param = self.params.get(automated.index)?;
            Some((param.format, param.id, automated.manual))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parameters with the IDs 9 and 4, from 0 to 1, and 6 with whole numbers up to 3.
    fn table() -> ParamTable<()> {
        let param = |id, max, stepped| ParamInfo {
            id,
            name: String::new(),
            min: 0.0,
            max,
            default: 0.5,
            current: 0.5,
            stepped,
        };
        ParamTable::new([
            (param(9, 1.0, false), ()),
            (param(4, 1.0, false), ()),
            (param(6, 3.0, true), ()),
        ])
    }

    /// The frames, IDs and values of the next block.
    fn block(table: &mut ParamTable<()>) -> Vec<(usize, u32, f64)> {
        table.finish();
        let events = table.events().iter();
        let events = events.map(|event| (event.offset, event.id, event.value));
        let events = events.collect();
        table.clear();
        events
    }

    #[test]
    fn manual_values_return_after_automation() {
        let mut table = table();
        table.set_manual(4, (), 0.25, None);
        assert_eq!(block(&mut table), [(0, 4, 0.25)]);
        table.automate(4, 0, 0.8);
        assert_eq!(block(&mut table), [(0, 4, 0.8)]);
        // In the order of the plugin.
        assert_eq!(table.snapshot().values(), [0.5, 0.8, 0.5]);
        // The same value again is not worth an event.
        table.automate(4, 0, 0.8);
        table.automate(4, 32, 0.8);
        table.automate(4, 64, 0.9);
        assert_eq!(block(&mut table), [(64, 4, 0.9)]);
        assert_eq!(block(&mut table), [(0, 4, 0.25)]);
        assert!(block(&mut table).is_empty());
    }

    #[test]
    fn the_user_can_change_the_manual_value_meanwhile() {
        let mut table = table();
        table.automate(9, 0, 0.1);
        block(&mut table);
        // It does not get to the plugin yet.
        table.set_manual(9, (), 0.7, None);
        table.automate(9, 0, 0.2);
        assert_eq!(block(&mut table), [(0, 9, 0.2)]);
        // The plugin may repeat what it was told.
        assert!(!table.set_by_plugin(9, 0.2));
        // Of the others, only new values and those that the user can change count.
        assert!(table.set_by_plugin(4, 0.9) && !table.set_by_plugin(4, 0.9));
        assert!(!table.set_by_plugin(77, 0.9));
        let manual: Vec<_> = table.manual_values().collect();
        assert_eq!(manual, [((), 9, 0.7)]);
        // In the very block in which automation ends.
        table.set_manual(9, (), 0.6, Some(480));
        assert_eq!(block(&mut table), [(0, 9, 0.6)]);
        assert_eq!(table.manual_values().count(), 0);
    }

    #[test]
    fn values_fit_the_parameter() {
        let mut table = table();
        table.automate(4, 0, 7.0);
        table.automate(6, 0, 1.6);
        table.automate(77, 0, 1.0);
        assert_eq!(block(&mut table), [(0, 4, 1.0), (0, 6, 2.0)]);
        table.automate(4, 0, -7.0);
        table.automate(6, 0, 9.0);
        // Whole numbers only change when they do.
        table.automate(6, 32, 8.0);
        assert_eq!(block(&mut table), [(0, 4, 0.0), (0, 6, 3.0)]);
        assert_eq!(block(&mut table), [(0, 4, 0.5), (0, 6, 0.5)]);
        // Unknown ones are passed on.
        table.set_manual(77, (), 1.0, Some(480));
        assert_eq!(block(&mut table), [(0, 77, 1.0)]);
    }

    #[test]
    fn a_dragged_control_is_approached_in_steps() {
        let mut table = table();
        table.set_manual(4, (), 1.0, Some(128));
        let expected = [(0, 4, 0.625), (32, 4, 0.75), (64, 4, 0.875), (96, 4, 1.0)];
        assert_eq!(block(&mut table), expected);
        // Two in a block are as good as one.
        table.set_manual(4, (), 0.9, Some(64));
        table.set_manual(4, (), 0.0, Some(64));
        assert_eq!(block(&mut table), [(0, 4, 0.5), (32, 4, 0.0)]);
        // One that was typed counts at once, also after the other.
        table.set_manual(4, (), 0.9, Some(64));
        table.set_manual(4, (), 0.25, None);
        assert_eq!(block(&mut table), [(0, 4, 0.25)]);
        // There is nothing in between, and a block may be too short.
        table.set_manual(6, (), 3.0, Some(480));
        table.set_manual(9, (), 1.0, Some(20));
        assert_eq!(block(&mut table), [(0, 6, 3.0), (0, 9, 1.0)]);
        // The plugin gets what the user wants, even if it is nothing new to the table.
        table.set_manual(9, (), 1.0, None);
        assert_eq!(block(&mut table), [(0, 9, 1.0)]);
    }

    #[test]
    fn automation_can_end_within_a_block() {
        let mut table = table();
        table.release(4, 0);
        assert!(block(&mut table).is_empty());
        table.automate(4, 0, 0.1);
        table.automate(4, 32, 0.2);
        table.release(4, 64);
        table.release(4, 96);
        let expected = [(0, 4, 0.1), (32, 4, 0.2), (64, 4, 0.5)];
        assert_eq!(block(&mut table), expected);
        assert!(block(&mut table).is_empty());
        assert_eq!(table.manual_values().count(), 0);
    }

    #[test]
    fn a_plugin_that_is_left_alone_misses_nothing() {
        let mut table = table();
        table.automate(4, 0, 0.1);
        table.postpone();
        assert_eq!(table.snapshot().values()[1], 0.5);
        table.automate(4, 0, 0.1);
        assert_eq!(block(&mut table), [(0, 4, 0.1)]);
        table.automate(4, 0, 0.3);
        table.postpone();
        // Over in the meantime.
        table.postpone();
        assert_eq!(block(&mut table), [(0, 4, 0.5)]);
    }

    #[test]
    fn steps_get_longer_if_there_are_many_curves() {
        assert_eq!(event_interval(1, 480), 32);
        assert_eq!(event_interval(8, 480), 32);
        assert_eq!(event_interval(9, 480), 64);
        assert_eq!(event_interval(4, 1_024), 32);
        assert_eq!(event_interval(5, 1_024), 64);
        assert_eq!((event_interval(3, 0), event_interval(0, 1_024)), (32, 32));
        for curves in 1..=MAX_AUTOMATION_LANES {
            for frames in 1..=1_024_usize {
                let interval = event_interval(curves, frames);
                let steps = curves * frames.div_ceil(interval);
                assert!(steps <= MAX_PARAM_EVENTS, "{curves} {frames}");
            }
        }
    }

    #[test]
    fn there_never_are_more_events_than_there_is_room_for() {
        let param = |id| ParamInfo {
            id,
            name: String::new(),
            min: 0.0,
            max: 1e9,
            default: 0.0,
            current: 0.0,
            stepped: false,
        };
        let mut table = ParamTable::new((0..1_000).map(|id| (param(id), ())));
        for round in 1..4 {
            for id in 0..1_000 {
                for offset in [0, 32, 64] {
                    table.automate(id, offset, f64::from(id + round) + offset as f64);
                }
                table.set_manual(id, (), f64::from(round), Some(1_024));
            }
            table.finish();
            let steps = table.events().iter().filter(|event| event.offset > 0);
            assert!(steps.count() <= MAX_PARAM_EVENTS);
            assert!(table.events().is_sorted_by_key(|event| event.offset));
            table.clear();
        }
        assert_eq!(table.events.capacity(), MAX_BLOCK_EVENTS);
    }
}
