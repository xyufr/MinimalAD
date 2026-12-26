//! Keeps the sound of a recording in step with the picture. Windows delivers nothing while no program plays sound, so
//! the gaps have to be filled with silence. Positions are counted in audio frames (one sample for every channel).

pub const SAMPLE_RATE: i64 = 48000;
pub const CHANNELS: usize = 2;
pub const BYTES_PER_FRAME: usize = CHANNELS * size_of::<i16>();

/// Smaller differences are inaccurate timestamps; correcting them would be audible as clicks.
const TOLERANCE: i64 = SAMPLE_RATE * 40 / 1000;

/// Sound arrives a little late. Silence is only certain after this time.
const MAX_DELAY: i64 = SAMPLE_RATE / 5;

const TICKS_PER_SECOND: i64 = 10_000_000;

/// From units of 100 ns.
pub const fn to_frames(ticks: i64) -> i64 {
    ticks * SAMPLE_RATE / TICKS_PER_SECOND
}

pub const fn to_ticks(frames: i64) -> i64 {
    frames * TICKS_PER_SECOND / SAMPLE_RATE
}

#[derive(Debug, Default)]
pub struct AudioTimeline {
    position: i64,
}

impl AudioTimeline {
    /// End of what has been written.
    pub fn position(&self) -> i64 {
        self.position
    }

    /// Places a packet that was played at `start`: first write the returned number of silent frames, then the packet
    /// without as many of its first frames as the second number says.
    pub fn add(&mut self, start: i64, frames: i64) -> (i64, i64) {
        let difference = start - self.position;
        let silence = if difference > TOLERANCE { difference } else { 0 };
        let skip = if difference < -TOLERANCE { (-difference).min(frames) } else { 0 };
        self.position += silence + frames - skip;
        (silence, skip)
    }

    /// Silence to write when no sound has arrived until `now`.
    pub fn fill_gap(&mut self, now: i64) -> i64 {
        self.fill_to(if now - self.position > MAX_DELAY + TOLERANCE { now - MAX_DELAY } else { self.position })
    }

    /// Silence to write so that the sound reaches `end`.
    pub fn fill_to(&mut self, end: i64) -> i64 {
        let silence = (end - self.position).max(0);
        self.position += silence;
        silence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_packets_with_small_timing_errors() {
        let mut timeline = AudioTimeline::default();
        assert_eq!((0, 0), timeline.add(0, 480));
        assert_eq!((0, 0), timeline.add(500, 480));
        assert_eq!((0, 0), timeline.add(940, 480));
        assert_eq!(1440, timeline.position());
    }

    #[test]
    fn fills_gaps_and_drops_what_is_too_late() {
        let mut timeline = AudioTimeline::default();
        assert_eq!((48000, 0), timeline.add(48000, 480));
        // Starts 4800 frames before the end of what is there.
        assert_eq!((0, 4800), timeline.add(48480 - 4800, 9600));
        assert_eq!(48480 + 4800, timeline.position());
        assert_eq!((0, 480), timeline.add(-48000, 480));
        assert_eq!(48480 + 4800, timeline.position());
    }

    #[test]
    fn keeps_up_during_silence_but_leaves_room_for_late_sound() {
        let mut timeline = AudioTimeline::default();
        assert_eq!(0, timeline.fill_gap(9600));
        assert_eq!(38400, timeline.fill_gap(48000));
        assert_eq!((0, 0), timeline.add(38400, 480));
        assert_eq!(48000 - 38880, timeline.fill_to(48000));
        assert_eq!(0, timeline.fill_to(100));
    }

    #[test]
    fn times_convert_both_ways() {
        assert_eq!(48000, to_frames(10_000_000));
        assert_eq!(10_000_000, to_ticks(48000));
    }
}
