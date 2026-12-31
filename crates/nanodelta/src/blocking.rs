use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use sha2::{Digest, Sha256};

use crate::decoder::{BLOCK, Decoder, Geometry, Step, aligned_read};
use crate::{Config, Error, PatchError, Sha256Hasher};

/// Rebuilds a new image in `new` from the image in `old` and a patch.
///
/// Give the patch to [`write`](Self::write) in chunks of any size, then call
/// [`finish`](Self::finish). The new image starts at offset 0 of `new`, and
/// the old image at offset 0 of `old`. Give two partitions that do not
/// overlap, not two views of the same bytes.
///
/// The patcher erases each block of `new` just before the first write to it.
/// After an error, it refuses all calls.
///
/// A wrong old image is found only by `finish`, after the new image is in
/// `new`. The read size of `old` must divide 64: a larger one does not
/// compile.
pub struct Patcher<'a, O, N> {
    old: O,
    new: N,
    decoder: Decoder<'a>,
}

impl<'a, O: ReadNorFlash, N: NorFlash> Patcher<'a, O, N> {
    /// Creates a patcher.
    ///
    /// `window` holds the `heatshrink` window: 256 bytes for the default
    /// settings of `detools`. It can be empty for patches without compression.
    ///
    /// `page` holds bytes of the new image before each write. Its size must be
    /// a multiple of the write size and of the read size of `new`. A larger
    /// page gives fewer flash operations.
    pub fn new(
        old: O,
        new: N,
        config: Config,
        window: &'a mut [u8],
        page: &'a mut [u8],
    ) -> Result<Self, Error<O::Error, N::Error>> {
        const {
            assert!(
                BLOCK % O::READ_SIZE == 0,
                "the old read size is not supported"
            )
        };
        let geometry = Geometry {
            old_capacity: old.capacity(),
            new_capacity: new.capacity(),
            new_read_size: N::READ_SIZE,
            new_write_size: N::WRITE_SIZE,
            new_erase_size: N::ERASE_SIZE,
        };
        Ok(Self {
            old,
            new,
            decoder: Decoder::new(config, window, page, geometry)?,
        })
    }

    /// Applies the next chunk of the patch.
    pub fn write(&mut self, mut patch: &[u8]) -> Result<(), Error<O::Error, N::Error>> {
        if !self.decoder.begin() {
            return Err(Error::Failed);
        }
        loop {
            match self.decoder.step(&mut patch)? {
                Step::NeedInput | Step::Done => break,
                Step::ReadOld { offset, len } => self.read_old(offset, len)?,
                Step::WritePage => self.write_page()?,
            }
        }
        self.decoder.end();
        Ok(())
    }

    /// Writes the end of the new image, reads the image back and checks its
    /// SHA-256. Returns the size of the new image.
    ///
    /// On an error, do not start the new image.
    ///
    /// The SHA-256 is computed in software, with the `sha2` crate. See
    /// [`finish_with`](Self::finish_with) to supply another computation.
    pub fn finish(mut self) -> Result<u32, Error<O::Error, N::Error>> {
        let size = self.write_last_page()?;
        // Created after the write: the state is large, and stays off the stack
        // during the write.
        let mut hash = Sha256::new();
        self.read_back(size, |part| hash.update(part))?;
        if hash.finalize().as_slice() != self.decoder.sha256() {
            return Err(Error::HashMismatch);
        }
        Ok(size)
    }

    /// [`finish`](Self::finish), with the SHA-256 computation of the caller.
    ///
    /// A program that calls only this function does not contain the software
    /// SHA-256.
    ///
    /// On an error, do not start the new image.
    pub fn finish_with<H: Sha256Hasher>(
        mut self,
        mut hasher: H,
    ) -> Result<u32, Error<O::Error, N::Error>> {
        let size = self.write_last_page()?;
        self.read_back(size, |part| hasher.update(part))?;
        if hasher.finalize() != *self.decoder.sha256() {
            return Err(Error::HashMismatch);
        }
        Ok(size)
    }

    /// Ends the patch and writes the last page. Returns the size of the new
    /// image.
    fn write_last_page(&mut self) -> Result<u32, Error<O::Error, N::Error>> {
        if !self.decoder.begin() {
            return Err(Error::Failed);
        }
        let size = self.decoder.complete_size()?;
        if self.decoder.has_page() {
            self.write_page()?;
        }
        Ok(size)
    }

    /// Gives the new image in flash to `hash`, in order and in parts.
    fn read_back(
        &mut self,
        size: u32,
        mut hash: impl FnMut(&[u8]),
    ) -> Result<(), Error<O::Error, N::Error>> {
        let mut offset = 0;
        while offset < size {
            let page = &mut *self.decoder.page;
            let len = page.len().min((size - offset) as usize);
            let read = len.next_multiple_of(N::READ_SIZE);
            // `new` checked that the page size is a multiple of the read size.
            let block = page.get_mut(..read).ok_or(PatchError::Incomplete)?;
            self.new.read(offset, block).map_err(Error::Verify)?;
            hash(block.get(..len).unwrap_or_default());
            offset += len as u32;
        }
        Ok(())
    }

    fn read_old(&mut self, offset: u32, len: usize) -> Result<(), Error<O::Error, N::Error>> {
        let buffer = self.decoder.old_buffer(len);
        if O::READ_SIZE == 1 {
            self.old.read(offset, buffer).map_err(Error::OldRead)?;
        } else {
            let mut block = [0; BLOCK];
            let mut offset = offset;
            let mut rest = buffer;
            while !rest.is_empty() {
                let read = aligned_read(offset, rest.len(), O::READ_SIZE);
                let part = block.get_mut(..read.len).unwrap_or_default();
                self.old.read(read.offset, part).map_err(Error::OldRead)?;
                let (now, later) = rest.split_at_mut(read.wanted.min(rest.len()));
                for (to, from) in now.iter_mut().zip(part.iter().skip(read.skip)) {
                    *to = *from;
                }
                offset += now.len() as u32;
                rest = later;
            }
        }
        self.decoder.old_read(len);
        Ok(())
    }

    fn write_page(&mut self) -> Result<(), Error<O::Error, N::Error>> {
        let (offset, len) = self.decoder.pad_page(N::WRITE_SIZE);
        let end = offset.saturating_add(len as u32);
        if let Some((from, to)) = self.decoder.erase_range(end, N::ERASE_SIZE) {
            self.new.erase(from, to).map_err(Error::Erase)?;
        }
        let page = self.decoder.page.get(..len).unwrap_or_default();
        self.new.write(offset, page).map_err(Error::Write)?;
        self.decoder.page_written();
        Ok(())
    }
}
