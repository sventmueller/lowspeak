//! The start sound, played on a fresh output stream each time so a stream made stale by a headset's
//! profile switch never swallows it.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::util::filelog;
use crate::util::numeric::floor_usize;

const SOUND: &str = "/System/Library/Sounds/Tink.aiff";
/// An output that has not asked for audio within this time is rebuilt once.
const FIRST_CALLBACK: Duration = Duration::from_millis(150);
const ATTEMPTS: u32 = 2;

struct Cue {
    samples: Vec<f32>,
    sample_rate: u32,
}

fn cue() -> Option<&'static Cue> {
    static CUE: OnceLock<Option<Cue>> = OnceLock::new();
    CUE.get_or_init(|| {
        let cue = std::fs::read(Path::new(SOUND))
            .ok()
            .and_then(|bytes| decode_aiff(&bytes));
        if cue.is_none() {
            flog!(filelog::AUDIO, "The start sound {SOUND} could not be read");
        }
        cue
    })
    .as_ref()
}

/// Plays the start sound in the background; `false` if it is unavailable.
pub fn play() -> bool {
    let Some(cue) = cue() else {
        return false;
    };
    let spawned = std::thread::Builder::new()
        .name("start-sound".to_owned())
        .spawn(move || {
            for attempt in 1..=ATTEMPTS {
                match play_once(cue) {
                    Ok(device) => {
                        flog!(
                            filelog::AUDIO,
                            "Start sound played on {device} (attempt {attempt})"
                        );
                        return;
                    }
                    Err(error) => flog!(
                        filelog::AUDIO,
                        "Start sound attempt {attempt} failed: {error}"
                    ),
                }
            }
        });
    spawned.is_ok()
}

/// Plays `cue` on the default output and returns its name once the device took all of it.
fn play_once(cue: &Cue) -> Result<String, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let name = device
        .description()
        .map(|description| description.name().to_owned())
        .unwrap_or_default();
    let supported = device
        .default_output_config()
        .map_err(|error| error.to_string())?;
    let config = supported.config();
    let samples: Arc<[f32]> =
        resample_linear(&cue.samples, cue.sample_rate, config.sample_rate).into();
    let played = Arc::new(AtomicUsize::new(0));
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, &samples, &played),
        SampleFormat::I16 => build::<i16>(&device, &config, &samples, &played),
        SampleFormat::I32 => build::<i32>(&device, &config, &samples, &played),
        format => return Err(format!("unsupported output format {format:?}")),
    }
    .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    let started = Instant::now();
    while played.load(Ordering::Acquire) == 0 {
        if started.elapsed() > FIRST_CALLBACK {
            return Err(format!("{name} asked for no audio"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(config.sample_rate));
    let deadline = Instant::now() + length * 2 + FIRST_CALLBACK;
    while played.load(Ordering::Acquire) < samples.len() {
        if Instant::now() > deadline {
            return Err(format!("{name} stopped taking audio"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // The device plays what it took from its own buffer after the last callback.
    std::thread::sleep(FIRST_CALLBACK);
    Ok(name)
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: &Arc<[f32]>,
    played: &Arc<AtomicUsize>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let samples = Arc::clone(samples);
    let played = Arc::clone(played);
    let mut position = 0;
    device.build_output_stream::<T, _, _>(
        *config,
        move |data: &mut [T], _| {
            for frame in data.chunks_exact_mut(channels) {
                let sample = samples.get(position).copied().unwrap_or(0.0);
                position += 1;
                frame.fill(T::from_sample(sample));
            }
            played.store(position.min(samples.len()), Ordering::Release);
        },
        |error| flog!(filelog::AUDIO, "Start sound stream error: {error}"),
        None,
    )
}

fn resample_linear(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || samples.is_empty() {
        return samples.to_vec();
    }
    let step = f64::from(from) / f64::from(to);
    (0..floor_usize(samples.len() as f64 / step))
        .map(|index| {
            let position = index as f64 * step;
            let before = floor_usize(position).min(samples.len() - 1);
            let after = (before + 1).min(samples.len() - 1);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a fraction between 0 and 1 fits f32"
            )]
            let fraction = position.fract() as f32;
            samples[before] * (1.0 - fraction) + samples[after] * fraction
        })
        .collect()
}

/// Uncompressed 16- or 24-bit AIFF, mixed to mono.
fn decode_aiff(bytes: &[u8]) -> Option<Cue> {
    if bytes.get(0..4)? != b"FORM" || bytes.get(8..12)? != b"AIFF" {
        return None;
    }
    let mut format = None;
    let mut data = None;
    let mut offset = 12;
    while let Some(header) = bytes.get(offset..offset + 8) {
        let size = usize::try_from(u32::from_be_bytes(header[4..8].try_into().ok()?)).ok()?;
        let body = bytes.get(offset + 8..offset + 8 + size)?;
        match &header[0..4] {
            b"COMM" => {
                let channels = usize::from(u16::from_be_bytes(body.get(0..2)?.try_into().ok()?));
                let bits = u16::from_be_bytes(body.get(6..8)?.try_into().ok()?);
                let rate = extended_to_f64(body.get(8..18)?.try_into().ok()?);
                format = Some((channels, bits, rate));
            }
            b"SSND" => {
                let skip =
                    usize::try_from(u32::from_be_bytes(body.get(0..4)?.try_into().ok()?)).ok()?;
                data = Some(body.get(8 + skip..)?);
            }
            _ => {}
        }
        offset += 8 + size + size % 2;
    }
    let (channels, bits, rate) = format?;
    let width = match bits {
        16 => 2,
        24 => 3,
        _ => return None,
    };
    if channels == 0 || !(8_000.0..=192_000.0).contains(&rate) {
        return None;
    }
    let scale = 1.0 / (1u32 << (bits - 1)) as f32;
    let samples = data?
        .chunks_exact(width * channels)
        .map(|frame| {
            let sum: f32 = frame
                .chunks_exact(width)
                .map(|sample| {
                    let value = match width {
                        2 => i32::from(i16::from_be_bytes([sample[0], sample[1]])),
                        _ => i32::from_be_bytes([sample[0], sample[1], sample[2], 0]) >> 8,
                    };
                    value as f32 * scale
                })
                .sum();
            sum / channels as f32
        })
        .collect();
    Some(Cue {
        samples,
        sample_rate: u32::try_from(floor_usize(rate)).ok()?,
    })
}

/// The 80-bit IEEE extended float AIFF stores its sample rate in.
fn extended_to_f64(bytes: [u8; 10]) -> f64 {
    let exponent = i32::from(u16::from_be_bytes([bytes[0], bytes[1]]) & 0x7FFF);
    let mantissa = u64::from_be_bytes(bytes[2..10].try_into().unwrap_or([0; 8]));
    if exponent == 0 && mantissa == 0 {
        return 0.0;
    }
    let sign = if bytes[0] & 0x80 == 0 { 1.0 } else { -1.0 };
    sign * mantissa as f64 * 2f64.powi(exponent - 16_383 - 63)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_start_sound_decodes() {
        let Some(cue) = cue() else {
            panic!("{SOUND} did not decode");
        };
        assert_eq!(cue.sample_rate, 48_000);
        assert!(cue.samples.len() > 20_000);
        assert!(cue.samples.iter().any(|sample| sample.abs() > 0.1));
        assert!(cue.samples.iter().all(|sample| sample.abs() <= 1.0));
    }

    #[test]
    fn extended_floats_hold_common_sample_rates() {
        // 48000 and 44100 as AIFF writes them.
        assert_eq!(
            extended_to_f64([0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]),
            48_000.0
        );
        assert_eq!(
            extended_to_f64([0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
            44_100.0
        );
    }

    #[test]
    fn linear_resampling_keeps_the_duration() {
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 / 10.0).sin()).collect();
        assert_eq!(resample_linear(&tone, 48_000, 24_000).len(), 24_000);
        assert_eq!(resample_linear(&tone, 48_000, 48_000), tone);
    }

    #[test]
    fn non_aiff_data_is_rejected() {
        assert!(decode_aiff(b"RIFF....WAVEfmt ").is_none());
        assert!(decode_aiff(b"").is_none());
    }
}
