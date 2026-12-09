//! The input volume a microphone's profile learned, set for the length of a recording and restored after it.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyVolumeScalar,
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput, kAudioObjectSystemObject,
};
use objc2_core_foundation::CFString;

use super::profile::Profile;
use crate::config::settings;
use crate::util::filelog;

fn input_volume_address() -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyVolumeScalar,
        mScope: kAudioObjectPropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn device_for_uid(uid: &str) -> Option<AudioObjectID> {
    let uid = CFString::from_str(uid);
    let uid_ref: *const CFString = &*uid;
    let address = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut device: AudioObjectID = 0;
    let mut size = u32::try_from(size_of::<AudioObjectID>()).ok()?;
    // SAFETY: the qualifier is a CFStringRef that `uid` keeps alive for the call, and the output
    // is an AudioObjectID of the size passed, as the property documents.
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject.cast_unsigned(),
            NonNull::from(&address),
            u32::try_from(size_of::<*const CFString>()).ok()?,
            (&raw const uid_ref).cast::<c_void>(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    (status == 0 && device != 0).then_some(device)
}

fn is_settable(device: AudioObjectID) -> bool {
    let mut settable: u8 = 0;
    // SAFETY: the address and the Boolean output are valid for the call.
    let status = unsafe {
        AudioObjectIsPropertySettable(
            device,
            NonNull::from(&input_volume_address()),
            NonNull::from(&mut settable),
        )
    };
    status == 0 && settable != 0
}

fn read(device: AudioObjectID) -> Option<f32> {
    let mut volume: f32 = 0.0;
    let mut size = u32::try_from(size_of::<f32>()).ok()?;
    // SAFETY: the output is a Float32 of the size passed, as the volume scalar property documents.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&input_volume_address()),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut volume).cast(),
        )
    };
    (status == 0).then_some(volume)
}

fn write(device: AudioObjectID, volume: f32) -> bool {
    let Ok(size) = u32::try_from(size_of::<f32>()) else {
        return false;
    };
    // SAFETY: the input is a Float32 of the size passed, as the volume scalar property documents.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&input_volume_address()),
            0,
            null(),
            size,
            NonNull::from(&volume).cast(),
        )
    };
    status == 0
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// The learned volume of one microphone, in force until dropped.
pub struct Applied {
    device: AudioObjectID,
    previous: f32,
    used: f32,
}

impl Applied {
    /// Sets the volume `profile` learned for the microphone with `uid` and notes in it the system
    /// setting to restore; `None` if the volume is fixed.
    pub fn set(uid: &str, name: &str, profile: &mut Profile) -> Option<Self> {
        let device = device_for_uid(uid)?;
        if !is_settable(device) {
            flog!(filelog::AUDIO, "Input volume of {name} is not adjustable");
            return None;
        }
        let current = read(device)?;
        // Still the learned volume: a recording before ended without restoring the system setting.
        let previous = match (profile.restore, profile.volume) {
            (Some(restore), Some(volume)) if close(current, volume) => restore,
            _ => current,
        };
        let used = match profile.volume {
            Some(volume) if close(volume, current) || write(device, volume) => volume,
            _ => {
                if !close(current, previous) {
                    write(device, previous);
                }
                previous
            }
        };
        profile.restore = (!close(used, previous)).then_some(previous);
        settings::set_device_profile(uid, profile);
        flog!(
            filelog::AUDIO,
            "Input volume of {name}: {used:.3} (system setting {previous:.3})"
        );
        Some(Self {
            device,
            previous,
            used,
        })
    }

    pub fn used(&self) -> f32 {
        self.used
    }
}

impl Drop for Applied {
    fn drop(&mut self) {
        if close(self.used, self.previous) {
            return;
        }
        match read(self.device) {
            Some(now) if close(now, self.used) => {
                if !write(self.device, self.previous) {
                    flog!(filelog::AUDIO, "Restoring the input volume failed");
                }
            }
            _ => flog!(
                filelog::AUDIO,
                "The input volume changed during the recording and stays as it is"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphones_resolve_by_uid() {
        for microphone in super::super::recorder::microphones() {
            let uid = microphone
                .id
                .split_once(':')
                .map_or(&*microphone.id, |(_, uid)| uid);
            assert!(device_for_uid(uid).is_some(), "{}", microphone.id);
        }
        assert_eq!(device_for_uid("no-such-device"), None);
    }
}
