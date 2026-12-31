//! Decoder of a `heatshrink` stream, one byte at a time.
//!
//! The stream is a sequence of tokens. A `1` bit starts a literal byte. A `0`
//! bit starts a back-reference: a distance in the window, then a length. The
//! bits are read from the most significant one.

use crate::PatchError;

/// The part of the current token that the decoder needs next.
#[derive(Clone, Copy)]
enum State {
    Tag,
    Literal,
    Distance,
    Length { distance: u16 },
    Copy { distance: u16, left: u16 },
}

pub(crate) struct Heatshrink {
    window_bits: u8,
    lookahead_bits: u8,
    state: State,
    /// Input bits that are not consumed, in the low `count` bits.
    bits: u32,
    count: u8,
    /// Position of the next byte in the window.
    head: usize,
}

impl Heatshrink {
    /// Reads the byte that holds the window and lookahead sizes, and clears
    /// the part of `window` that the stream uses.
    pub(crate) fn new(header: u8, window: &mut [u8]) -> Result<Self, PatchError> {
        let window_bits = (header >> 4) + 4;
        let lookahead_bits = (header & 0x0f) + 3;
        if window_bits > 15 || lookahead_bits >= window_bits {
            return Err(PatchError::HeatshrinkHeader(header));
        }
        let size = 1 << window_bits;
        window
            .get_mut(..size)
            .ok_or(PatchError::WindowTooSmall { needed: size })?
            .fill(0);
        Ok(Self {
            window_bits,
            lookahead_bits,
            state: State::Tag,
            bits: 0,
            count: 0,
            head: 0,
        })
    }

    /// Returns the next `count` bits, `count` at most 15, or `None` if `input`
    /// is exhausted. The bits that it read stay for the next call.
    fn take(&mut self, count: u8, input: &mut &[u8]) -> Option<u16> {
        while self.count < count {
            let (&byte, rest) = input.split_first()?;
            *input = rest;
            self.bits = (self.bits << 8) | u32::from(byte);
            self.count += 8;
        }
        self.count -= count;
        Some(((self.bits >> self.count) & ((1 << count) - 1)) as u16)
    }

    /// Returns the next decompressed byte, or `None` if it needs more input.
    pub(crate) fn next(&mut self, window: &mut [u8], input: &mut &[u8]) -> Option<u8> {
        // `new` checked that the window holds this many bytes.
        let mask = (1usize << self.window_bits) - 1;
        loop {
            let byte = match self.state {
                State::Tag => {
                    self.state = if self.take(1, input)? == 1 {
                        State::Literal
                    } else {
                        State::Distance
                    };
                    continue;
                }
                State::Literal => {
                    let byte = self.take(8, input)? as u8;
                    self.state = State::Tag;
                    byte
                }
                State::Distance => {
                    let distance = self.take(self.window_bits, input)? + 1;
                    self.state = State::Length { distance };
                    continue;
                }
                State::Length { distance } => {
                    let left = self.take(self.lookahead_bits, input)? + 1;
                    self.state = State::Copy { distance, left };
                    continue;
                }
                State::Copy { distance, left } => {
                    let from = self.head.wrapping_sub(usize::from(distance)) & mask;
                    let byte = window.get(from).copied().unwrap_or(0);
                    self.state = match left - 1 {
                        0 => State::Tag,
                        left => State::Copy { distance, left },
                    };
                    byte
                }
            };
            if let Some(slot) = window.get_mut(self.head & mask) {
                *slot = byte;
            }
            self.head = self.head.wrapping_add(1);
            return Some(byte);
        }
    }

    /// Whether the stream can end here: no byte is left to produce, and the
    /// bits left in the last input byte are the zero padding of the encoder.
    pub(crate) fn is_finished(&self) -> bool {
        matches!(self.state, State::Tag) && self.bits & ((1 << self.count) - 1) == 0
    }
}
