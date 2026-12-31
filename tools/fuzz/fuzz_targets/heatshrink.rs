//! The `heatshrink` decoder against a simple decoder of the whole stream.

#![no_main]

mod flash;

use flash::Flash;
use libfuzzer_sys::fuzz_target;
use nanodelta::{Config, Patcher};

/// Size of the new image, which is one extra segment.
const SIZE: usize = 4096;

/// The bits of `bytes`, from the most significant one.
fn bits(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
    bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 != 0))
}

fn take(bits: &mut impl Iterator<Item = bool>, count: u32) -> Option<usize> {
    (0..count).try_fold(0, |value, _| Some(value << 1 | usize::from(bits.next()?)))
}

/// Decompresses the whole stream, at most `limit` bytes.
fn reference(
    bits: &mut impl Iterator<Item = bool>,
    window: u32,
    length: u32,
    limit: usize,
) -> Vec<u8> {
    let mut output = Vec::new();
    while output.len() < limit {
        let Some(tag) = take(bits, 1) else { break };
        if tag == 1 {
            let Some(byte) = take(bits, 8) else { break };
            output.push(byte as u8);
        } else {
            let Some(distance) = take(bits, window) else {
                break;
            };
            let Some(count) = take(bits, length) else {
                break;
            };
            for _ in 0..=count {
                // The window holds zeros before the start of the stream.
                let byte = output
                    .len()
                    .checked_sub(distance + 1)
                    .map_or(0, |at| output[at]);
                output.push(byte);
            }
        }
    }
    output
}

fuzz_target!(|data: &[u8]| {
    let [header, stream @ ..] = data else { return };
    let window_bits = 4 + u32::from(header >> 4) % 12;
    let length_bits = 3 + u32::from(header & 0x0f) % (window_bits - 3);
    let header = ((window_bits - 4) << 4 | (length_bits - 3)) as u8;

    // Literals for a data format size of 0, a difference size of 0 and an
    // extra size of `SIZE`, then the bits of the input.
    let mut packed = Vec::new();
    let prefix = [0, 0, 0x80, 0x40];
    let mut all: Vec<bool> = prefix
        .iter()
        .flat_map(|byte| std::iter::once(true).chain(bits(std::slice::from_ref(byte))))
        .collect();
    all.extend(bits(stream));
    for byte in all.chunks(8) {
        packed.push((0..8).fold(0, |value, bit| {
            value << 1 | u8::from(byte.get(bit).is_some_and(|set| *set))
        }));
    }
    let expected = reference(&mut bits(&packed), window_bits, length_bits, SIZE + 4);

    // The new size, `SIZE`, is not compressed.
    let mut patch = vec![0x04, 0x80, 0x40, header];
    patch.extend(&packed);

    let mut new = Flash::<1> {
        data: vec![0; SIZE],
    };
    let config = Config {
        old_size: 0,
        max_new_size: SIZE as u32,
        sha256: [0; 32],
    };
    let mut window = vec![0xee; 1 << 15];
    // A page of one byte: each byte goes to flash at once.
    let mut page = [0];
    let mut patcher = Patcher::new(
        Flash::<1> { data: Vec::new() },
        &mut new,
        config,
        &mut window,
        &mut page,
    )
    .unwrap();
    let chunk = 1 + data.len() % 7;
    for part in patch.chunks(chunk) {
        if patcher.write(part).is_err() {
            break;
        }
    }
    drop(patcher);
    // The last byte of the image stays in the page until `finish`.
    let count = expected.len().saturating_sub(4).min(SIZE - 1);
    if count > 0 {
        assert_eq!(new.data[..count], expected[4..4 + count]);
    }
});
