//! The decoder, without input and output.
//!
//! [`Decoder::step`] consumes patch bytes until it needs the caller: more
//! input, bytes of the old image, or room in the page. The blocking and the
//! asynchronous patchers do these requests with their flash traits, so there
//! is only one decoder.
//!
//! A `sequential` patch is:
//!
//! 1. one byte: the patch type and the compression;
//! 2. the size of the new image;
//! 3. a compressed stream: the size of the data format section (zero here),
//!    then, until the new image is complete, a difference size, the difference
//!    bytes, an extra size, the extra bytes and an adjustment of the position
//!    in the old image.

#[cfg(feature = "heatshrink")]
use crate::heatshrink::Heatshrink;
use crate::{Config, PatchError, SetupError};

const COMPRESSION_NONE: u8 = 0;
#[cfg(feature = "heatshrink")]
const COMPRESSION_HEATSHRINK: u8 = 4;

/// Groups of segments that can add no byte to the new image, in addition to one
/// for each 8 bytes of the image. Without a limit, a small patch can keep the
/// decoder busy for a long time without output.
///
/// `bsdiff` writes long runs of such groups on repetitive images. But it writes a
/// group, empty or not, only after a new match of more than 8 bytes, and then it
/// searches after that match. It thus writes at most one group for each 9 bytes
/// of the new image, plus one, which is below this limit.
const GROUPS_WITHOUT_OUTPUT: u32 = 64;

/// Size of the block for reads of an old flash with a read size above 1.
pub(crate) const BLOCK: usize = 64;

/// What the patcher must do before the next [`Decoder::step`].
pub(crate) enum Step {
    /// The input is consumed.
    NeedInput,
    /// Read `len` bytes of the old image at `offset` into
    /// [`Decoder::old_buffer`], then call [`Decoder::old_read`].
    ReadOld { offset: u32, len: usize },
    /// The page is full: write it, then call [`Decoder::page_written`].
    WritePage,
    /// The patch is complete.
    Done,
}

/// Sizes of the two flashes.
pub(crate) struct Geometry {
    pub(crate) old_capacity: usize,
    pub(crate) new_capacity: usize,
    pub(crate) new_read_size: usize,
    pub(crate) new_write_size: usize,
    pub(crate) new_erase_size: usize,
}

/// A variable-length integer: the first byte holds a continuation bit, a sign
/// bit and 6 bits of the value. Each next byte holds a continuation bit and 7
/// bits.
#[derive(Clone, Copy, Default)]
struct Integer {
    value: u64,
    shift: u8,
    negative: bool,
}

impl Integer {
    /// Returns the integer when `byte` is its last one.
    fn push(&mut self, byte: u8) -> Result<Option<i64>, PatchError> {
        if self.shift == 0 {
            self.value = u64::from(byte & 0x3f);
            self.negative = byte & 0x40 != 0;
            self.shift = 6;
        } else {
            // Five bytes hold 34 bits, more than any valid field needs.
            if self.shift > 27 {
                return Err(PatchError::Size);
            }
            self.value |= u64::from(byte & 0x7f) << self.shift;
            self.shift += 7;
        }
        if byte & 0x80 != 0 {
            return Ok(None);
        }
        let value = self.value as i64;
        let value = if self.negative { -value } else { value };
        *self = Self::default();
        Ok(Some(value))
    }
}

/// The patch bytes after decompression.
enum Stream {
    Plain,
    #[cfg(feature = "heatshrink")]
    Heatshrink(Heatshrink),
}

impl Stream {
    fn next(&mut self, window: &mut [u8], input: &mut &[u8]) -> Option<u8> {
        match self {
            Self::Plain => {
                let _ = window;
                take_byte(input)
            }
            #[cfg(feature = "heatshrink")]
            Self::Heatshrink(heatshrink) => heatshrink.next(window, input),
        }
    }

    fn is_finished(&self) -> bool {
        match self {
            Self::Plain => true,
            #[cfg(feature = "heatshrink")]
            Self::Heatshrink(heatshrink) => heatshrink.is_finished(),
        }
    }
}

fn take_byte(input: &mut &[u8]) -> Option<u8> {
    let (&byte, rest) = input.split_first()?;
    *input = rest;
    Some(byte)
}

/// The part of the patch that comes next.
#[derive(Clone, Copy)]
enum State {
    Header,
    NewSize {
        compression: u8,
    },
    /// The start of the compressed stream. An empty new image can omit it.
    Stream {
        compression: u8,
    },
    #[cfg(feature = "heatshrink")]
    HeatshrinkHeader,
    DataFormatSize,
    DataFormat,
    DiffSize,
    Diff {
        left: u32,
    },
    ExtraSize,
    Extra {
        left: u32,
    },
    Adjustment,
    Done,
}

pub(crate) struct Decoder<'a> {
    config: Config,
    window: &'a mut [u8],
    pub(crate) page: &'a mut [u8],
    state: State,
    stream: Stream,
    integer: Integer,
    /// Size of the new image, from the patch header.
    size: u32,
    /// Bytes of the new image in flash.
    written: u32,
    /// Bytes of the new image in the page.
    fill: usize,
    /// Position in the old image.
    position: u32,
    /// Old bytes after `fill` in the page, which wait for their difference.
    old_bytes: usize,
    /// Bytes of the new flash that are erased.
    erased: u32,
    /// Value of `remaining` at the end of the last group of segments.
    group_remaining: u32,
    /// Groups of segments that added no byte to the new image.
    groups_without_output: u32,
    /// Set during each call, and left set if the call does not succeed.
    failed: bool,
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(
        config: Config,
        window: &'a mut [u8],
        page: &'a mut [u8],
        geometry: Geometry,
    ) -> Result<Self, SetupError> {
        if config.old_size as usize > geometry.old_capacity {
            return Err(SetupError::OldSize);
        }
        let erased_size = (config.max_new_size as usize)
            .checked_next_multiple_of(geometry.new_erase_size)
            .filter(|size| *size <= geometry.new_capacity && u32::try_from(*size).is_ok());
        if erased_size.is_none() {
            return Err(SetupError::NewCapacity);
        }
        let fits = |unit| page.len().checked_rem(unit) == Some(0);
        if page.is_empty() || !fits(geometry.new_write_size) || !fits(geometry.new_read_size) {
            return Err(SetupError::PageSize);
        }
        Ok(Self {
            config,
            window,
            page,
            state: State::Header,
            stream: Stream::Plain,
            integer: Integer::default(),
            size: 0,
            written: 0,
            fill: 0,
            position: 0,
            old_bytes: 0,
            erased: 0,
            group_remaining: 0,
            groups_without_output: 0,
            failed: false,
        })
    }

    /// Starts a call. It refuses it if an earlier one did not succeed.
    pub(crate) fn begin(&mut self) -> bool {
        !core::mem::replace(&mut self.failed, true)
    }

    /// Ends a call that succeeded.
    pub(crate) fn end(&mut self) {
        self.failed = false;
    }

    /// Bytes of the new image that are not in flash and not in the page.
    fn remaining(&self) -> u32 {
        self.size
            .saturating_sub(self.written)
            .saturating_sub(self.fill as u32)
    }

    /// Reads an integer from the decompressed stream.
    fn integer(&mut self, input: &mut &[u8]) -> Result<Option<i64>, PatchError> {
        while let Some(byte) = self.stream.next(self.window, input) {
            if let Some(value) = self.integer.push(byte)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// Reads a size, which is not negative.
    fn size_field(&mut self, input: &mut &[u8]) -> Result<Option<u32>, PatchError> {
        self.integer(input)?
            .map(|value| u32::try_from(value).map_err(|_| PatchError::Size))
            .transpose()
    }

    /// Reads the size of a segment, which fits in the rest of the new image.
    fn segment(&mut self, input: &mut &[u8]) -> Result<Option<u32>, PatchError> {
        match self.size_field(input)? {
            Some(size) if size > self.remaining() => Err(PatchError::SegmentTooLong),
            size => Ok(size),
        }
    }

    /// Counts the groups of segments that add no byte.
    fn end_group(&mut self) -> Result<(), PatchError> {
        let remaining = self.remaining();
        if remaining == self.group_remaining {
            self.groups_without_output = self.groups_without_output.saturating_add(1);
            if self.groups_without_output > self.size / 8 + GROUPS_WITHOUT_OUTPUT {
                return Err(PatchError::NoProgress);
            }
        }
        self.group_remaining = remaining;
        Ok(())
    }

    fn done(&mut self) -> Result<(), PatchError> {
        if !self.stream.is_finished() {
            return Err(PatchError::TrailingData);
        }
        self.state = State::Done;
        Ok(())
    }

    /// Consumes `input` until the patcher has something to do.
    pub(crate) fn step(&mut self, input: &mut &[u8]) -> Result<Step, PatchError> {
        loop {
            match self.state {
                State::Header => {
                    let Some(byte) = take_byte(input) else {
                        return Ok(Step::NeedInput);
                    };
                    // The high bit is padding, which is zero.
                    if byte >> 4 != 0 {
                        return Err(PatchError::PatchType(byte >> 4));
                    }
                    let compression = byte & 0x0f;
                    match compression {
                        COMPRESSION_NONE => {}
                        #[cfg(feature = "heatshrink")]
                        COMPRESSION_HEATSHRINK => {}
                        _ => return Err(PatchError::Compression(compression)),
                    }
                    self.state = State::NewSize { compression };
                }
                State::NewSize { compression } => {
                    // This field is not compressed.
                    let value = loop {
                        let Some(byte) = take_byte(input) else {
                            return Ok(Step::NeedInput);
                        };
                        if let Some(value) = self.integer.push(byte)? {
                            break value;
                        }
                    };
                    let size = u32::try_from(value).map_err(|_| PatchError::Size)?;
                    if size > self.config.max_new_size {
                        return Err(PatchError::NewImageTooLarge { size });
                    }
                    self.size = size;
                    self.group_remaining = size;
                    self.state = State::Stream { compression };
                }
                State::Stream { compression } => {
                    if input.is_empty() {
                        return Ok(Step::NeedInput);
                    }
                    self.state = match compression {
                        #[cfg(feature = "heatshrink")]
                        COMPRESSION_HEATSHRINK => State::HeatshrinkHeader,
                        _ => State::DataFormatSize,
                    };
                }
                #[cfg(feature = "heatshrink")]
                State::HeatshrinkHeader => {
                    let Some(byte) = take_byte(input) else {
                        return Ok(Step::NeedInput);
                    };
                    self.stream = Stream::Heatshrink(Heatshrink::new(byte, self.window)?);
                    self.state = State::DataFormatSize;
                }
                State::DataFormatSize => {
                    let Some(size) = self.size_field(input)? else {
                        return Ok(Step::NeedInput);
                    };
                    self.state = if size == 0 {
                        State::DiffSize
                    } else {
                        State::DataFormat
                    };
                }
                State::DataFormat => {
                    let Some(format) = self.size_field(input)? else {
                        return Ok(Step::NeedInput);
                    };
                    return Err(PatchError::DataFormat(format));
                }
                State::DiffSize => {
                    let Some(left) = self.segment(input)? else {
                        return Ok(Step::NeedInput);
                    };
                    // The whole segment must be in the old image.
                    self.position
                        .checked_add(left)
                        .filter(|end| *end <= self.config.old_size)
                        .ok_or(PatchError::OldImageOutOfRange)?;
                    self.state = State::Diff { left };
                }
                State::Diff { left: 0 } => self.state = State::ExtraSize,
                State::Diff { mut left } => {
                    if self.fill >= self.page.len() {
                        return Ok(Step::WritePage);
                    }
                    if self.old_bytes == 0 {
                        return Ok(Step::ReadOld {
                            offset: self.position,
                            len: (left as usize).min(self.page.len() - self.fill),
                        });
                    }
                    while self.old_bytes > 0 {
                        let Some(difference) = self.stream.next(self.window, input) else {
                            self.state = State::Diff { left };
                            return Ok(Step::NeedInput);
                        };
                        if let Some(byte) = self.page.get_mut(self.fill) {
                            *byte = byte.wrapping_add(difference);
                        }
                        self.fill += 1;
                        self.old_bytes -= 1;
                        left -= 1;
                    }
                    self.state = State::Diff { left };
                }
                State::ExtraSize => {
                    let Some(left) = self.segment(input)? else {
                        return Ok(Step::NeedInput);
                    };
                    self.state = State::Extra { left };
                }
                State::Extra { left: 0 } => self.state = State::Adjustment,
                State::Extra { mut left } => {
                    if self.fill >= self.page.len() {
                        return Ok(Step::WritePage);
                    }
                    while left > 0 {
                        let Some(slot) = self.page.get_mut(self.fill) else {
                            break;
                        };
                        let Some(byte) = self.stream.next(self.window, input) else {
                            self.state = State::Extra { left };
                            return Ok(Step::NeedInput);
                        };
                        *slot = byte;
                        self.fill += 1;
                        left -= 1;
                    }
                    self.state = State::Extra { left };
                }
                State::Adjustment => {
                    let Some(adjustment) = self.integer(input)? else {
                        return Ok(Step::NeedInput);
                    };
                    self.position = i64::from(self.position)
                        .checked_add(adjustment)
                        .and_then(|position| u32::try_from(position).ok())
                        .filter(|position| *position <= self.config.old_size)
                        .ok_or(PatchError::OldImageOutOfRange)?;
                    self.end_group()?;
                    if self.remaining() == 0 {
                        self.done()?;
                    } else {
                        self.state = State::DiffSize;
                    }
                }
                State::Done => {
                    if !input.is_empty() {
                        return Err(PatchError::TrailingData);
                    }
                    return Ok(Step::Done);
                }
            }
        }
    }

    /// Where the bytes of [`Step::ReadOld`] go.
    pub(crate) fn old_buffer(&mut self, len: usize) -> &mut [u8] {
        let end = self.fill.saturating_add(len).min(self.page.len());
        self.page.get_mut(self.fill..end).unwrap_or_default()
    }

    /// The bytes of [`Step::ReadOld`] are in [`Decoder::old_buffer`].
    pub(crate) fn old_read(&mut self, len: usize) {
        self.old_bytes = len;
        // `step` checked that the segment ends in the old image.
        self.position = self.position.saturating_add(len as u32);
    }

    /// Whether the page holds bytes of the new image.
    pub(crate) fn has_page(&self) -> bool {
        self.fill > 0
    }

    /// Pads the page to the write size with `0xFF`, the erased value, and
    /// returns where to write it and its length.
    pub(crate) fn pad_page(&mut self, write_size: usize) -> (u32, usize) {
        let len = self.fill.next_multiple_of(write_size).min(self.page.len());
        if let Some(padding) = self.page.get_mut(self.fill..len) {
            padding.fill(0xff);
        }
        (self.written, len)
    }

    /// The blocks to erase before a write that ends at `end`.
    pub(crate) fn erase_range(&mut self, end: u32, erase_size: usize) -> Option<(u32, u32)> {
        if end <= self.erased {
            return None;
        }
        let from = self.erased;
        // `new` checked that this fits in the new flash and in `u32`.
        self.erased = (end as usize).next_multiple_of(erase_size) as u32;
        Some((from, self.erased))
    }

    pub(crate) fn page_written(&mut self) {
        self.written = self.written.saturating_add(self.fill as u32);
        self.fill = 0;
    }

    /// Size of the new image, if the patch is complete.
    pub(crate) fn complete_size(&self) -> Result<u32, PatchError> {
        match self.state {
            State::Done => Ok(self.size),
            // `bsdiff` writes no stream for an empty new image.
            State::Stream { .. } if self.size == 0 => Ok(0),
            _ => Err(PatchError::Incomplete),
        }
    }

    pub(crate) fn sha256(&self) -> &[u8; 32] {
        &self.config.sha256
    }
}

/// One read of an old flash with a read size above 1, into a block.
pub(crate) struct AlignedRead {
    /// Where to read from.
    pub(crate) offset: u32,
    /// How much to read.
    pub(crate) len: usize,
    /// Bytes at the start of the block that are not wanted.
    pub(crate) skip: usize,
    /// Wanted bytes in the block.
    pub(crate) wanted: usize,
}

/// The first read that gets some of the `len` bytes at `offset`. `read_size`
/// divides [`BLOCK`].
pub(crate) fn aligned_read(offset: u32, len: usize, read_size: usize) -> AlignedRead {
    let skip = offset as usize % read_size;
    let wanted = len.min(BLOCK - skip);
    AlignedRead {
        offset: offset - skip as u32,
        len: (skip + wanted).next_multiple_of(read_size),
        skip,
        wanted,
    }
}
