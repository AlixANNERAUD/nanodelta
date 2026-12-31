//! Flash in memory, which checks the rules of a NOR flash.

use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};

pub struct Flash<const R: usize> {
    pub data: Vec<u8>,
}

impl<const R: usize> ErrorType for Flash<R> {
    type Error = NorFlashErrorKind;
}

impl<const R: usize> ReadNorFlash for Flash<R> {
    const READ_SIZE: usize = R;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let offset = offset as usize;
        assert!(
            offset.is_multiple_of(R) && bytes.len().is_multiple_of(R),
            "unaligned read"
        );
        // The patcher must never read outside the flash.
        bytes.copy_from_slice(&self.data[offset..offset + bytes.len()]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.data.len()
    }
}

impl<const R: usize> NorFlash for Flash<R> {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = 512;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        assert!(from.is_multiple_of(512) && to.is_multiple_of(512) && from < to);
        self.data[from as usize..to as usize].fill(0xff);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let offset = offset as usize;
        let target = &mut self.data[offset..offset + bytes.len()];
        assert!(target.iter().all(|byte| *byte == 0xff), "not erased");
        target.copy_from_slice(bytes);
        Ok(())
    }
}
