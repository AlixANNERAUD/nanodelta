//! The complete decoder on any patch, with valid patches as seeds.

#![no_main]

mod flash;

use flash::Flash;
use libfuzzer_sys::fuzz_target;
use nanodelta::{Config, Error, Patcher};
use sha2::{Digest, Sha256};

const OLD: &[u8] = include_bytes!("../../../crates/nanodelta/tests/data/small/old.bin");
const NEW: &[u8] = include_bytes!("../../../crates/nanodelta/tests/data/small/new.bin");
const CAPACITY: usize = 1 << 14;

type Outcome = (Result<u32, Error<NorFlashError, NorFlashError>>, Vec<u8>);
type NorFlashError = embedded_storage::nor_flash::NorFlashErrorKind;

fn apply<const R: usize>(patch: &[u8], chunk: usize, page: usize) -> Outcome {
    let mut old = OLD.to_vec();
    // The read size divides the capacity of a real flash.
    old.resize(OLD.len().next_multiple_of(R), 0);
    let old = Flash::<R> { data: old };
    let mut new = Flash::<1> {
        data: vec![0; CAPACITY],
    };
    let config = Config {
        old_size: OLD.len() as u32,
        max_new_size: CAPACITY as u32,
        sha256: Sha256::digest(NEW).into(),
    };
    let mut window = vec![0xee; 1 << 15];
    let mut page = vec![0xee; page];
    let result =
        Patcher::new(old, &mut new, config, &mut window, &mut page).and_then(|mut patcher| {
            for part in patch.chunks(chunk) {
                patcher.write(part)?;
            }
            patcher.finish()
        });
    (result, new.data)
}

fuzz_target!(|patch: &[u8]| {
    let chunk = 1 + patch.len() % 61;
    let (result, flash) = apply::<1>(patch, patch.len().max(1), 512);
    let (chunked, chunked_flash) = apply::<32>(patch, chunk, 512);
    // The chunk size and the read size must not change the result or the
    // flash, also after an error.
    assert_eq!(result, chunked);
    assert_eq!(flash, chunked_flash);
    match result {
        Ok(size) => assert_eq!(&flash[..size as usize], NEW),
        // No flash operation can fail on this flash.
        Err(Error::OldRead(error) | Error::Verify(error)) => panic!("{error:?}"),
        Err(Error::Erase(error) | Error::Write(error)) => panic!("{error:?}"),
        Err(_) => {}
    }
});
