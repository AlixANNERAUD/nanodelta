use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};
use sha2::{Digest, Sha256};

use crate::decoder::{BLOCK, Decoder, Geometry, Step, aligned_read};
use crate::{Config, Error, PatchError, Sha256Hasher};

/// Gives the new image in flash to `$update`, in order and in parts.
///
/// A macro, not a function: an `async fn` adds a future, and its state makes the
/// stack larger.
macro_rules! read_back {
    ($patcher:ident, $size:ident, |$part:ident| $update:expr) => {{
        let mut offset = 0;
        while offset < $size {
            let page = &mut *$patcher.decoder.page;
            let len = page.len().min(($size - offset) as usize);
            let read = len.next_multiple_of(N::READ_SIZE);
            // `new` checked that the page size is a multiple of the read size.
            let block = page.get_mut(..read).ok_or(PatchError::Incomplete)?;
            $patcher
                .new
                .read(offset, block)
                .await
                .map_err(Error::Verify)?;
            let $part = block.get(..len).unwrap_or_default();
            $update;
            offset += len as u32;
        }
    }};
}

/// [`Patcher`](crate::Patcher) for the traits of `embedded-storage-async`.
///
/// If a future of [`write`](Self::write) is dropped after its first poll and
/// before it completes, the patcher refuses all later calls. A future that was
/// never polled did nothing: give its chunk again.
pub struct AsyncPatcher<'a, O, N> {
    old: O,
    new: N,
    decoder: Decoder<'a>,
}

impl<'a, O: ReadNorFlash, N: NorFlash> AsyncPatcher<'a, O, N> {
    /// Creates a patcher. See [`Patcher::new`](crate::Patcher::new).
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
    pub async fn write(&mut self, mut patch: &[u8]) -> Result<(), Error<O::Error, N::Error>> {
        if !self.decoder.begin() {
            return Err(Error::Failed);
        }
        loop {
            match self.decoder.step(&mut patch)? {
                Step::NeedInput | Step::Done => break,
                Step::ReadOld { offset, len } => self.read_old(offset, len).await?,
                Step::WritePage => self.write_page().await?,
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
    pub async fn finish(mut self) -> Result<u32, Error<O::Error, N::Error>> {
        let size = self.complete()?;
        if self.decoder.has_page() {
            self.write_page().await?;
        }
        // Created after the write: the state is large, and stays off the stack
        // during the write.
        let mut hash = Sha256::new();
        read_back!(self, size, |part| hash.update(part));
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
    pub async fn finish_with<H: Sha256Hasher>(
        mut self,
        mut hasher: H,
    ) -> Result<u32, Error<O::Error, N::Error>> {
        let size = self.complete()?;
        if self.decoder.has_page() {
            self.write_page().await?;
        }
        read_back!(self, size, |part| hasher.update(part));
        if hasher.finalize() != *self.decoder.sha256() {
            return Err(Error::HashMismatch);
        }
        Ok(size)
    }

    /// Ends the patch. Returns the size of the new image.
    fn complete(&mut self) -> Result<u32, Error<O::Error, N::Error>> {
        if !self.decoder.begin() {
            return Err(Error::Failed);
        }
        Ok(self.decoder.complete_size()?)
    }

    async fn read_old(&mut self, offset: u32, len: usize) -> Result<(), Error<O::Error, N::Error>> {
        let buffer = self.decoder.old_buffer(len);
        if O::READ_SIZE == 1 {
            self.old
                .read(offset, buffer)
                .await
                .map_err(Error::OldRead)?;
        } else {
            let mut block = [0; BLOCK];
            let mut offset = offset;
            let mut rest = buffer;
            while !rest.is_empty() {
                let read = aligned_read(offset, rest.len(), O::READ_SIZE);
                let part = block.get_mut(..read.len).unwrap_or_default();
                self.old
                    .read(read.offset, part)
                    .await
                    .map_err(Error::OldRead)?;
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

    async fn write_page(&mut self) -> Result<(), Error<O::Error, N::Error>> {
        let (offset, len) = self.decoder.pad_page(N::WRITE_SIZE);
        let end = offset.saturating_add(len as u32);
        if let Some((from, to)) = self.decoder.erase_range(end, N::ERASE_SIZE) {
            self.new.erase(from, to).await.map_err(Error::Erase)?;
        }
        let page = self.decoder.page.get(..len).unwrap_or_default();
        self.new.write(offset, page).await.map_err(Error::Write)?;
        self.decoder.page_written();
        Ok(())
    }
}
