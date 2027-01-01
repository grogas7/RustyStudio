//! Loads `.vst3` files and reads what they contain.

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use libloading::Library;
use vst3::ComPtr;
use vst3::Steinberg::{
    IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo,
    PClassInfo2, PFactoryInfo, TUID, kResultOk,
};

use super::super::{PluginDescriptor, PluginError, PluginFormat};

/// The category of classes that are plugins. The others are parts of plugins.
const PLUGIN_CATEGORY: &str = "Audio Module Class";

/// Every VST3 library that this process has loaded.
///
/// They are never unloaded while the program runs, not even when their last plugin is
/// closed. Plugins such as Guitar Rig 7 leave threads or callbacks behind that still run
/// code of the library afterwards, and crash if it is gone. Loading the plugin again reuses
/// the library.
///
/// Instead, [`exit_modules`] runs before the program exits, and Windows then unloads the
/// libraries with the process. Leaving out that call crashes Guitar Rig 7 as well.
static LOADED: Mutex<BTreeMap<PathBuf, &'static Library>> = Mutex::new(BTreeMap::new());

fn loaded() -> MutexGuard<'static, BTreeMap<PathBuf, &'static Library>> {
    LOADED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Loads a `.vst3` file or bundle folder, unless it is loaded already.
pub(super) fn load_factory(path: &Path) -> Result<ComPtr<IPluginFactory>, PluginError> {
    let failed = |reason: String| PluginError::LoadFailed(reason);
    let binary = binary_path(path)?;
    let mut loaded = loaded();
    let library = match loaded.get(&binary) {
        Some(library) => *library,
        None => {
            // SAFETY: Loading a library runs its code, so this relies on the plugin following
            // the VST3 specification, see `load_entry` for CLAP.
            let library = unsafe { open_library(&binary) }.map_err(|e| failed(e.to_string()))?;
            // Never freed, see `LOADED`.
            let library: &'static Library = Box::leak(Box::new(library));
            // SAFETY: The specification defines these two functions. `InitDll` is optional,
            // and has to be called once before anything else.
            unsafe {
                library
                    .get::<unsafe extern "system" fn() -> *mut IPluginFactory>(
                        b"GetPluginFactory\0",
                    )
                    .map_err(|_| failed("this is not a VST3 plugin".into()))?;
                if let Ok(init) = library.get::<unsafe extern "system" fn() -> bool>(b"InitDll\0")
                    && !init()
                {
                    return Err(failed("the plugin library refused to start".into()));
                }
            }
            loaded.insert(binary, library);
            library
        }
    };
    // SAFETY: The function returns a pointer that the caller owns, or null.
    unsafe {
        let get_factory = library
            .get::<unsafe extern "system" fn() -> *mut IPluginFactory>(b"GetPluginFactory\0")
            .map_err(|e| failed(e.to_string()))?;
        ComPtr::from_raw(get_factory())
    }
    .ok_or_else(|| failed("the file offers no plugins".into()))
}

/// Tells every loaded library that the program is about to exit, see [`LOADED`]. All of
/// their plugins have to be closed.
pub(in crate::plugin) fn exit_modules() {
    for library in std::mem::take(&mut *loaded()).into_values() {
        // SAFETY: The counterpart of `InitDll`, called once and after everything else.
        unsafe {
            if let Ok(exit) = library.get::<unsafe extern "system" fn() -> bool>(b"ExitDll\0") {
                exit();
            }
        }
    }
}

#[cfg(windows)]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows;
    // Also looks for further libraries in the plugin's folder instead of ours.
    let flags = windows::LOAD_WITH_ALTERED_SEARCH_PATH;
    unsafe { windows::Library::load_with_flags(path, flags) }.map(Into::into)
}

#[cfg(not(windows))]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    unsafe { Library::new(path) }
}

/// The library to load: the file itself, or the one for this platform inside a bundle.
fn binary_path(path: &Path) -> Result<PathBuf, PluginError> {
    if !cfg!(windows) {
        // Linux and macOS have their own entry points and bundle layouts.
        return Err(PluginError::LoadFailed(
            "VST3 plugins are only supported on Windows so far".into(),
        ));
    }
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    let platform = match std::env::consts::ARCH {
        "aarch64" => "arm64-win",
        "x86" => "x86-win",
        _ => "x86_64-win",
    };
    let binary = path
        .join("Contents")
        .join(platform)
        .join(path.file_name().unwrap_or_default());
    if !binary.is_file() {
        return Err(PluginError::LoadFailed(format!(
            "the bundle contains no plugin for {platform}"
        )));
    }
    Ok(binary)
}

/// The plugins that a factory can create.
pub(super) fn descriptors(factory: &ComPtr<IPluginFactory>, path: &Path) -> Vec<PluginDescriptor> {
    let factory2 = factory.cast::<IPluginFactory2>();
    // SAFETY: Plain calls into the factory. The structs are made of integers only, for
    // which zeros are valid, and are valid for writes.
    unsafe {
        let mut factory_info: PFactoryInfo = std::mem::zeroed();
        factory.getFactoryInfo(&mut factory_info);
        (0..factory.countClasses())
            .filter_map(|index| {
                let mut class: PClassInfo = std::mem::zeroed();
                if factory.getClassInfo(index, &mut class) != kResultOk
                    || text(&class.category) != PLUGIN_CATEGORY
                {
                    return None;
                }
                let mut details: PClassInfo2 = std::mem::zeroed();
                if let Some(factory) = &factory2 {
                    factory.getClassInfo2(index, &mut details);
                }
                let mut vendor = text(&details.vendor);
                if vendor.is_empty() {
                    vendor = text(&factory_info.vendor);
                }
                Some(PluginDescriptor {
                    format: PluginFormat::Vst3,
                    id: format_id(&class.cid),
                    name: text(&class.name),
                    vendor,
                    version: text(&details.version),
                    path: path.to_owned(),
                    is_instrument: text(&details.subCategories)
                        .split('|')
                        .any(|category| category == "Instrument"),
                })
            })
            .collect()
    }
}

/// Reads text that ends at the first null, or fills the whole array.
fn text(text: &[c_char]) -> String {
    let bytes: Vec<u8> = text.iter().map(|c| *c as u8).chain([0]).collect();
    CStr::from_bytes_until_nul(&bytes)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn format_id(id: &TUID) -> String {
    id.iter()
        .map(|byte| format!("{:02X}", *byte as u8))
        .collect()
}

pub(super) fn parse_id(id: &str) -> Option<TUID> {
    let mut bytes: TUID = [0; 16];
    if id.len() != bytes.len() * 2 {
        return None;
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        let digits = id.get(index * 2..index * 2 + 2)?;
        *byte = u8::from_str_radix(digits, 16).ok()? as c_char;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let id = "56535441746235616D706C6974756265";
        assert_eq!(format_id(&parse_id(id).unwrap()), id);
        assert_eq!(parse_id("5653"), None);
        assert_eq!(parse_id(&"x".repeat(32)), None);
    }

    #[test]
    fn text_ends_at_the_first_null() {
        assert_eq!(text(&[65, 66, 0, 67]), "AB");
        assert_eq!(text(&[65, 66]), "AB");
    }
}
