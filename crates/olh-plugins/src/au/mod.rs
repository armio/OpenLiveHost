//! Audio Unit hosting (macOS).
//!
//! Audio Units are hosted through the AudioToolbox C API (`AudioComponent` /
//! `AudioUnit`). That API serves both classic v2 units and, through the
//! system's bridge, v3 app-extension units, so one code path covers every
//! Audio Unit installed on the machine.

use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};
use std::ptr::{self, NonNull};

use objc2_audio_toolbox::{
    AudioComponent, AudioComponentCopyName, AudioComponentDescription, AudioComponentFindNext,
    AudioComponentGetDescription, AudioComponentGetVersion, AudioUnit, AudioUnitElement,
    AudioUnitGetProperty, AudioUnitGetPropertyInfo, AudioUnitPropertyID, AudioUnitScope,
    AudioUnitSetProperty,
};
use objc2_core_foundation::{CFRetained, CFString};
use olh_core::plugin::{PluginDescriptor, PluginFormat};

use crate::au_id::{
    encode_id, split_name, version_string, HOSTED_TYPES, TYPE_EFFECT, TYPE_GENERATOR,
    TYPE_INSTRUMENT, TYPE_MUSIC_EFFECT,
};

mod instance;
mod view;

pub use instance::{instantiate, instantiate_async, instantiate_unit, AuInstance, Bus};

pub(crate) type OSStatus = i32;

/// Render an `OSStatus` the way Apple documents them: as a four-character
/// code when it is one, otherwise as a number.
pub(crate) fn status_string(status: OSStatus) -> String {
    let bytes = (status as u32).to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7F).contains(b)) {
        format!("'{}'", bytes.iter().map(|b| *b as char).collect::<String>())
    } else {
        status.to_string()
    }
}

/// Take ownership of a CoreFoundation string returned by a "Copy" or
/// "Create" API (or handed over by an Audio Unit) and convert it.
///
/// # Safety
/// `string` must be null or a valid `CFString` the caller owns a reference to.
pub(crate) unsafe fn take_cf_string(string: *const CFString) -> Option<String> {
    let string = NonNull::new(string as *mut CFString)?;
    Some(CFRetained::from_raw(string).to_string())
}

/// Read a fixed-size property.
///
/// # Safety
/// `unit` must be a valid Audio Unit and `T` a plain C type for which an
/// all-zero bit pattern is valid.
pub(crate) unsafe fn get_property<T>(
    unit: AudioUnit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: AudioUnitElement,
) -> Result<T, OSStatus> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    let status = AudioUnitGetProperty(
        unit,
        id,
        scope,
        element,
        NonNull::new_unchecked(value.as_mut_ptr().cast::<c_void>()),
        NonNull::from(&mut size),
    );
    if status == 0 {
        Ok(value.assume_init())
    } else {
        Err(status)
    }
}

/// Write a fixed-size property.
///
/// # Safety
/// `unit` must be a valid Audio Unit and `T` the type the property expects.
pub(crate) unsafe fn set_property<T>(
    unit: AudioUnit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: AudioUnitElement,
    value: &T,
) -> Result<(), OSStatus> {
    let status = AudioUnitSetProperty(
        unit,
        id,
        scope,
        element,
        (value as *const T).cast::<c_void>(),
        size_of::<T>() as u32,
    );
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

/// Size in bytes and writability of a property, if the unit has it.
///
/// # Safety
/// `unit` must be a valid Audio Unit.
pub(crate) unsafe fn property_info(
    unit: AudioUnit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: AudioUnitElement,
) -> Option<(u32, bool)> {
    let mut size = 0_u32;
    let mut writable = 0_u8;
    let status = AudioUnitGetPropertyInfo(unit, id, scope, element, &mut size, &mut writable);
    (status == 0).then_some((size, writable != 0))
}

pub(crate) fn empty_description() -> AudioComponentDescription {
    AudioComponentDescription {
        componentType: 0,
        componentSubType: 0,
        componentManufacturer: 0,
        componentFlags: 0,
        componentFlagsMask: 0,
    }
}

fn category_of(component_type: u32) -> &'static str {
    match component_type {
        TYPE_EFFECT => "Effect",
        TYPE_MUSIC_EFFECT => "Music Effect",
        TYPE_INSTRUMENT => "Instrument",
        TYPE_GENERATOR => "Generator",
        _ => "",
    }
}

/// Describe one registered component.
///
/// # Safety
/// `component` must be a valid `AudioComponent`.
unsafe fn describe(component: AudioComponent) -> Option<PluginDescriptor> {
    let mut description = empty_description();
    if AudioComponentGetDescription(component, NonNull::from(&mut description)) != 0 {
        return None;
    }
    let mut name: *const CFString = ptr::null();
    let full_name = if AudioComponentCopyName(component, NonNull::from(&mut name)) == 0 {
        take_cf_string(name).unwrap_or_default()
    } else {
        String::new()
    };
    let (vendor, mut name) = split_name(&full_name);
    let id = encode_id(
        description.componentType,
        description.componentSubType,
        description.componentManufacturer,
    );
    if name.is_empty() {
        name = id.clone();
    }
    let mut version = 0_u32;
    let version = if AudioComponentGetVersion(component, NonNull::from(&mut version)) == 0 {
        version_string(version)
    } else {
        String::new()
    };
    Some(PluginDescriptor {
        format: PluginFormat::AudioUnit,
        id,
        name,
        vendor,
        version,
        category: category_of(description.componentType).to_string(),
        path: Default::default(),
        is_instrument: description.componentType == TYPE_INSTRUMENT,
        widths: None,
        widens: None,
    })
}

/// List every installed Audio Unit the host can use (effects, music
/// effects, instruments and generators).
///
/// This only queries the system's component registry; no plugin code is
/// loaded, so a broken Audio Unit cannot crash the scan.
pub fn scan() -> Vec<PluginDescriptor> {
    let mut found = Vec::new();
    for component_type in HOSTED_TYPES {
        let mut wanted = empty_description();
        wanted.componentType = component_type;
        let mut component: AudioComponent = ptr::null_mut();
        loop {
            // SAFETY: `wanted` outlives the call; a null component starts the
            // search and a previous result continues it.
            component = unsafe { AudioComponentFindNext(component, NonNull::from(&mut wanted)) };
            if component.is_null() {
                break;
            }
            // SAFETY: `component` was just returned by the registry.
            if let Some(descriptor) = unsafe { describe(component) } {
                found.push(descriptor);
            }
        }
    }
    found.sort_by(|a, b| {
        (a.vendor.to_lowercase(), a.name.to_lowercase())
            .cmp(&(b.vendor.to_lowercase(), b.name.to_lowercase()))
    });
    found
}
