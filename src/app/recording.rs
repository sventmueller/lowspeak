//! The current recording: which one runs, whether its microphone delivers audio yet, and the fn
//! gesture that started it.

use std::time::Instant;

use super::gesture::{Command, FnGesture};
use crate::hotkey::Key;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Off,
    /// The microphone is opening or delivers only silence so far.
    Starting(u64),
    Live(u64),
}

/// What a key press or an elapsed tap window did to the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    None,
    Started(u64),
    /// It goes on without fn held.
    Locked,
    /// Call `second_tap_missed` with this tap after `SECOND_TAP_WINDOW`.
    AwaitSecondTap(u64),
    Ended(u64),
}

#[derive(Debug, Default)]
pub struct Recording {
    phase: Phase,
    last_id: u64,
    gesture: FnGesture,
}

impl Recording {
    pub fn key(&mut self, key: Key, at: Instant) -> Step {
        let command = match key {
            Key::FnDown { shift } => self.gesture.down(at, shift),
            Key::FnUp => self.gesture.up(at),
            Key::ShiftDown => self.gesture.shift_down(),
        };
        self.follow(command)
    }

    pub fn second_tap_missed(&mut self, tap: u64) -> Step {
        let command = self.gesture.second_tap_missed(tap);
        self.follow(command)
    }

    /// Starts and ends the recording together with its gesture, so that a running one can always be stopped with fn.
    fn follow(&mut self, command: Command) -> Step {
        match command {
            Command::None => Step::None,
            Command::Start | Command::StartHandsFree => Step::Started(self.begin()),
            Command::Lock => Step::Locked,
            Command::AwaitSecondTap(tap) => Step::AwaitSecondTap(tap),
            Command::Stop => self.end().map_or(Step::None, Step::Ended),
        }
    }

    pub fn current(&self) -> Option<u64> {
        match self.phase {
            Phase::Off => None,
            Phase::Starting(id) | Phase::Live(id) => Some(id),
        }
    }

    pub fn is_active(&self) -> bool {
        self.current().is_some()
    }

    /// Whether `id` is the recording that runs now, not one that ended or a later one.
    pub fn is_current(&self, id: u64) -> bool {
        self.current() == Some(id)
    }

    pub fn is_live(&self) -> bool {
        matches!(self.phase, Phase::Live(_))
    }

    pub fn is_hands_free(&self) -> bool {
        self.gesture.is_hands_free()
    }

    fn begin(&mut self) -> u64 {
        self.phase = Phase::Starting(self.reserve());
        self.last_id
    }

    /// An id for a dictation that needs no recording, such as another attempt at a failed one.
    pub fn reserve(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Returns whether this made recording `id` live; it is false for every later call.
    pub fn go_live(&mut self, id: u64) -> bool {
        if self.phase == Phase::Starting(id) {
            self.phase = Phase::Live(id);
            true
        } else {
            false
        }
    }

    /// The gesture starts over, so the next fn press starts a new recording.
    pub fn end(&mut self) -> Option<u64> {
        let ended = self.current();
        self.phase = Phase::Off;
        self.gesture.reset();
        ended
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FN: Key = Key::FnDown { shift: false };

    #[test]
    fn a_recording_can_be_stopped_with_fn_after_a_lost_release_and_after_its_limit() {
        let mut recording = Recording::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(recording.key(FN, at(0)), Step::Started(1));
        assert_eq!(recording.key(FN, at(5)), Step::None, "the release got lost");
        assert_eq!(recording.key(Key::FnUp, at(6)), Step::Ended(1));

        assert_eq!(recording.key(FN, at(10)), Step::Started(2));
        assert_eq!(recording.end(), Some(2));
        assert_eq!(recording.key(FN, at(140)), Step::Started(3));
        assert_eq!(recording.key(Key::FnUp, at(142)), Step::Ended(3));
        assert!(!recording.is_active() && !recording.is_hands_free());
    }

    #[test]
    fn each_recording_gets_a_new_id_and_goes_live_once() {
        let mut recording = Recording::default();
        assert!(!recording.is_active());
        let first = recording.begin();
        assert!(recording.is_current(first) && !recording.is_live());
        assert!(recording.go_live(first));
        assert!(!recording.go_live(first));
        assert!(recording.is_live());
        assert_eq!(recording.end(), Some(first));
        assert_eq!(recording.end(), None);
        let second = recording.begin();
        assert_ne!(first, second);
        assert!(!recording.is_current(first) && !recording.go_live(first));
        let retry = recording.reserve();
        assert!(retry > second && recording.is_current(second));
    }
}
