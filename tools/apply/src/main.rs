//! Applies a patch with `nanodelta` on the host, to compare it with `detools`.
//!
//! `apply <old> <patch> <out> [<sha256>]` writes the bytes that the library
//! wrote to `<out>` and prints `ok <size>` or `error <error>`. Without a
//! SHA-256, a patch that the library accepts ends with `HashMismatch`.

use std::process::ExitCode;

use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};
use nanodelta::{Config, Patcher};

/// A flash in memory with byte granularity.
struct Memory {
    data: Vec<u8>,
    /// End of the highest write.
    written: usize,
}

impl ErrorType for Memory {
    type Error = NorFlashErrorKind;
}

impl ReadNorFlash for Memory {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let range = offset as usize..offset as usize + bytes.len();
        bytes.copy_from_slice(self.data.get(range).ok_or(NorFlashErrorKind::OutOfBounds)?);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.data.len()
    }
}

impl NorFlash for Memory {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.data
            .get_mut(from as usize..to as usize)
            .ok_or(NorFlashErrorKind::OutOfBounds)?
            .fill(0xff);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let range = offset as usize..offset as usize + bytes.len();
        self.written = self.written.max(range.end);
        self.data
            .get_mut(range)
            .ok_or(NorFlashErrorKind::OutOfBounds)?
            .copy_from_slice(bytes);
        Ok(())
    }
}

/// Size of the new flash.
const CAPACITY: usize = 8 << 20;

fn hexadecimal(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * index..2 * index + 2)?, 16).ok()?;
    }
    (text.len() == 64).then_some(bytes)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [old, patch, out, rest @ ..] = arguments.as_slice() else {
        eprintln!("usage: apply <old> <patch> <out> [<sha256>]");
        return ExitCode::FAILURE;
    };
    let sha256 = match rest.first() {
        Some(text) => hexadecimal(text).expect("64 hexadecimal digits"),
        None => [0; 32],
    };
    let old = std::fs::read(old).expect("the old image");
    let patch = std::fs::read(patch).expect("the patch");
    let config = Config {
        old_size: old.len().try_into().expect("an old image below 4 GiB"),
        max_new_size: CAPACITY as u32,
        sha256,
    };
    let old = Memory {
        data: old,
        written: 0,
    };
    let mut new = Memory {
        data: vec![0; CAPACITY],
        written: 0,
    };
    let mut window = [0; 1 << 15];
    let mut page = [0; 4096];
    let result =
        Patcher::new(old, &mut new, config, &mut window, &mut page).and_then(|mut patcher| {
            for chunk in patch.chunks(512) {
                patcher.write(chunk)?;
            }
            patcher.finish()
        });
    std::fs::write(out, &new.data[..new.written]).expect("the output");
    match result {
        Ok(size) => println!("ok {size}"),
        Err(error) => println!("error {error:?}"),
    }
    ExitCode::SUCCESS
}
