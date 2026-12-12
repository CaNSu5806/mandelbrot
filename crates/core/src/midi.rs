//! Format-independent performance events, MIDI 1.0 decoding, and the bounded
//! per-block event buffer the adapters fill.
//!
//! The adapters translate CLAP and VST3 events into [`EventKind`]; the note
//! and controller logic itself lives in [`crate::voice`] and exists once.

use crate::params::{ParamId, PARAM_COUNT};

/// MIDI channels.
pub const CHANNELS: usize = 16;
/// Events admitted per processing block, automation included. A block that
/// carries more is an overflow (see [`EventBuffer`] and `Engine::process_block`).
pub const MAX_EVENTS: usize = 4096;
/// Buckets of the event sort: one per sample position of the largest block (8192), plus one.
pub const SORT_BUCKETS: usize = 8193;
/// Pitch-bend range in semitones, fixed (no RPN negotiation).
pub const BEND_RANGE: f64 = 2.0;

/// Wildcard or "not provided" for a channel, key or note ID.
pub const ANY: i32 = -1;

/// Address of the notes an off or choke applies to. `-1` in `channel` or
/// `key` matches every channel or key; `-1` in `note_id` means "no ID".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteAddr {
    pub channel: i16,
    pub key: i16,
    pub note_id: i32,
}

impl NoteAddr {
    /// Channel and key, no note ID (MIDI 1.0).
    pub const fn key(channel: u8, key: u8) -> NoteAddr {
        NoteAddr { channel: channel as i16, key: key as i16, note_id: ANY }
    }

    /// Checked constructor for protocol values: `None` unless each field is
    /// a valid value or the wildcard `-1`.
    pub fn checked(channel: i32, key: i32, note_id: i32) -> Option<NoteAddr> {
        let channel_ok = channel == ANY || (0..CHANNELS as i32).contains(&channel);
        let key_ok = key == ANY || (0..128).contains(&key);
        (channel_ok && key_ok && note_id >= ANY).then_some(NoteAddr { channel: channel as i16, key: key as i16, note_id })
    }

    /// `true` if each field is a valid value or the wildcard (what
    /// [`checked`](Self::checked) produces).
    #[inline]
    pub fn is_valid(&self) -> bool {
        (ANY as i16..CHANNELS as i16).contains(&self.channel) && (ANY as i16..128).contains(&self.key) && self.note_id >= ANY
    }

    /// `true` when both channel and key are given: the address of one key.
    #[inline]
    pub fn is_one_key(&self) -> bool {
        self.channel >= 0 && self.key >= 0
    }

    /// `true` if a note on `channel`/`key` with `note_id` falls under this address.
    #[inline]
    pub fn matches(&self, channel: u8, key: u8, note_id: i32) -> bool {
        (self.channel < 0 || self.channel == channel as i16)
            && (self.key < 0 || self.key == key as i16)
            && (self.note_id < 0 || self.note_id == note_id)
    }
}

/// One performance or automation event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// A key goes down. `note_id` is `-1` when the protocol gave none.
    /// `velocity` is `0..=1`; zero is a valid (silent-level) note-on here,
    /// the MIDI 1.0 "velocity 0 means off" rule is applied in [`decode_midi1`].
    NoteOn { channel: u8, key: u8, note_id: i32, velocity: f32 },
    /// A key goes up (subject to the sustain pedal).
    NoteOff { addr: NoteAddr },
    /// Stop the addressed notes at once (64-sample de-click), pedal or not.
    NoteChoke { addr: NoteAddr },
    /// Host automation of a patch parameter, plain units.
    Param { id: ParamId, plain: f64 },
    /// Channel pitch bend, `-1..=1` of ±2 semitones.
    PitchBend { channel: u8, value: f32 },
    /// Sustain pedal (CC64 >= 64 is down).
    Sustain { channel: u8, down: bool },
    /// CC123: key-up for every held note of the channel (the pedal still holds them).
    AllNotesOff { channel: u8 },
    /// CC120: silence the channel at once (64-sample de-click).
    AllSoundOff { channel: u8 },
    /// CC121: bend to centre, pedal up (releasing what it held).
    ResetControllers { channel: u8 },
}

impl EventKind {
    /// `true` if the engine admits this event: channels below 16, keys below
    /// 128, note IDs of `-1` or more, finite velocity and bend. The checked
    /// constructors only build such events; the engine checks again and
    /// counts what fails (an event built by hand, a corrupted one).
    #[inline]
    pub fn is_well_formed(&self) -> bool {
        let channel_ok = |c: u8| (c as usize) < CHANNELS;
        match *self {
            EventKind::NoteOn { channel, key, note_id, velocity } => {
                channel_ok(channel) && key < 128 && note_id >= ANY && velocity.is_finite()
            }
            EventKind::NoteOff { addr } | EventKind::NoteChoke { addr } => addr.is_valid(),
            EventKind::Param { .. } => true,
            EventKind::PitchBend { channel, value } => channel_ok(channel) && value.is_finite(),
            EventKind::Sustain { channel, .. }
            | EventKind::AllNotesOff { channel }
            | EventKind::AllSoundOff { channel }
            | EventKind::ResetControllers { channel } => channel_ok(channel),
        }
    }

    /// Checked note-on from protocol values: `None` for an out-of-range
    /// channel or key, an invalid note ID or a non-finite velocity. A finite
    /// velocity outside `0..=1` is clamped.
    pub fn note_on(channel: i32, key: i32, note_id: i32, velocity: f64) -> Option<EventKind> {
        if !(0..CHANNELS as i32).contains(&channel) || !(0..128).contains(&key) || note_id < ANY || !velocity.is_finite() {
            return None;
        }
        Some(EventKind::NoteOn { channel: channel as u8, key: key as u8, note_id, velocity: velocity.clamp(0.0, 1.0) as f32 })
    }

    /// Checked note-off; wildcards allowed.
    pub fn note_off(channel: i32, key: i32, note_id: i32) -> Option<EventKind> {
        NoteAddr::checked(channel, key, note_id).map(|addr| EventKind::NoteOff { addr })
    }

    /// Checked choke; wildcards allowed.
    pub fn note_choke(channel: i32, key: i32, note_id: i32) -> Option<EventKind> {
        NoteAddr::checked(channel, key, note_id).map(|addr| EventKind::NoteChoke { addr })
    }

    /// Checked automation: `None` for a non-finite value (ignored, TDD §3.2).
    pub fn param(id: ParamId, plain: f64) -> Option<EventKind> {
        plain.is_finite().then_some(EventKind::Param { id, plain })
    }

    /// Checked pitch bend: `value` in `-1..=1` (clamped), `None` if not finite.
    pub fn pitch_bend(channel: i32, value: f64) -> Option<EventKind> {
        ((0..CHANNELS as i32).contains(&channel) && value.is_finite())
            .then(|| EventKind::PitchBend { channel: channel as u8, value: value.clamp(-1.0, 1.0) as f32 })
    }

    /// `true` for automation, `false` for performance events.
    #[inline]
    pub fn is_param(&self) -> bool {
        matches!(self, EventKind::Param { .. })
    }
}

/// An event with its sample offset inside the block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedEvent {
    pub offset: u32,
    pub kind: EventKind,
}

/// Decodes one MIDI 1.0 channel message. Supported: note on (velocity 0 is
/// a note-off), note off, pitch bend (14 bit, ±2 semitones), CC64 sustain,
/// CC120, CC121, CC123. Everything else (aftertouch, program change, other
/// controllers, system messages) returns `None` and is ignored by design.
pub fn decode_midi1(data: [u8; 3]) -> Option<EventKind> {
    let status = data[0];
    if status < 0x80 || status >= 0xF0 {
        return None;
    }
    let channel = status & 0x0F;
    // Data bytes have the top bit clear; a set bit is a malformed message.
    let (d1, d2) = (data[1], data[2]);
    if d1 > 127 || d2 > 127 {
        return None;
    }
    match status & 0xF0 {
        0x90 if d2 > 0 => Some(EventKind::NoteOn { channel, key: d1, note_id: ANY, velocity: d2 as f32 / 127.0 }),
        0x90 | 0x80 => Some(EventKind::NoteOff { addr: NoteAddr::key(channel, d1) }),
        0xE0 => {
            let raw = ((d2 as i32) << 7 | d1 as i32) - 8192;
            // 8191 steps up, 8192 down: both ends reach exactly ±1.
            let value = if raw >= 0 { raw as f32 / 8191.0 } else { raw as f32 / 8192.0 };
            Some(EventKind::PitchBend { channel, value })
        }
        0xB0 => match d1 {
            64 => Some(EventKind::Sustain { channel, down: d2 >= 64 }),
            120 => Some(EventKind::AllSoundOff { channel }),
            121 => Some(EventKind::ResetControllers { channel }),
            123 => Some(EventKind::AllNotesOff { channel }),
            _ => None,
        },
        _ => None,
    }
}

/// The events of one block, in a buffer of fixed capacity [`MAX_EVENTS`].
///
/// Adapters fill it on the audio thread; nothing here allocates after
/// [`EventBuffer::new`]. Pushing more than the capacity does not grow the
/// buffer: the block is marked as overflowed and only the final value of
/// each automated parameter is kept, so the patch still ends the block where
/// the host left it (the engine then silences the block and drops every
/// note; see `Engine::process_block`).
#[derive(Debug)]
pub struct EventBuffer {
    events: Vec<TimedEvent>,
    /// Scratch for [`sort_by_offset`](Self::sort_by_offset).
    scratch: Vec<TimedEvent>,
    counts: Box<[u32]>,
    overflowed: bool,
    finals: [Option<f64>; PARAM_COUNT],
    malformed: u32,
}

impl Default for EventBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBuffer {
    /// Allocates the buffer. Not for the audio thread.
    pub fn new() -> EventBuffer {
        EventBuffer {
            events: Vec::with_capacity(MAX_EVENTS),
            scratch: Vec::with_capacity(MAX_EVENTS),
            counts: vec![0; SORT_BUCKETS].into_boxed_slice(),
            overflowed: false,
            finals: [None; PARAM_COUNT],
            malformed: 0,
        }
    }

    /// Empties the buffer for the next block. No allocation or deallocation.
    #[inline]
    pub fn clear(&mut self) {
        self.events.clear();
        self.overflowed = false;
        self.finals = [None; PARAM_COUNT];
        self.malformed = 0;
    }

    /// Adds an event. Never allocates; beyond [`MAX_EVENTS`] the block
    /// becomes an overflow block.
    #[inline]
    pub fn push(&mut self, offset: u32, kind: EventKind) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(TimedEvent { offset, kind });
        } else {
            self.overflowed = true;
            if let EventKind::Param { id, plain } = kind {
                self.finals[id.index()] = Some(plain);
            }
        }
    }

    /// Adds the result of a checked constructor; `None` (a malformed
    /// protocol event) is counted and dropped.
    #[inline]
    pub fn push_checked(&mut self, offset: u32, kind: Option<EventKind>) {
        match kind {
            Some(kind) => self.push(offset, kind),
            None => self.malformed = self.malformed.saturating_add(1),
        }
    }

    /// Counts one malformed protocol event that could not be represented.
    #[inline]
    pub fn count_malformed(&mut self) {
        self.malformed = self.malformed.saturating_add(1);
    }

    /// Orders the events by sample offset, keeping the push order of events
    /// that share an offset (a stable counting sort over the block's sample
    /// positions). For protocols that deliver several streams (VST3: one
    /// queue per parameter plus the event list). Linear in the number of
    /// events plus [`SORT_BUCKETS`]; uses only memory allocated in
    /// [`EventBuffer::new`]. Offsets past the largest block share the last
    /// bucket, in push order.
    pub fn sort_by_offset(&mut self) {
        // Already ordered is the common case and costs one pass.
        if self.events.windows(2).all(|w| w[0].offset <= w[1].offset) {
            return;
        }
        let bucket = |e: &TimedEvent| (e.offset as usize).min(SORT_BUCKETS - 1);
        self.counts.fill(0);
        for e in self.events.iter() {
            self.counts[bucket(e)] += 1;
        }
        // Prefix sums: where each bucket starts.
        let mut start = 0u32;
        for c in self.counts.iter_mut() {
            let n = *c;
            *c = start;
            start += n;
        }
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.events);
        for e in self.scratch.iter() {
            let slot = &mut self.counts[bucket(e)];
            self.events[*slot as usize] = *e;
            *slot += 1;
        }
    }

    #[inline]
    pub fn events(&self) -> &[TimedEvent] {
        &self.events
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// `true` if more than [`MAX_EVENTS`] events were pushed.
    #[inline]
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Final values of parameters automated beyond the capacity.
    #[inline]
    pub fn overflow_finals(&self) -> &[Option<f64>; PARAM_COUNT] {
        &self.finals
    }

    /// Malformed protocol events dropped while filling.
    #[inline]
    pub fn malformed(&self) -> u32 {
        self.malformed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi1_notes_follow_the_velocity_zero_rule() {
        assert_eq!(decode_midi1([0x90, 60, 127]), Some(EventKind::NoteOn { channel: 0, key: 60, note_id: ANY, velocity: 1.0 }));
        assert_eq!(decode_midi1([0x93, 61, 1]), Some(EventKind::NoteOn { channel: 3, key: 61, note_id: ANY, velocity: 1.0 / 127.0 }));
        assert_eq!(
            decode_midi1([0x9F, 62, 0]),
            Some(EventKind::NoteOff { addr: NoteAddr::key(15, 62) }),
            "note-on velocity 0 is a note-off"
        );
        assert_eq!(decode_midi1([0x82, 63, 99]), Some(EventKind::NoteOff { addr: NoteAddr::key(2, 63) }));
    }

    #[test]
    fn midi1_controllers_and_bend() {
        assert_eq!(decode_midi1([0xB1, 64, 63]), Some(EventKind::Sustain { channel: 1, down: false }));
        assert_eq!(decode_midi1([0xB1, 64, 64]), Some(EventKind::Sustain { channel: 1, down: true }));
        assert_eq!(decode_midi1([0xB1, 64, 127]), Some(EventKind::Sustain { channel: 1, down: true }));
        assert_eq!(decode_midi1([0xB2, 120, 0]), Some(EventKind::AllSoundOff { channel: 2 }));
        assert_eq!(decode_midi1([0xB2, 121, 0]), Some(EventKind::ResetControllers { channel: 2 }));
        assert_eq!(decode_midi1([0xB2, 123, 0]), Some(EventKind::AllNotesOff { channel: 2 }));
        assert_eq!(decode_midi1([0xE0, 0x00, 0x40]), Some(EventKind::PitchBend { channel: 0, value: 0.0 }));
        assert_eq!(decode_midi1([0xE5, 0x7F, 0x7F]), Some(EventKind::PitchBend { channel: 5, value: 1.0 }));
        assert_eq!(decode_midi1([0xE5, 0x00, 0x00]), Some(EventKind::PitchBend { channel: 5, value: -1.0 }));
    }

    #[test]
    fn unsupported_and_malformed_midi_is_ignored() {
        for data in [
            [0xB0, 1, 64],     // mod wheel
            [0xB0, 7, 100],    // volume
            [0xC0, 5, 0],      // program change
            [0xD0, 64, 0],     // channel pressure
            [0xA0, 60, 64],    // poly pressure
            [0xF8, 0, 0],      // clock
            [0xF0, 1, 2],      // sysex start
            [0x45, 60, 100],   // not a status byte
            [0x90, 0x80, 100], // data byte with the top bit set
            [0x90, 60, 0xFF],
            [0xE0, 0xFF, 0],
        ] {
            assert_eq!(decode_midi1(data), None, "{data:02X?}");
        }
    }

    #[test]
    fn checked_constructors_reject_malformed_protocol_values() {
        assert!(EventKind::note_on(0, 60, -1, 0.5).is_some());
        assert_eq!(EventKind::note_on(0, 60, 7, 3.0), Some(EventKind::NoteOn { channel: 0, key: 60, note_id: 7, velocity: 1.0 }));
        assert_eq!(EventKind::note_on(0, 60, 7, -3.0), Some(EventKind::NoteOn { channel: 0, key: 60, note_id: 7, velocity: 0.0 }));
        for (c, k, id, v) in [(16, 60, -1, 0.5), (-1, 60, -1, 0.5), (0, 128, -1, 0.5), (0, -1, -1, 0.5), (0, 60, -2, 0.5)] {
            assert_eq!(EventKind::note_on(c, k, id, v), None, "{c} {k} {id}");
        }
        assert_eq!(EventKind::note_on(0, 60, -1, f64::NAN), None);
        assert_eq!(EventKind::note_on(0, 60, -1, f64::INFINITY), None);
        assert!(EventKind::note_off(-1, -1, -1).is_some(), "wildcards are valid for off");
        assert!(EventKind::note_off(3, -1, 9).is_some());
        assert_eq!(EventKind::note_off(16, 60, -1), None);
        assert_eq!(EventKind::note_off(0, 128, -1), None);
        assert_eq!(EventKind::note_choke(0, 60, -2), None);
        assert_eq!(EventKind::param(ParamId::Ratio, f64::NAN), None);
        assert!(EventKind::param(ParamId::Ratio, 99.0).is_some(), "finite out-of-range automation is clamped later, not dropped");
        assert_eq!(EventKind::pitch_bend(0, 5.0), Some(EventKind::PitchBend { channel: 0, value: 1.0 }));
        assert_eq!(EventKind::pitch_bend(16, 0.0), None);
        assert_eq!(EventKind::pitch_bend(0, f64::NAN), None);
    }

    #[test]
    fn address_matching_honours_wildcards() {
        let one = NoteAddr::key(2, 60);
        assert!(one.is_one_key());
        assert!(one.matches(2, 60, 5) && one.matches(2, 60, -1));
        assert!(!one.matches(3, 60, 5) && !one.matches(2, 61, 5));
        let by_id = NoteAddr::checked(-1, -1, 9).unwrap();
        assert!(!by_id.is_one_key());
        assert!(by_id.matches(0, 1, 9) && by_id.matches(15, 127, 9) && !by_id.matches(0, 1, 8) && !by_id.matches(0, 1, -1));
        let channel = NoteAddr::checked(4, -1, -1).unwrap();
        assert!(channel.matches(4, 0, 3) && !channel.matches(5, 0, 3));
        let everything = NoteAddr::checked(-1, -1, -1).unwrap();
        assert!(everything.matches(7, 7, 7));
    }

    #[test]
    fn buffer_is_bounded_and_keeps_final_automation_on_overflow() {
        let mut b = EventBuffer::new();
        let capacity = b.events.capacity();
        for i in 0..MAX_EVENTS {
            b.push(i as u32 % 64, EventKind::Param { id: ParamId::Ratio, plain: 1.5 });
        }
        assert!(!b.overflowed() && b.len() == MAX_EVENTS);
        b.push(3, EventKind::Param { id: ParamId::Decay, plain: 0.25 });
        b.push(4, EventKind::NoteOn { channel: 0, key: 60, note_id: ANY, velocity: 1.0 });
        b.push(5, EventKind::Param { id: ParamId::Decay, plain: 0.75 });
        assert!(b.overflowed());
        assert_eq!(b.len(), MAX_EVENTS, "nothing is stored past the limit");
        assert_eq!(b.events.capacity(), capacity, "the buffer never grows");
        assert_eq!(b.overflow_finals()[ParamId::Decay.index()], Some(0.75), "the last value wins");
        assert_eq!(b.overflow_finals()[ParamId::Ratio.index()], None);
        b.push_checked(0, None);
        b.count_malformed();
        assert_eq!(b.malformed(), 2);
        b.clear();
        assert!(b.is_empty() && !b.overflowed() && b.malformed() == 0);
        assert_eq!(b.overflow_finals(), &[None; PARAM_COUNT]);
        assert_eq!(b.events.capacity(), capacity);
    }

    #[test]
    fn sorting_is_stable_for_equal_offsets() {
        let mut b = EventBuffer::new();
        let ev = |k: u8| EventKind::NoteOn { channel: 0, key: k, note_id: ANY, velocity: 1.0 };
        for (offset, key) in [(5, 0), (1, 1), (5, 2), (0, 3), (1, 4), (5, 5), (0, 6), (9_000_000, 7), (8192, 8), (20_000, 9)] {
            b.push(offset, ev(key));
        }
        b.sort_by_offset();
        let order = |b: &EventBuffer| -> Vec<(u32, u8)> {
            b.events()
                .iter()
                .map(|e| match e.kind {
                    EventKind::NoteOn { key, .. } => (e.offset, key),
                    _ => unreachable!(),
                })
                .collect()
        };
        // Offsets at or past 8192 (outside any block) keep their push order at the end.
        assert_eq!(order(&b), vec![(0, 3), (0, 6), (1, 1), (1, 4), (5, 0), (5, 2), (5, 5), (9_000_000, 7), (8192, 8), (20_000, 9)]);
        // A full buffer of interleaved streams: equal to the standard library's stable sort, without allocating.
        let mut b = EventBuffer::new();
        let (events_cap, scratch_cap) = (b.events.capacity(), b.scratch.capacity());
        let mut state = 12345u32;
        for i in 0..MAX_EVENTS {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            b.push((state >> 20) % 8192, ev((i % 128) as u8));
        }
        let mut want = b.events().to_vec();
        want.sort_by_key(|e| e.offset);
        b.sort_by_offset();
        assert_eq!(b.events(), &want[..]);
        assert_eq!((b.events.capacity(), b.scratch.capacity()), (events_cap, scratch_cap), "sorting never grows a buffer");
        // Sorting an already sorted or empty buffer changes nothing.
        b.sort_by_offset();
        assert_eq!(b.events(), &want[..]);
        b.clear();
        b.sort_by_offset();
        assert!(b.is_empty());
    }
}
