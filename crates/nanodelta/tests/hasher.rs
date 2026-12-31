//! A SHA-256 computation that the caller supplies.

mod common;

use common::*;
use nanodelta::{Error, Patcher, Sha256Hasher};
use sha2::{Digest, Sha256};

/// Keeps the bytes that it gets, as a hardware engine would hash them.
struct Recorder<'a>(&'a mut Vec<u8>);

impl Sha256Hasher for Recorder<'_> {
    fn update(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data);
    }

    fn finalize(self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

/// Gives a value that is not the SHA-256 of its input.
struct Wrong;

impl Sha256Hasher for Wrong {
    fn update(&mut self, _data: &[u8]) {}

    fn finalize(self) -> [u8; 32] {
        [0; 32]
    }
}

fn finish_with<H: Sha256Hasher>(name: &str, hasher: H) -> Result<u32, Failure> {
    let (old, new, patch) = case(name, "none");
    // The image does not end on a read of the new flash.
    let mut flash = Flash::<32, 4, 4096>::dirty(new.len().max(1));
    let mut window = [0; 256];
    let mut page = [0; 256];
    let mut patcher = Patcher::new(
        Old::with_image(&old),
        &mut flash,
        config(&old, &new),
        &mut window,
        &mut page,
    )?;
    patcher.write(&patch)?;
    patcher.finish_with(hasher)
}

#[test]
fn gives_the_hasher_the_new_image_and_nothing_else() {
    for name in ["small", "empty-new"] {
        let (_, new, _) = case(name, "none");
        let mut seen = Vec::new();
        assert_eq!(finish_with(name, Recorder(&mut seen)), Ok(new.len() as u32));
        assert_eq!(seen, new, "{name}");
    }
}

#[test]
fn compares_the_result_of_the_hasher() {
    assert_eq!(finish_with("small", Wrong), Err(Error::HashMismatch));
}
