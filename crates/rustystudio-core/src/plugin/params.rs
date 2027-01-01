//! The parameters of a plugin or an [instrument](crate::instrument) on the audio thread: their
//! current values, and which of them follow automation at the moment.
//!
//! There are two ways for a new value to get here:
//!
//! - What the user sets by hand comes from the control thread through the lock-free queue of
//!   the plugin's slot.
//! - Automation is evaluated on the audio thread itself. It cannot use that queue, which has a
//!   single sender, but there is nothing to send from one thread to another anyway.
//!
//! Both end up in the same list of changes, which the plugin gets together with the next
//! block. While automation has a parameter, this table remembers the value that was set by
//! hand, and returns to it in the first block without automation. It belongs to the plugin
//! rather than to a snapshot of the arrangement, so it does not matter why automation has
//! ended: because of stopping, or because the lane was turned off, removed or undone.

use super::ParamInfo;
use crate::automation::MAX_AUTOMATION_LANES;
use crate::message::ParamSnapshot;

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
    /// Never grows beyond its capacity.
    automated: Vec<Automated>,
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
    /// The value for the next block. `None` if automation has ended.
    next: Option<f64>,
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

    /// Takes note of a value that the user has set. Returns whether the plugin is to get it
    /// now. If the parameter follows automation, it has to wait until that ends.
    pub fn set_manual(&mut self, id: u32, value: f64) -> bool {
        let Some(index) = self.index(id) else {
            // One that is not for the user, such as those that a plugin's own editor changes.
            return true;
        };
        let mut automated = self.automated.iter_mut();
        if let Some(automated) = automated.find(|automated| automated.index == index) {
            automated.manual = value;
            return false;
        }
        if let Some(param) = self.params.get_mut(index) {
            param.value = value;
        }
        true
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

    /// Lets a parameter have a value for the next block, whatever the user has set. To be
    /// called again for every block, or the parameter returns to the value set by hand.
    pub fn automate(&mut self, id: u32, value: f64) {
        let Some(index) = self.index(id) else {
            return;
        };
        let Some(param) = self.params.get(index) else {
            return;
        };
        let value = if param.stepped { value.round() } else { value };
        // Unlike `clamp`, this cannot panic if a plugin reports an invalid range.
        let next = Some(value.max(param.min).min(param.max));
        let manual = param.value;
        let mut automated = self.automated.iter_mut();
        if let Some(automated) = automated.find(|automated| automated.index == index) {
            automated.next = next;
        } else if self.automated.len() < self.automated.capacity() {
            self.automated.push(Automated {
                index,
                manual,
                next,
            });
        }
    }

    /// Calls `change` for every parameter that automation gives a new value, and for those that
    /// return to the value set by hand. To be called once per block, after
    /// [`set_manual`](Self::set_manual). So a parameter changes at most once per block.
    pub fn finish_automation(&mut self, mut change: impl FnMut(u32, T, f64)) {
        let params = &mut self.params;
        self.automated.retain_mut(|automated| {
            let next = automated.next.take();
            let value = next.unwrap_or(automated.manual);
            if let Some(param) = params.get_mut(automated.index)
                && param.value != value
            {
                param.value = value;
                change(param.id, param.format, value);
            }
            next.is_some()
        });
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

    fn block(table: &mut ParamTable<()>) -> Vec<(u32, f64)> {
        let mut changes = Vec::new();
        table.finish_automation(|id, (), value| changes.push((id, value)));
        changes
    }

    #[test]
    fn manual_values_return_after_automation() {
        let mut table = table();
        assert!(table.set_manual(4, 0.25));
        table.automate(4, 0.8);
        assert_eq!(block(&mut table), [(4, 0.8)]);
        // In the order of the plugin.
        assert_eq!(table.snapshot().values(), [0.5, 0.8, 0.5]);
        // The same value again is not worth a change.
        table.automate(4, 0.8);
        assert!(block(&mut table).is_empty());
        table.automate(4, 0.9);
        assert_eq!(block(&mut table), [(4, 0.9)]);
        assert_eq!(block(&mut table), [(4, 0.25)]);
        assert!(block(&mut table).is_empty());
        assert!(table.set_manual(4, 0.3));
    }

    #[test]
    fn the_user_can_change_the_manual_value_meanwhile() {
        let mut table = table();
        table.automate(9, 0.1);
        block(&mut table);
        // It does not get to the plugin yet.
        assert!(!table.set_manual(9, 0.7));
        table.automate(9, 0.2);
        assert_eq!(block(&mut table), [(9, 0.2)]);
        // The plugin may repeat what it was told.
        assert!(!table.set_by_plugin(9, 0.2));
        // Of the others, only new values and those that the user can change count.
        assert!(table.set_by_plugin(4, 0.9) && !table.set_by_plugin(4, 0.9));
        assert!(!table.set_by_plugin(77, 0.9));
        let manual: Vec<_> = table.manual_values().collect();
        assert_eq!(manual, [((), 9, 0.7)]);
        // In the very block in which automation ends.
        assert!(!table.set_manual(9, 0.6));
        assert_eq!(block(&mut table), [(9, 0.6)]);
        assert_eq!(table.manual_values().count(), 0);
    }

    #[test]
    fn values_fit_the_parameter() {
        let mut table = table();
        table.automate(4, 7.0);
        table.automate(6, 1.6);
        table.automate(77, 1.0);
        assert_eq!(block(&mut table), [(4, 1.0), (6, 2.0)]);
        table.automate(4, -7.0);
        table.automate(6, 9.0);
        assert_eq!(block(&mut table), [(4, 0.0), (6, 3.0)]);
        // Unknown ones are passed on.
        assert!(table.set_manual(77, 1.0));
    }
}
