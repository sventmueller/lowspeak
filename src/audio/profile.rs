//! What Lowspeak learns about each microphone from its recordings, and the settings it derives from that.

use serde::{Deserialize, Serialize};

/// Frames of this many milliseconds measure the speech level.
const FRAME_MS: u32 = 20;
/// Speech must stand this far above the noise floor, as an amplitude ratio (12 dB).
const SPEECH_OVER_NOISE: f32 = 4.0;
/// Quieter than this (−55 dBFS) is no speech at all.
const SPEECH_FLOOR: f32 = 0.001_8;
/// Speech below this level (dBFS) is raised.
const QUIET_DB: f32 = -35.0;
/// Samples this loud or louder can form a clipping plateau.
const PLATEAU_LEVEL: f32 = 0.5;
/// Equal samples in a row that only a clipped signal produces.
const PLATEAU_SAMPLES: usize = 3;
/// A recording with this many plateaus clips.
const CLIPPING_PLATEAUS: usize = 3;
const LOWER: f32 = 0.7;
const RAISE: f32 = 1.4;
const MIN_VOLUME: f32 = 0.1;
/// A volume change counts as effective when the speech level follows it by this many dB.
const FOLLOW_DB: f32 = 1.5;
/// Two misses can be chance, so an ignored control gets another try after this many recordings.
const RETEST_AFTER: u8 = 20;
/// Channels within this many dB of the loudest carry the speech.
const CHANNEL_SPREAD_DB: f64 = 12.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    /// The input volume to record at; `None` leaves the system setting alone.
    pub volume: Option<f32>,
    control: VolumeControl,
    /// The speech level before the last volume change, which the next recording with speech checks.
    pending: Option<Pending>,
    /// The channels that carry speech, as a bit mask; `None` mixes all of them.
    pub channels: Option<u64>,
    /// The system volume to put back should Lowspeak end before restoring it.
    pub restore: Option<f32>,
}

/// Whether the signal follows the volume control, judged by the recording after each change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum VolumeControl {
    #[default]
    Untested,
    /// The first change had no effect, which a speaker who changes their own loudness causes too.
    MissedOnce,
    Works {
        followed: u8,
        ignored: u8,
    },
    /// The volume stays alone for the next `RETEST_AFTER` recordings that would need another one.
    Ignored {
        since: u8,
    },
}

impl VolumeControl {
    fn judged(self, change_followed: bool) -> Self {
        let (mut followed, mut ignored) = match self {
            Self::Untested | Self::Ignored { .. } => (0u8, 0u8),
            Self::MissedOnce => (0, 1),
            Self::Works { followed, ignored } => (followed, ignored),
        };
        if change_followed {
            followed = followed.saturating_add(1);
        } else {
            ignored = ignored.saturating_add(1);
        }
        if followed >= ignored {
            Self::Works { followed, ignored }
        } else if ignored == 1 {
            Self::MissedOnce
        } else {
            Self::Ignored { since: 0 }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Pending {
    before_db: f32,
    raised: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    /// The level of the loud speech frames in dBFS; `None` without speech.
    pub speech_db: Option<f32>,
    pub clipping: bool,
}

pub fn measure(samples: &[f32], sample_rate: u32) -> Measurement {
    Measurement {
        speech_db: speech_db(samples, sample_rate),
        clipping: plateaus(samples) >= CLIPPING_PLATEAUS,
    }
}

fn speech_db(samples: &[f32], sample_rate: u32) -> Option<f32> {
    let frame = usize::try_from(sample_rate * FRAME_MS / 1000).ok()?.max(1);
    let mut levels: Vec<f32> = samples
        .chunks_exact(frame)
        .map(super::preprocess::rms)
        .collect();
    if levels.len() < 5 {
        return None;
    }
    levels.sort_by(f32::total_cmp);
    let noise = levels[levels.len() / 10];
    let speech = levels[levels.len() * 95 / 100];
    (speech >= SPEECH_FLOOR && speech >= noise * SPEECH_OVER_NOISE).then(|| 20.0 * speech.log10())
}

/// Runs of equal loud samples; floats beyond ±1 are headroom, not clipping, so the value does not matter.
pub fn plateaus(samples: &[f32]) -> usize {
    let mut count = 0;
    let mut run = 1;
    for pair in samples.windows(2) {
        if pair[0].abs() >= PLATEAU_LEVEL && pair[0].to_bits() == pair[1].to_bits() {
            run += 1;
            if run == PLATEAU_SAMPLES {
                count += 1;
            }
        } else {
            run = 1;
        }
    }
    count
}

/// The channels within `CHANNEL_SPREAD_DB` of the loudest, from the energy of each; `None` when that is all.
pub fn speech_channels(energy: &[f64]) -> Option<u64> {
    if energy.len() < 2 || energy.len() > 64 {
        return None;
    }
    let loudest = energy.iter().copied().fold(0.0, f64::max);
    if loudest <= 0.0 {
        return None;
    }
    let threshold = loudest * 10f64.powf(-CHANNEL_SPREAD_DB / 10.0);
    let mask = energy
        .iter()
        .enumerate()
        .filter(|&(_, &e)| e >= threshold)
        .fold(0u64, |mask, (channel, _)| mask | 1 << channel);
    let all = if energy.len() == 64 {
        u64::MAX
    } else {
        (1u64 << energy.len()) - 1
    };
    (mask != all).then_some(mask)
}

impl Profile {
    /// Learns from a recording made at the input volume `used` (`None`: not controlled) and from
    /// the energy of each channel; tells whether anything changed.
    pub fn learn(&mut self, used: Option<f32>, measured: Measurement, energy: &[f64]) -> bool {
        let before = self.clone();
        if let (Some(pending), Some(level)) = (self.pending, measured.speech_db) {
            self.pending = None;
            let change = level - pending.before_db;
            let followed = if pending.raised {
                change >= FOLLOW_DB
            } else {
                change <= -FOLLOW_DB
            };
            self.control = self.control.judged(followed);
            if matches!(self.control, VolumeControl::Ignored { .. }) {
                self.volume = None;
            }
        }
        if measured.speech_db.is_some() {
            self.channels = speech_channels(energy);
        }
        if let (Some(used), Some(level)) = (used, measured.speech_db) {
            let factor = if measured.clipping {
                Some(LOWER)
            } else if level < QUIET_DB {
                Some(RAISE)
            } else {
                None
            };
            if let Some(factor) = factor {
                let next = (used * factor).clamp(MIN_VOLUME.min(used), 1.0);
                if (next - used).abs() > f32::EPSILON {
                    self.change_volume(next, level, factor > 1.0);
                }
            }
        }
        *self != before
    }

    fn change_volume(&mut self, volume: f32, before_db: f32, raised: bool) {
        if let VolumeControl::Ignored { since } = &mut self.control {
            *since += 1;
            if *since < RETEST_AFTER {
                return;
            }
            self.control = VolumeControl::Untested;
        }
        self.volume = Some(volume);
        self.pending = Some(Pending { before_db, raised });
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

    use super::*;

    const RATE: u32 = 16_000;

    /// Half a second of silence, then a second of a tone at `amplitude`.
    fn speech(amplitude: f32) -> Vec<f32> {
        let mut samples = vec![0.0001; 8_000];
        samples.extend(
            (0..16_000).map(|i| amplitude * (2.0 * PI * 220.0 * i as f32 / 16_000.0).sin()),
        );
        samples
    }

    fn measured(db: f32) -> Measurement {
        Measurement {
            speech_db: Some(db),
            clipping: false,
        }
    }

    #[test]
    fn speech_is_measured_above_the_noise_floor() {
        let level = measure(&speech(0.1), RATE).speech_db.unwrap();
        assert!(
            (level - 20.0 * (0.1 / 2f32.sqrt()).log10()).abs() < 0.5,
            "{level}"
        );
        assert_eq!(measure(&vec![0.0001; 24_000], RATE).speech_db, None);
        assert_eq!(measure(&[0.5; 100], RATE).speech_db, None, "too short");
    }

    #[test]
    fn only_runs_of_equal_loud_samples_are_plateaus() {
        assert_eq!(plateaus(&[0.9, 0.9, 0.9, 0.9, 0.2, -1.4, -1.4, -1.4]), 2);
        assert_eq!(plateaus(&[0.1, 0.1, 0.1, 0.1]), 0, "quiet repeats");
        assert_eq!(
            plateaus(&[4.19, 1.3, 0.99, 1.2]),
            0,
            "overshoot is headroom"
        );
        let clipped: Vec<f32> = speech(2.0).iter().map(|s| s.clamp(-1.0, 1.0)).collect();
        assert!(measure(&clipped, RATE).clipping);
        assert!(!measure(&speech(0.9), RATE).clipping);
    }

    #[test]
    fn clipping_lowers_and_quiet_speech_raises_the_volume() {
        let mut profile = Profile::default();
        let clipping = Measurement {
            speech_db: Some(-10.0),
            clipping: true,
        };
        assert!(profile.learn(Some(1.0), clipping, &[]));
        assert_eq!(profile.volume, Some(0.7));

        let mut quiet = Profile::default();
        quiet.learn(Some(0.5), measured(-40.0), &[]);
        assert_eq!(quiet.volume, Some(0.7));

        let mut healthy = Profile::default();
        assert!(!healthy.learn(Some(0.875), measured(-20.0), &[]));
        assert_eq!(healthy.volume, None);
    }

    #[test]
    fn a_control_the_signal_ignores_is_left_alone_for_a_while() {
        let mut profile = Profile::default();
        profile.learn(Some(0.5), measured(-40.0), &[]);
        profile.learn(Some(0.7), measured(-40.2), &[]);
        assert_eq!(
            profile.control,
            VolumeControl::MissedOnce,
            "one miss is not enough"
        );
        profile.learn(Some(0.98), measured(-39.9), &[]);
        assert_eq!(profile.volume, None);
        // The recording that settled it is quiet as well and counts already.
        assert_eq!(profile.control, VolumeControl::Ignored { since: 1 });
        for _ in 2..RETEST_AFTER {
            profile.learn(Some(0.5), measured(-45.0), &[]);
            assert_eq!(profile.volume, None);
        }
        assert!(
            !profile.learn(Some(0.5), measured(-20.0), &[]),
            "a recording at a good level needs no other volume"
        );
        profile.learn(Some(0.5), measured(-45.0), &[]);
        assert_eq!(profile.volume, Some(0.7), "another try");
        profile.learn(Some(0.7), measured(-41.0), &[]);
        assert_eq!(
            profile.control,
            VolumeControl::Works {
                followed: 1,
                ignored: 0
            }
        );
    }

    #[test]
    fn a_control_the_signal_follows_is_kept() {
        let mut profile = Profile::default();
        profile.learn(Some(0.5), measured(-40.0), &[]);
        profile.learn(Some(0.7), measured(-36.0), &[]);
        assert!(matches!(profile.control, VolumeControl::Works { .. }));
        assert!(
            (profile.volume.unwrap() - 0.98).abs() < 1e-6,
            "{:?}",
            profile.volume
        );
    }

    #[test]
    fn a_recording_without_speech_keeps_the_pending_check() {
        let mut profile = Profile::default();
        profile.learn(Some(0.5), measured(-40.0), &[]);
        let silent = Measurement {
            speech_db: None,
            clipping: false,
        };
        assert!(!profile.learn(Some(0.7), silent, &[1.0, 0.0]));
        profile.learn(Some(0.7), measured(-36.0), &[]);
        assert!(matches!(profile.control, VolumeControl::Works { .. }));
    }

    #[test]
    fn the_speech_channels_are_the_loud_ones() {
        assert_eq!(speech_channels(&[1.0]), None);
        assert_eq!(speech_channels(&[1.0, 0.9]), None, "both carry speech");
        assert_eq!(speech_channels(&[0.001, 1.0, 0.0, 0.0]), Some(0b10));
        assert_eq!(speech_channels(&[0.0, 0.0]), None, "silence");
    }

    #[test]
    fn profiles_survive_a_round_trip_and_tolerate_missing_fields() {
        let mut profile = Profile::default();
        profile.learn(Some(0.5), measured(-40.0), &[0.0, 1.0]);
        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), profile);
        assert_eq!(
            serde_json::from_str::<Profile>("{}").unwrap(),
            Profile::default()
        );
        let earlier = r#"{"volume":null,"volume_works":false,"volume_followed":0,"volume_ignored":2,"channels":2,"restore":0.5}"#;
        assert_eq!(
            serde_json::from_str::<Profile>(earlier).unwrap(),
            Profile {
                channels: Some(2),
                restore: Some(0.5),
                ..Profile::default()
            },
            "a control given up by an earlier version is tested again"
        );
    }
}
