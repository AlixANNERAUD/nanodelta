use core::fmt;

/// Why a patch is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatchError {
    /// The patch type is not `sequential`. The value is the high half of the
    /// first byte: `1` is `in-place` and `2` is `hdiffpatch`.
    PatchType(u8),
    /// The compression is not supported: `1` is `lzma`, `2` is `crle`, `3` is
    /// `bz2`, `4` is `heatshrink`, `5` is `zstd` and `6` is `lz4`.
    Compression(u8),
    /// The patch uses a data format, the value of `--data-format`.
    DataFormat(u32),
    /// The window and lookahead sizes of the `heatshrink` stream are invalid.
    HeatshrinkHeader(u8),
    /// The `heatshrink` window of the patch is larger than the window buffer.
    WindowTooSmall {
        /// Size of the window buffer that the patch needs, in bytes.
        needed: usize,
    },
    /// A size field is too long, too large or negative.
    Size,
    /// The new image is larger than [`Config::max_new_size`](crate::Config).
    NewImageTooLarge {
        /// Size of the new image in the patch header.
        size: u32,
    },
    /// A segment of the patch is longer than the rest of the new image.
    SegmentTooLong,
    /// The patch reads outside the old image.
    OldImageOutOfRange,
    /// Too many groups of segments in a row add no byte to the new image.
    NoProgress,
    /// Data follows the end of the patch.
    TrailingData,
    /// The patch ended before the new image was complete.
    Incomplete,
}

impl fmt::Display for PatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PatchType(value) => write!(formatter, "patch type {value} is not supported"),
            Self::Compression(value) => write!(formatter, "compression {value} is not supported"),
            Self::DataFormat(value) => write!(formatter, "data format {value} is not supported"),
            Self::HeatshrinkHeader(value) => {
                write!(formatter, "heatshrink header {value:#04x} is invalid")
            }
            Self::WindowTooSmall { needed } => {
                write!(formatter, "the window buffer needs {needed} bytes")
            }
            Self::Size => formatter.write_str("a size field of the patch is invalid"),
            Self::NewImageTooLarge { size } => {
                write!(formatter, "the new image of {size} bytes is too large")
            }
            Self::SegmentTooLong => formatter.write_str("a segment is longer than the new image"),
            Self::OldImageOutOfRange => {
                formatter.write_str("the patch reads outside the old image")
            }
            Self::NoProgress => formatter.write_str("too many segments add no byte"),
            Self::TrailingData => formatter.write_str("data follows the end of the patch"),
            Self::Incomplete => formatter.write_str("the patch ends too early"),
        }
    }
}

impl core::error::Error for PatchError {}

/// Why [`Patcher::new`](crate::Patcher::new) refuses its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetupError {
    /// [`Config::old_size`](crate::Config) is larger than the old flash.
    OldSize,
    /// [`Config::max_new_size`](crate::Config), rounded up to an erase block,
    /// is larger than the new flash.
    NewCapacity,
    /// The page is empty, or its size is not a multiple of the write size and
    /// of the read size of the new flash.
    PageSize,
}

impl fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::OldSize => "the old image is larger than its flash",
            Self::NewCapacity => "the new flash is too small for the maximum size",
            Self::PageSize => "the page size does not fit the new flash",
        })
    }
}

impl core::error::Error for SetupError {}

/// An error of [`Patcher`](crate::Patcher). `O` is the error of the old flash
/// and `N` the error of the new flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error<O, N> {
    /// An argument of `new` is invalid.
    Setup(SetupError),
    /// The patch is refused.
    Patch(PatchError),
    /// A read of the old flash failed.
    OldRead(O),
    /// An erase of the new flash failed.
    Erase(N),
    /// A write to the new flash failed.
    Write(N),
    /// A read of the new flash, to verify it, failed.
    Verify(N),
    /// The new image does not have the expected SHA-256. Do not start it.
    HashMismatch,
    /// An earlier call failed or did not complete. The patcher is not usable.
    Failed,
}

impl<O, N> From<SetupError> for Error<O, N> {
    fn from(error: SetupError) -> Self {
        Self::Setup(error)
    }
}

impl<O, N> From<PatchError> for Error<O, N> {
    fn from(error: PatchError) -> Self {
        Self::Patch(error)
    }
}

impl<O: fmt::Debug, N: fmt::Debug> fmt::Display for Error<O, N> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(error) => error.fmt(formatter),
            Self::Patch(error) => error.fmt(formatter),
            Self::OldRead(error) => write!(formatter, "read of the old flash: {error:?}"),
            Self::Erase(error) => write!(formatter, "erase of the new flash: {error:?}"),
            Self::Write(error) => write!(formatter, "write to the new flash: {error:?}"),
            Self::Verify(error) => write!(formatter, "read of the new flash: {error:?}"),
            Self::HashMismatch => formatter.write_str("the SHA-256 of the new image is wrong"),
            Self::Failed => formatter.write_str("an earlier call failed"),
        }
    }
}

impl<O: fmt::Debug, N: fmt::Debug> core::error::Error for Error<O, N> {}
