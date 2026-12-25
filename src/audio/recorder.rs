//! Microphone capture at the device's native rate, resampled to 16 kHz mono when recording stops.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Result;
use block2::RcBlock;
use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample};
use objc2::runtime::Bool;
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureDevice, AVCaptureMicrophoneMode, AVMediaTypeAudio,
};

use super::input_volume::Applied;
use super::preprocess::{resample, rms};
use super::profile::{self, Profile};
use crate::config::settings;
use crate::i18n::Texts;
use crate::util::filelog;

static MIC_PERMISSION: AtomicBool = AtomicBool::new(false);

/// How soon after the first real sound the [`OnLive`] callback runs at the latest.
const LIVE_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Blocks of this many milliseconds decide whether the microphone delivers sound.
const LIVE_BLOCK_MS: u32 = 5;
/// Blocks in a row that must carry sound, so a single click does not count.
const LIVE_BLOCKS: u32 = 5;

/// Asks for microphone access up front so the first recording is not lost to the prompt.
pub fn request_mic_permission() {
    // SAFETY: AVMediaTypeAudio is an immutable constant that AVFoundation sets when it loads.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return;
    };
    // SAFETY: `audio` is AVFoundation's own media type constant, the only argument; the class
    // method has no other precondition and may be called from any thread.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
    if status == AVAuthorizationStatus::Authorized {
        MIC_PERMISSION.store(true, Ordering::Relaxed);
        flog!(filelog::AUDIO, "Microphone permission already granted");
    } else if status == AVAuthorizationStatus::NotDetermined {
        let handler = RcBlock::new(|granted: Bool| {
            MIC_PERMISSION.store(granted.as_bool(), Ordering::Relaxed);
            flog!(
                filelog::AUDIO,
                "Microphone permission {}",
                if granted.as_bool() {
                    "granted"
                } else {
                    "denied"
                }
            );
        });
        // SAFETY: `audio` is AVFoundation's media type constant, and the handler, which AVFoundation
        // calls on an arbitrary queue, only touches an atomic and the thread-safe file log.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler) };
    } else {
        flog!(filelog::AUDIO, "Microphone permission denied");
    }
}

fn mic_permission_granted() -> bool {
    if MIC_PERMISSION.load(Ordering::Relaxed) {
        return true;
    }
    // Access may have been granted in System Settings since launch.
    // SAFETY: AVMediaTypeAudio is an immutable constant that AVFoundation sets when it loads.
    let granted = unsafe { AVMediaTypeAudio }.is_some_and(|audio| {
        // SAFETY: `audio` is AVFoundation's own media type constant, the only argument; the class
        // method has no other precondition and may be called from any thread.
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
        status == AVAuthorizationStatus::Authorized
    });
    MIC_PERMISSION.store(granted, Ordering::Relaxed);
    granted
}

fn mode_name(mode: AVCaptureMicrophoneMode) -> &'static str {
    match mode {
        AVCaptureMicrophoneMode::Standard => "standard",
        AVCaptureMicrophoneMode::WideSpectrum => "wide spectrum",
        AVCaptureMicrophoneMode::VoiceIsolation => "voice isolation",
        _ => "unknown",
    }
}

/// Why the microphone did not start.
#[derive(Debug)]
pub enum StartError {
    PermissionDenied,
    NoMicrophone,
    /// CoreAudio refused the device or its format.
    Device(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied => f.write_str("microphone permission not granted"),
            Self::NoMicrophone => f.write_str("no microphone available"),
            Self::Device(detail) => write!(f, "microphone failed: {detail}"),
        }
    }
}

impl std::error::Error for StartError {}

impl StartError {
    pub fn user_facing_description(&self, t: &Texts) -> String {
        match self {
            Self::PermissionDenied => t.microphone_permission_denied.to_owned(),
            Self::NoMicrophone => t.no_microphone.to_owned(),
            Self::Device(detail) => (t.microphone_error)(detail),
        }
    }
}

/// Samples written by the audio thread and read elsewhere without locks: its capacity is
/// allocated once per recording, so the audio thread never allocates or waits.
struct SampleBuffer {
    samples: Box<[AtomicU32]>,
    len: AtomicUsize,
    overflowed: AtomicBool,
}

impl SampleBuffer {
    fn with_capacity(capacity: usize) -> Self {
        // Zeroed allocations this large are mapped lazily, so memory is used only as it fills.
        let zeroed = vec![0u32; capacity].into_boxed_slice();
        // SAFETY: AtomicU32 has the same size, alignment and bit validity as u32, and the slice
        // keeps its length.
        let samples = unsafe { Box::from_raw(Box::into_raw(zeroed) as *mut [AtomicU32]) };
        Self {
            samples,
            len: AtomicUsize::new(0),
            overflowed: AtomicBool::new(false),
        }
    }

    /// Appends samples; only the audio thread calls this.
    fn append(&self, samples: impl Iterator<Item = f32>) {
        let mut end = self.len.load(Ordering::Relaxed);
        for sample in samples {
            let Some(slot) = self.samples.get(end) else {
                self.overflowed.store(true, Ordering::Relaxed);
                break;
            };
            slot.store(sample.to_bits(), Ordering::Relaxed);
            end += 1;
        }
        self.len.store(end, Ordering::Release);
    }

    fn samples(&self) -> impl Iterator<Item = f32> + '_ {
        let len = self.len.load(Ordering::Acquire);
        self.samples[..len]
            .iter()
            .map(|sample| f32::from_bits(sample.load(Ordering::Relaxed)))
    }

    fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }
}

#[derive(Default)]
pub struct Recorder {
    running: Option<Running>,
}

/// Dropped in this order: the capture ends before the input volume is restored.
struct Running {
    stream: cpal::Stream,
    live_watch: LiveWatch,
    volume: Option<Applied>,
    buffer: Arc<SampleBuffer>,
    sample_rate: u32,
    /// The microphone's UID and what Lowspeak knows about it.
    profile: Option<(String, Profile)>,
    channels: Channels,
}

/// Called at most once per recording, from a background thread, soon after the first real sound
/// arrives; not called if the recording ends first.
pub type OnLive = Box<dyn Fn() + Send + Sync>;

/// The audio thread only marks the sound; a watcher thread runs the [`OnLive`] callback, whose work
/// (the app dispatches to the main thread) would allocate on the real-time thread.
#[derive(Default)]
struct LiveSignal(AtomicU8);

/// How far a recording is on its way to its first sound; `Ended` is final.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listening {
    Waiting,
    Live,
    Ended,
}

impl LiveSignal {
    fn state(&self) -> Listening {
        match self.0.load(Ordering::Acquire) {
            0 => Listening::Waiting,
            1 => Listening::Live,
            _ => Listening::Ended,
        }
    }

    fn sound(&self) {
        let _ = self.0.compare_exchange(
            Listening::Waiting as u8,
            Listening::Live as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn end(&self) {
        self.0.store(Listening::Ended as u8, Ordering::Release);
    }
}

/// Owns the watcher of one recording and ends it when dropped.
struct LiveWatch(Arc<LiveSignal>);

impl LiveWatch {
    fn signal(&self) -> Arc<LiveSignal> {
        Arc::clone(&self.0)
    }
}

impl Drop for LiveWatch {
    fn drop(&mut self) {
        self.0.end();
    }
}

fn watch_live(on_live: OnLive) -> std::io::Result<LiveWatch> {
    let signal = Arc::new(LiveSignal::default());
    let watched = Arc::clone(&signal);
    std::thread::Builder::new()
        .name("microphone-live".to_owned())
        .spawn(move || {
            loop {
                match watched.state() {
                    Listening::Waiting => std::thread::sleep(LIVE_POLL_INTERVAL),
                    Listening::Live => return on_live(),
                    Listening::Ended => return,
                }
            }
        })?;
    Ok(LiveWatch(signal))
}

/// Recognises the first real sound: blocks of samples mostly non-zero, several in a row.
struct LiveDetector {
    block: usize,
    seen: usize,
    sounding: usize,
    blocks: u32,
    live: bool,
}

impl LiveDetector {
    fn new(sample_rate: u32) -> Self {
        Self {
            block: usize::try_from(sample_rate * LIVE_BLOCK_MS / 1000)
                .unwrap_or(1)
                .max(1),
            seen: 0,
            sounding: 0,
            blocks: 0,
            live: false,
        }
    }

    /// Tells whether this sample made the microphone live.
    fn sample(&mut self, sample: f32) -> bool {
        if self.live {
            return false;
        }
        self.seen += 1;
        // Bluetooth headsets deliver exact zeros while they switch to their headset profile.
        if sample.abs() > 1e-6 {
            self.sounding += 1;
        }
        if self.seen < self.block {
            return false;
        }
        self.blocks = if self.sounding * 2 >= self.block {
            self.blocks + 1
        } else {
            0
        };
        self.seen = 0;
        self.sounding = 0;
        self.live = self.blocks >= LIVE_BLOCKS;
        self.live
    }
}

/// The input channels a recording mixes and the energy of each.
struct Channels {
    count: usize,
    /// Bit mask of the mixed channels.
    mixed: u64,
    energy: Arc<[AtomicU64]>,
}

impl Channels {
    fn new(count: u16, learned: Option<u64>) -> Self {
        let count = usize::from(count.max(1));
        let all = if count >= 64 {
            u64::MAX
        } else {
            (1u64 << count) - 1
        };
        let mixed = learned.map_or(all, |mask| mask & all);
        Self {
            count,
            mixed: if mixed == 0 { all } else { mixed },
            energy: (0..count).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    fn energy(&self) -> Vec<f64> {
        self.energy
            .iter()
            .map(|energy| f64::from_bits(energy.load(Ordering::Relaxed)))
            .collect()
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: &Channels,
    buffer: Arc<SampleBuffer>,
    signal: Arc<LiveSignal>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let count = channels.count;
    let mixed = channels.mixed;
    let scale = 1.0 / mixed.count_ones().max(1) as f32;
    let energy = Arc::clone(&channels.energy);
    let mut sums = vec![0.0f64; count];
    let mut live = LiveDetector::new(config.sample_rate);
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            let mono = data.chunks_exact(count).map(|frame| {
                let mut sum = 0.0f32;
                for (channel, &sample) in frame.iter().enumerate() {
                    let sample = sample.to_sample::<f32>();
                    sums[channel] += f64::from(sample * sample);
                    if mixed & (1 << channel) != 0 {
                        sum += sample;
                    }
                }
                sum * scale
            });
            buffer.append(mono.inspect(|&sample| {
                if live.sample(sample) {
                    signal.sound();
                }
            }));
            for (total, &sum) in energy.iter().zip(&sums) {
                total.store(sum.to_bits(), Ordering::Relaxed);
            }
        },
        |error| flog!(filelog::AUDIO, "Stream error: {error}"),
        None,
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    /// CoreAudio device UID, stable across reconnects.
    pub id: String,
    pub name: String,
}

pub fn microphones() -> Vec<Microphone> {
    let Ok(devices) = cpal::default_host().input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            Some(Microphone {
                id: device.id().ok()?.to_string(),
                name: device.description().ok()?.name().to_owned(),
            })
        })
        .collect()
}

fn input_device(microphone: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(id) = microphone {
        match id.parse().ok().and_then(|id| host.device_by_id(&id)) {
            Some(device) => return Some(device),
            None => flog!(
                filelog::AUDIO,
                "Microphone {id} not connected, using the system default"
            ),
        }
    }
    host.default_input_device()
}

fn device_error(what: &str, error: impl fmt::Display) -> StartError {
    flog!(filelog::AUDIO, "{what} failed: {error}");
    StartError::Device(error.to_string())
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts capture from `microphone` (a device id, `None` for the system default) with room
    /// for `max_duration` of audio; anything beyond is dropped.
    pub fn start(
        &mut self,
        microphone: Option<&str>,
        max_duration: Duration,
        on_live: OnLive,
    ) -> Result<(), StartError> {
        if self.running.take().is_some() {
            flog!(filelog::AUDIO, "Stopping previous stream before restart");
        }
        let permitted = mic_permission_granted();
        flog!(
            filelog::AUDIO,
            "start recording, mic permission={permitted}"
        );
        if !permitted {
            return Err(StartError::PermissionDenied);
        }

        let device = input_device(microphone).ok_or(StartError::NoMicrophone)?;
        let supported = device
            .default_input_config()
            .map_err(|error| device_error("Reading the microphone format", error))?;
        let config = supported.config();
        flog!(
            filelog::AUDIO,
            "Input device: {}, {} Hz, {} ch, {:?}",
            device
                .description()
                .map(|description| description.to_string())
                .unwrap_or_default(),
            config.sample_rate,
            config.channels,
            supported.sample_format()
        );
        let uid = device.id().ok().map(|id| id.id().to_owned());
        let mut known: Profile = uid
            .as_deref()
            .and_then(settings::device_profile)
            .unwrap_or_default();
        let volume = uid.as_deref().and_then(|uid| {
            let name = device
                .description()
                .map(|description| description.name().to_owned())
                .unwrap_or_default();
            Applied::set(uid, &name, &mut known)
        });
        let channels = Channels::new(config.channels, known.channels);
        let seconds = usize::try_from(max_duration.as_secs()).unwrap_or(usize::MAX);
        let capacity = seconds.saturating_mul(config.sample_rate as usize);
        let buffer = Arc::new(SampleBuffer::with_capacity(capacity));
        let shared = Arc::clone(&buffer);
        let live_watch =
            watch_live(on_live).map_err(|error| device_error("Watching the microphone", error))?;
        let signal = live_watch.signal();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(&device, config, &channels, shared, signal),
            SampleFormat::I16 => build_stream::<i16>(&device, config, &channels, shared, signal),
            SampleFormat::I32 => build_stream::<i32>(&device, config, &channels, shared, signal),
            SampleFormat::F64 => build_stream::<f64>(&device, config, &channels, shared, signal),
            format => {
                return Err(device_error(
                    "Opening the microphone",
                    format!("unsupported sample format {format:?}"),
                ));
            }
        }
        .map_err(|error| device_error("Opening the microphone", error))?;
        stream
            .play()
            .map_err(|error| device_error("Starting the microphone", error))?;
        self.running = Some(Running {
            stream,
            live_watch,
            volume,
            buffer,
            sample_rate: config.sample_rate,
            profile: uid.map(|uid| (uid, known)),
            channels,
        });
        flog!(filelog::AUDIO, "Recording started");
        Ok(())
    }

    /// RMS of everything captured so far, for the silent-microphone warning.
    pub fn level(&self) -> Option<f32> {
        let buffer = &self.running.as_ref()?.buffer;
        let count = buffer.len();
        (count > 0).then(|| {
            let sum = buffer
                .samples()
                .fold(0.0f32, |sum, sample| sum + sample * sample);
            (sum / count as f32).sqrt()
        })
    }

    /// Stops capture; the recording is still at the device's sample rate.
    pub fn stop(&mut self) -> Captured {
        // SAFETY: class properties without arguments or preconditions, readable from any thread;
        // they report Control Center's Mic Mode for this app.
        let (active_mode, chosen_mode) = unsafe {
            (
                AVCaptureDevice::activeMicrophoneMode(),
                AVCaptureDevice::preferredMicrophoneMode(),
            )
        };
        Captured {
            mic_modes: (mode_name(active_mode), mode_name(chosen_mode)),
            recorded: self.running.take().map(Running::end),
        }
    }
}

impl Running {
    fn end(self) -> RecordedAudio {
        drop(self.stream);
        drop(self.live_watch);
        RecordedAudio {
            used: self.volume.map(|applied| applied.used()),
            buffer: self.buffer,
            sample_rate: self.sample_rate,
            profile: self.profile,
            energy: self.channels.energy(),
        }
    }
}

/// A finished recording; reading and resampling it happens off the main thread.
pub struct Captured {
    /// Active and chosen Mic Mode, for the log.
    mic_modes: (&'static str, &'static str),
    /// `None` if no recording ran.
    recorded: Option<RecordedAudio>,
}

struct RecordedAudio {
    buffer: Arc<SampleBuffer>,
    sample_rate: u32,
    profile: Option<(String, Profile)>,
    /// The input volume it was recorded at, if Lowspeak set one.
    used: Option<f32>,
    energy: Vec<f64>,
}

impl Captured {
    /// 16 kHz mono, as every transcription backend expects.
    pub fn into_16k(self) -> Result<Vec<f32>> {
        let Some(recorded) = self.recorded else {
            flog!(filelog::AUDIO, "Stopped without a recording");
            return Ok(Vec::new());
        };
        let samples: Vec<f32> = recorded.buffer.samples().collect();
        if recorded.buffer.overflowed.load(Ordering::Relaxed) {
            flog!(
                filelog::AUDIO,
                "Recording exceeded its buffer; later audio was dropped"
            );
        }
        let (active, chosen) = self.mic_modes;
        let peak = samples
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        let measured = profile::measure(&samples, recorded.sample_rate);
        flog!(
            filelog::AUDIO,
            "Recording stopped ({} samples, {:.1}s at {} Hz, RMS {:.4}, peak {peak:.3}, speech {}, clipping {}, mic mode {active} (chosen: {chosen}))",
            samples.len(),
            samples.len() as f64 / f64::from(recorded.sample_rate),
            recorded.sample_rate,
            rms(&samples),
            measured
                .speech_db
                .map_or_else(|| "none".to_owned(), |db| format!("{db:.1} dBFS")),
            measured.clipping,
        );
        if let Some((uid, mut known)) = recorded.profile {
            let learned = known.learn(recorded.used, measured, &recorded.energy);
            let restored = known.restore.take().is_some();
            if learned || restored {
                settings::set_device_profile(&uid, &known);
            }
            if learned {
                flog!(filelog::AUDIO, "Microphone profile learned: {known:?}");
            }
        }
        resample(&samples, recorded.sample_rate)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, RecvTimeoutError};

    use super::*;

    #[test]
    fn microphones_have_ids_that_resolve_back_to_a_device() {
        let microphones = microphones();
        if microphones.is_empty() {
            eprintln!("skipped: this machine has no microphone");
            return;
        }
        for microphone in microphones {
            assert!(!microphone.name.is_empty());
            assert!(
                input_device(Some(&microphone.id)).is_some(),
                "{}",
                microphone.id
            );
        }
    }

    #[test]
    fn sample_buffer_keeps_what_fits_and_flags_the_rest() {
        let buffer = SampleBuffer::with_capacity(5);
        buffer.append([0.1, -0.2, 0.3].into_iter());
        assert_eq!(buffer.samples().collect::<Vec<_>>(), [0.1, -0.2, 0.3]);
        assert!(!buffer.overflowed.load(Ordering::Relaxed));
        buffer.append([0.4, 0.5, 0.6].into_iter());
        assert_eq!(buffer.samples().count(), 5);
        assert!(buffer.overflowed.load(Ordering::Relaxed));
    }

    #[test]
    fn sample_buffer_is_read_while_the_audio_thread_writes() {
        let buffer = Arc::new(SampleBuffer::with_capacity(100_000));
        let writer = Arc::clone(&buffer);
        let thread = std::thread::spawn(move || {
            for chunk in 0..100u32 {
                writer.append((0..1_000).map(|i| (chunk * 1_000 + i) as f32));
            }
        });
        while buffer.len() < 100_000 {
            let seen: Vec<f32> = buffer.samples().collect();
            assert!(seen.iter().enumerate().all(|(i, &s)| s == i as f32));
        }
        thread.join().unwrap();
    }

    #[test]
    fn live_callback_runs_on_the_watcher_once_sound_arrives() {
        let (sender, receiver) = mpsc::channel();
        let watch = watch_live(Box::new(move || {
            let thread = std::thread::current().name().map(str::to_owned);
            sender.send(thread).unwrap();
        }))
        .unwrap();
        assert_eq!(
            receiver.recv_timeout(LIVE_POLL_INTERVAL * 5),
            Err(RecvTimeoutError::Timeout)
        );
        watch.signal().sound();
        let thread = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(thread.as_deref(), Some("microphone-live"));
        assert_eq!(
            receiver.recv_timeout(LIVE_POLL_INTERVAL * 5),
            Err(RecvTimeoutError::Disconnected),
            "called more than once"
        );
    }

    #[test]
    fn live_callback_is_skipped_when_the_recording_ends_first() {
        let (sender, receiver) = mpsc::channel();
        let watch = watch_live(Box::new(move || sender.send(()).unwrap())).unwrap();
        let signal = watch.signal();
        drop(watch);
        signal.sound();
        // The watcher returns without calling back and drops the sender with the callback.
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
