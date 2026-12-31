//! Refused patches, limits and failures.

mod common;

use common::*;
use embedded_storage::nor_flash::NorFlashErrorKind;
use nanodelta::{Error, PatchError, Patcher, SetupError};

fn refused(patch: &str) -> PatchError {
    let (old, new, data) = case("small", patch);
    match apply(&old, &data, new.len() as u32, &new) {
        Err(Error::Patch(error)) => error,
        other => panic!("{patch}: {other:?}"),
    }
}

#[test]
fn refuses_what_it_does_not_support() {
    assert_eq!(refused("refused-lzma"), PatchError::Compression(1));
    assert_eq!(refused("refused-crle"), PatchError::Compression(2));
    assert_eq!(refused("refused-arm-cortex-m4"), PatchError::DataFormat(0));
    assert_eq!(refused("refused-in-place"), PatchError::PatchType(1));
    assert_eq!(refused("refused-hdiffpatch"), PatchError::PatchType(2));
}

/// The bytes of an integer of the patch format.
fn integer(value: i64) -> Vec<u8> {
    let mut magnitude = value.unsigned_abs();
    let mut bytes = vec![(magnitude & 0x3f) as u8 | if value < 0 { 0x40 } else { 0 }];
    magnitude >>= 6;
    while magnitude > 0 {
        *bytes.last_mut().unwrap() |= 0x80;
        bytes.push((magnitude & 0x7f) as u8);
        magnitude >>= 7;
    }
    bytes
}

/// A patch without compression for a new image of `size` bytes, with the
/// fields of its stream.
fn patch(size: i64, fields: &[i64]) -> Vec<u8> {
    let mut patch = vec![0x00];
    patch.extend(integer(size));
    patch.extend(fields.iter().flat_map(|field| integer(*field)));
    patch
}

/// Applies a hand-written patch to an old image of 100 bytes, for a new image
/// of at most 100 bytes. Differences and extra bytes are zero.
fn applied(patch: &[u8]) -> Result<u32, Failure> {
    let old = [7; 100];
    apply(&old, patch, 100, &[7; 100])
}

#[test]
fn accepts_a_hand_written_patch() {
    // 100 bytes from the old image, without extra bytes.
    let mut data = patch(100, &[0, 100]);
    data.extend([0; 100]);
    data.extend(integer(0));
    data.extend(integer(0));
    assert_eq!(applied(&data), Ok(100));
}

#[test]
fn checks_each_size_before_it_uses_it() {
    let cases: [(&[u8], PatchError); 11] = [
        (&patch(101, &[]), PatchError::NewImageTooLarge { size: 101 }),
        (&patch(-1, &[]), PatchError::Size),
        (&patch(1 << 32, &[]), PatchError::Size),
        (
            &[0x00, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
            PatchError::Size,
        ),
        // Difference longer than the new image.
        (&patch(10, &[0, 11]), PatchError::SegmentTooLong),
        (&patch(10, &[0, -1]), PatchError::Size),
        // Extra longer than the rest of the new image.
        (&patch(10, &[0, 0, 11]), PatchError::SegmentTooLong),
        (
            &patch(10, &[0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10]),
            PatchError::SegmentTooLong,
        ),
        // Adjustment before and after the old image.
        (&patch(10, &[0, 0, 0, -1]), PatchError::OldImageOutOfRange),
        (&patch(10, &[0, 0, 0, 101]), PatchError::OldImageOutOfRange),
        // Difference that reads past the old image.
        (
            &patch(10, &[0, 0, 0, 91, 10]),
            PatchError::OldImageOutOfRange,
        ),
    ];
    for (data, expected) in cases {
        assert_eq!(applied(data), Err(Error::Patch(expected)), "{data:?}");
    }
}

#[test]
fn accepts_an_integer_of_five_bytes() {
    // The size, 10, with four bytes that add nothing.
    let mut data = vec![0x00, 0x8a, 0x80, 0x80, 0x80, 0x00];
    data.extend([0, 0, 10].iter().flat_map(|field| integer(*field)));
    data.extend([0; 11]);
    assert_eq!(apply(&[], &data, 10, &[0; 10]), Ok(10));
}

#[test]
fn limits_the_groups_that_add_no_byte() {
    // A new image of `size` bytes: `empty` groups before each of two parts.
    let data = |size: i64, empty: [usize; 2]| {
        let mut fields = vec![0];
        for (empty, extra) in empty.into_iter().zip([1, size - 1]) {
            fields.extend(std::iter::repeat_n(0, 3 * empty));
            // No difference, `extra` bytes of zero, no adjustment.
            fields.extend([0, extra]);
            fields.extend(std::iter::repeat_n(0, extra as usize + 1));
        }
        patch(size, &fields)
    };
    // One group for each 8 bytes of the new image, and 64 more.
    for (size, limit) in [(2, 64), (80, 74)] {
        let image = vec![0; size];
        let size = size as i64;
        assert_eq!(
            apply(&[], &data(size, [limit, 0]), 100, &image),
            Ok(size as u32)
        );
        for empty in [[limit + 1, 0], [limit / 2 + 1, limit / 2]] {
            assert_eq!(
                apply(&[], &data(size, empty), 100, &image),
                Err(Error::Patch(PatchError::NoProgress)),
                "{size} {empty:?}"
            );
        }
    }
}

#[test]
fn checks_the_stream_of_an_empty_new_image() {
    let cases: [(&[u8], Option<PatchError>); 6] = [
        (&[0x00, 0x00], None),
        (&[0x00, 0x00, 0, 0, 0, 0], None),
        (&[0x00, 0x00, 0], Some(PatchError::Incomplete)),
        (&[0x00, 0x00, 0, 1], Some(PatchError::SegmentTooLong)),
        (&[0x00, 0x00, 0, 0, 1], Some(PatchError::SegmentTooLong)),
        (&[0x00, 0x00, 0, 0, 0, 0, 0], Some(PatchError::TrailingData)),
    ];
    for (data, error) in cases {
        let expected = error.map_or(Ok(0), |error| Err(Error::Patch(error)));
        assert_eq!(apply(&[], data, 0, &[]), expected, "{data:?}");
    }
}

#[test]
fn refuses_the_padding_bit_and_unknown_compressions() {
    assert_eq!(
        applied(&[0x80, 0x00]),
        Err(Error::Patch(PatchError::PatchType(8)))
    );
    assert_eq!(
        applied(&[0x0f, 0x00]),
        Err(Error::Patch(PatchError::Compression(15)))
    );
}

#[test]
fn never_writes_a_new_image_larger_than_the_maximum() {
    let (old, new, data) = case("small", "none");
    let max = new.len() as u32 - 1;
    let mut flash = New::dirty(1 << 16);
    let mut config = config(&old, &new);
    config.max_new_size = max;
    assert_eq!(
        run(Old::with_image(&old), &mut flash, config, &data, 64),
        Err(Error::Patch(PatchError::NewImageTooLarge { size: max + 1 }))
    );
    assert_eq!((flash.erases, flash.writes), (0, 0));
}

#[test]
fn never_reads_past_the_old_image() {
    let (old, new, data) = case("small", "none");
    for old_size in [0, 1, 1000, old.len() as u32 - 1] {
        let mut flash = Old::with_image(&old);
        let mut config = config(&old, &new);
        config.old_size = old_size;
        let error = run(&mut flash, New::dirty(1 << 16), config, &data, 64);
        assert_eq!(
            error,
            Err(Error::Patch(PatchError::OldImageOutOfRange)),
            "{old_size}"
        );
        assert!(flash.read_end <= old_size as usize, "{old_size}");
    }
}

#[test]
fn refuses_a_wrong_hash() {
    let (old, new, data) = case("small", "none");
    let mut config = config(&old, &new);
    config.sha256[31] ^= 1;
    assert_eq!(
        run(
            Old::with_image(&old),
            New::dirty(1 << 16),
            config,
            &data,
            64
        ),
        Err(Error::HashMismatch)
    );
}

#[test]
fn refuses_a_wrong_old_image() {
    let (mut old, new, data) = case("small", "none");
    old[500] ^= 1;
    assert_eq!(
        apply(&old, &data, new.len() as u32, &new),
        Err(Error::HashMismatch)
    );
}

#[test]
fn refuses_a_patch_cut_at_any_place() {
    for name in ["small", "empty-old"] {
        for patch_name in ["none", "heatshrink"] {
            if patch_name == "heatshrink" && !cfg!(feature = "heatshrink") {
                continue;
            }
            let (old, new, data) = case(name, patch_name);
            for length in 0..data.len() {
                let error = apply(&old, &data[..length], new.len() as u32, &new);
                assert_eq!(
                    error,
                    Err(Error::Patch(PatchError::Incomplete)),
                    "{name} {patch_name} {length}"
                );
            }
        }
    }
}

#[test]
fn refuses_data_after_the_end_of_the_patch() {
    for name in ["small", "empty-old", "identical", "runs"] {
        for patch_name in ["none", "heatshrink"] {
            if patch_name == "heatshrink" && !cfg!(feature = "heatshrink") {
                continue;
            }
            let (old, new, data) = case(name, patch_name);
            for byte in [0x00, 0x01, 0x80, 0xff] {
                let mut longer = data.clone();
                longer.push(byte);
                for chunk in [1, longer.len()] {
                    let flash = New::dirty(1 << 16);
                    assert_eq!(
                        run(
                            Old::with_image(&old),
                            flash,
                            config(&old, &new),
                            &longer,
                            chunk
                        ),
                        Err(Error::Patch(PatchError::TrailingData)),
                        "{name} {patch_name} {byte} {chunk}"
                    );
                }
            }
        }
    }
}

#[cfg(feature = "heatshrink")]
mod heatshrink {
    use super::*;

    enum Token {
        Literal(u8),
        /// Distance and length of a back-reference.
        Copy(u16, u16),
    }
    use Token::{Copy, Literal};

    /// A patch with a `heatshrink` window of 8 bits and lookahead of 7 bits.
    fn patch(size: u8, tokens: &[Token]) -> Vec<u8> {
        let mut bits = Vec::new();
        let mut push = |value: u16, count: u32| {
            bits.extend((0..count).rev().map(|bit| (value >> bit) & 1 != 0));
        };
        for token in tokens {
            match *token {
                Literal(byte) => {
                    push(1, 1);
                    push(byte.into(), 8);
                }
                Copy(distance, length) => {
                    push(0, 1);
                    push(distance - 1, 8);
                    push(length - 1, 7);
                }
            }
        }
        let mut patch = vec![0x04, size, 0x44];
        patch.extend(bits.chunks(8).map(|byte| {
            (0..8).fold(0, |value, bit| {
                value << 1 | u8::from(byte.get(bit).is_some_and(|set| *set))
            })
        }));
        patch
    }

    /// Data format size, difference size and extra size.
    fn start(extra: u8) -> [Token; 3] {
        [Literal(0), Literal(0), Literal(extra)]
    }

    #[test]
    fn a_back_reference_before_the_start_gives_zeros() {
        let [a, b, c] = start(4);
        let data = patch(4, &[a, b, c, Copy(200, 4), Literal(0)]);
        assert_eq!(apply(&[], &data, 4, &[0; 4]), Ok(4));
    }

    #[test]
    fn refuses_a_back_reference_with_bytes_left() {
        // The back-reference gives the adjustment of 0 and one more byte.
        let [a, b, c] = start(1);
        let data = patch(1, &[a, b, c, Literal(0), Copy(1, 2)]);
        assert_eq!(
            apply(&[], &data, 1, &[0]),
            Err(Error::Patch(PatchError::TrailingData))
        );
    }

    #[test]
    fn refuses_a_token_after_the_end() {
        let [a, b, c] = start(1);
        let data = patch(1, &[a, b, c, Literal(9), Literal(0), Literal(0)]);
        assert_eq!(
            apply(&[], &data, 1, &[9]),
            Err(Error::Patch(PatchError::TrailingData))
        );
    }

    #[test]
    fn refuses_a_padding_bit_that_is_not_zero() {
        let [a, b, c] = start(1);
        let mut data = patch(1, &[a, b, c, Literal(9), Literal(0)]);
        assert_eq!(apply(&[], &data, 1, &[9]), Ok(1));
        *data.last_mut().unwrap() |= 1;
        assert_eq!(
            apply(&[], &data, 1, &[9]),
            Err(Error::Patch(PatchError::TrailingData))
        );
    }

    #[test]
    fn refuses_an_invalid_header() {
        for header in [0x45, 0x4f, 0xc0, 0x01] {
            assert_eq!(
                apply(&[], &[0x04, 1, header], 1, &[0]),
                Err(Error::Patch(PatchError::HeatshrinkHeader(header))),
                "{header:#x}"
            );
        }
    }

    #[test]
    fn needs_a_window_of_the_size_of_the_patch() {
        let (old, new, data) = case("small", "heatshrink-w11-l4");
        let mut window = [0; 2047];
        let mut page = [0; 1024];
        let mut patcher = Patcher::new(
            Old::with_image(&old),
            New::dirty(1 << 16),
            config(&old, &new),
            &mut window,
            &mut page,
        )
        .unwrap();
        assert_eq!(
            patcher.write(&data),
            Err(Error::Patch(PatchError::WindowTooSmall { needed: 2048 }))
        );
    }
}

#[test]
fn refuses_all_calls_after_an_error() {
    let (old, new, data) = case("small", "none");
    let mut window = [0; 256];
    let mut page = [0; 1024];
    let mut patcher = Patcher::new(
        Old::with_image(&old),
        New::dirty(1 << 16),
        config(&old, &new),
        &mut window,
        &mut page,
    )
    .unwrap();
    assert!(patcher.write(&[0xff]).is_err());
    assert_eq!(patcher.write(&data), Err(Error::Failed));
    assert_eq!(patcher.write(&[]), Err(Error::Failed));
    assert_eq!(patcher.finish(), Err(Error::Failed));
}

#[test]
fn reports_each_flash_error() {
    reports_flash_errors::<1>();
    // Reads of the old image through an aligned block.
    reports_flash_errors::<32>();
}

fn reports_flash_errors<const R: usize>() {
    let (old, new, data) = case("small", "none");
    for budget in 0.. {
        let mut old_flash = Flash::<R, 1, 4096>::with_image(&old);
        let mut new_flash = New::dirty(1 << 16);
        old_flash.budget = budget;
        match run(
            &mut old_flash,
            &mut new_flash,
            config(&old, &new),
            &data,
            64,
        ) {
            Err(Error::OldRead(NorFlashErrorKind::Other)) => {}
            Ok(_) => {
                assert!(budget > 2, "{budget}");
                break;
            }
            other => panic!("{budget}: {other:?}"),
        }
    }
    let mut seen = Vec::new();
    for budget in 0.. {
        let mut new_flash = New::dirty(1 << 16);
        new_flash.budget = budget;
        match run(
            Flash::<R, 1, 4096>::with_image(&old),
            &mut new_flash,
            config(&old, &new),
            &data,
            64,
        ) {
            Err(error) => seen.push(error),
            Ok(_) => break,
        }
    }
    let other = NorFlashErrorKind::Other;
    for error in [
        Error::Erase(other),
        Error::Write(other),
        Error::Verify(other),
    ] {
        assert!(seen.contains(&error), "{error:?}");
    }
}

#[test]
fn refuses_arguments_that_do_not_fit_the_flash() {
    let old = [0; 100];
    let new = [0; 100];
    let setup = |config, page_size: usize| {
        let mut window = [0; 256];
        let mut page = vec![0; page_size];
        Patcher::new(
            Old::new(vec![0; 100]),
            Flash::<8, 4, 4096>::new(vec![0; 8192]),
            config,
            &mut window,
            &mut page,
        )
        .err()
    };
    assert_eq!(setup(config(&old, &new), 8), None);
    let mut large_old = config(&old, &new);
    large_old.old_size = 101;
    assert_eq!(setup(large_old, 8), Some(Error::Setup(SetupError::OldSize)));
    for max_new_size in [8193, u32::MAX] {
        let mut large_new = config(&old, &new);
        large_new.max_new_size = max_new_size;
        assert_eq!(
            setup(large_new, 8),
            Some(Error::Setup(SetupError::NewCapacity))
        );
    }
    // Empty, not a multiple of the write size, not of the read size.
    for page_size in [0, 6, 4] {
        assert_eq!(
            setup(config(&old, &new), page_size),
            Some(Error::Setup(SetupError::PageSize)),
            "{page_size}"
        );
    }
}

#[test]
fn errors_have_a_message() {
    let error: Failure = Error::Patch(PatchError::Incomplete);
    assert_eq!(error.to_string(), "the patch ends too early");
}

#[test]
fn survives_each_changed_byte() {
    for patch_name in ["none", "heatshrink"] {
        if patch_name == "heatshrink" && !cfg!(feature = "heatshrink") {
            continue;
        }
        let (old, new, data) = case("small", patch_name);
        for at in 0..data.len() {
            for mask in [0x01, 0x40, 0x80, 0xff] {
                let mut changed = data.clone();
                changed[at] ^= mask;
                // A change can give the same image. It must never give another.
                let mut flash = New::dirty(1 << 16);
                if let Ok(size) = run(
                    Old::with_image(&old),
                    &mut flash,
                    config(&old, &new),
                    &changed,
                    64,
                ) {
                    assert_eq!(flash.data[..size as usize], new, "{patch_name} {at}");
                }
            }
        }
    }
}
