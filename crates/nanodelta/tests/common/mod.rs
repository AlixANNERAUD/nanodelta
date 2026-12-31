//! Flash in memory, which enforces the rules of a NOR flash.
//!
//! Each test file uses a part of this module.
#![allow(dead_code)]

use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};
use nanodelta::{Config, Error, Patcher, Sha256Hasher};
use sha2::{Digest, Sha256};

pub type Failure = Error<NorFlashErrorKind, NorFlashErrorKind>;

/// Flash with the read size `R`, the write size `W` and the erase size `E`.
pub struct Flash<const R: usize, const W: usize, const E: usize> {
    pub data: Vec<u8>,
    /// Number of operations before each further operation fails.
    pub budget: usize,
    pub erases: usize,
    pub writes: usize,
    /// End of the highest read.
    pub read_end: usize,
}

impl<const R: usize, const W: usize, const E: usize> Flash<R, W, E> {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            budget: usize::MAX,
            erases: 0,
            writes: 0,
            read_end: 0,
        }
    }

    /// Flash that holds `image`, followed by bytes that are not part of it.
    pub fn with_image(image: &[u8]) -> Self {
        let mut data = image.to_vec();
        data.resize(image.len().next_multiple_of(R) + 4 * R, 0x5a);
        Self::new(data)
    }

    /// Flash of at least `size` bytes, which is not erased.
    pub fn dirty(size: usize) -> Self {
        Self::new(vec![0; size.next_multiple_of(E)])
    }

    fn check(
        &mut self,
        offset: usize,
        length: usize,
        unit: usize,
    ) -> Result<(), NorFlashErrorKind> {
        if offset % unit != 0 || length % unit != 0 {
            return Err(NorFlashErrorKind::NotAligned);
        }
        if offset + length > self.data.len() {
            return Err(NorFlashErrorKind::OutOfBounds);
        }
        self.budget = self.budget.checked_sub(1).ok_or(NorFlashErrorKind::Other)?;
        Ok(())
    }
}

impl<const R: usize, const W: usize, const E: usize> ErrorType for Flash<R, W, E> {
    type Error = NorFlashErrorKind;
}

impl<const R: usize, const W: usize, const E: usize> ReadNorFlash for Flash<R, W, E> {
    const READ_SIZE: usize = R;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let offset = offset as usize;
        self.check(offset, bytes.len(), R)?;
        self.read_end = self.read_end.max(offset + bytes.len());
        bytes.copy_from_slice(&self.data[offset..offset + bytes.len()]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.data.len()
    }
}

impl<const R: usize, const W: usize, const E: usize> NorFlash for Flash<R, W, E> {
    const WRITE_SIZE: usize = W;
    const ERASE_SIZE: usize = E;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        let (from, to) = (from as usize, to as usize);
        assert!(from < to, "empty or reversed erase");
        self.check(from, to - from, E)?;
        self.erases += 1;
        self.data[from..to].fill(0xff);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let offset = offset as usize;
        self.check(offset, bytes.len(), W)?;
        self.writes += 1;
        let target = &mut self.data[offset..offset + bytes.len()];
        assert!(
            target.iter().all(|byte| *byte == 0xff),
            "write to bytes that are not erased"
        );
        target.copy_from_slice(bytes);
        Ok(())
    }
}

pub type Old = Flash<1, 1, 4096>;
pub type New = Flash<1, 4, 4096>;

pub fn config(old: &[u8], new: &[u8]) -> Config {
    Config {
        old_size: old.len() as u32,
        max_new_size: new.len() as u32,
        sha256: Sha256::digest(new).into(),
    }
}

/// Applies `patch` in chunks of `chunk` bytes.
pub fn run<O: ReadNorFlash, N: NorFlash>(
    old: O,
    new: N,
    config: Config,
    patch: &[u8],
    chunk: usize,
) -> Result<u32, Error<O::Error, N::Error>> {
    let mut window = vec![0xee; 1 << 15];
    let mut page = [0xee; 1024];
    let mut patcher = Patcher::new(old, new, config, &mut window, &mut page)?;
    for part in patch.chunks(chunk.max(1)) {
        patcher.write(part)?;
    }
    patcher.finish()
}

/// Applies `patch` to `old`, with a new image of at most `max` bytes.
pub fn apply(old: &[u8], patch: &[u8], max: u32, expected: &[u8]) -> Result<u32, Failure> {
    let mut config = config(old, expected);
    config.max_new_size = max;
    let new = New::dirty(max as usize);
    run(Old::with_image(old), new, config, patch, 64)
}

pub fn data(path: &str) -> Vec<u8> {
    let path = format!("{}/tests/data/{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Old image, new image and patch of a case in `tests/data`.
pub fn case(name: &str, patch: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    (
        data(&format!("{name}/old.bin")),
        data(&format!("{name}/new.bin")),
        data(&format!("{name}/{patch}.patch")),
    )
}

/// Keeps the bytes that it gets, as a hardware engine would hash them.
pub struct Recorder<'a>(pub &'a mut Vec<u8>);

impl Sha256Hasher for Recorder<'_> {
    fn update(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data);
    }

    fn finalize(self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

/// Gives a value that is not the SHA-256 of its input.
pub struct Wrong;

impl Sha256Hasher for Wrong {
    fn update(&mut self, _data: &[u8]) {}

    fn finalize(self) -> [u8; 32] {
        [0; 32]
    }
}
