//! Round trips of patches from the Python tool `detools`.

mod common;

use common::*;
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

/// `micropython` holds a part of two releases of real firmware, the others are
/// synthetic.
const CASES: [&str; 8] = [
    "micropython",
    "small",
    "empty-new",
    "empty-old",
    "identical",
    "unrelated",
    "runs",
    "repetitive",
];

/// The patches of the case `small` that need the `heatshrink` feature.
const HEATSHRINK_VARIANTS: [&str; 4] = [
    "heatshrink-w4-l3",
    "heatshrink-w11-l4",
    "heatshrink-w14-l13",
    "match-blocks",
];

fn patches(case: &str) -> Vec<&'static str> {
    let mut patches = vec!["none"];
    if cfg!(feature = "heatshrink") {
        patches.push("heatshrink");
        if case == "small" {
            patches.extend(HEATSHRINK_VARIANTS);
        }
        if case == "empty-new" {
            patches.push("match-blocks");
        }
    }
    if case == "empty-new" {
        patches.insert(0, "match-blocks-none");
    }
    patches
}

#[test]
fn rebuilds_each_image_from_chunks_of_any_size() {
    for name in CASES {
        for patch_name in patches(name) {
            let (old, new, patch) = case(name, patch_name);
            for chunk in [1, 2, 3, 13, 256, patch.len()] {
                let mut flash = New::dirty(new.len() + 8192);
                let size = run(
                    Old::with_image(&old),
                    &mut flash,
                    config(&old, &new),
                    &patch,
                    chunk,
                )
                .unwrap_or_else(|error| panic!("{name} {patch_name} {chunk}: {error}"));
                assert_eq!(size as usize, new.len(), "{name} {patch_name} {chunk}");
                assert_eq!(flash.data[..new.len()], new, "{name} {patch_name} {chunk}");
            }
        }
    }
}

/// Applies the patch of the case `small` with a flash geometry and a page size.
fn geometry<O: ReadNorFlash, N: NorFlash>(old: O, new: N, page: usize) {
    let patch_name = *patches("small").last().unwrap();
    let (old_image, new_image, patch) = case("small", patch_name);
    let mut window = [0; 1 << 14];
    let mut page = vec![0; page];
    let mut patcher = nanodelta::Patcher::new(
        old,
        new,
        config(&old_image, &new_image),
        &mut window,
        &mut page,
    )
    .unwrap();
    for part in patch.chunks(17) {
        patcher.write(part).unwrap();
    }
    assert_eq!(patcher.finish().unwrap() as usize, new_image.len());
}

#[test]
fn works_with_each_flash_geometry() {
    let (old, new, _) = case("small", "none");

    let mut flash = Flash::<1, 256, 4096>::dirty(new.len());
    geometry(Flash::<4, 4, 4096>::with_image(&old), &mut flash, 256);
    assert_eq!(flash.data[..new.len()], new);

    let mut flash = Flash::<4, 8, 512>::dirty(new.len());
    geometry(Flash::<32, 4, 4096>::with_image(&old), &mut flash, 8);
    assert_eq!(flash.data[..new.len()], new);

    let mut flash = Flash::<1, 1, 1024>::dirty(new.len());
    geometry(Flash::<64, 4, 4096>::with_image(&old), &mut flash, 1);
    assert_eq!(flash.data[..new.len()], new);

    // The image does not end on a read of the new flash.
    let mut flash = Flash::<32, 4, 4096>::dirty(new.len());
    geometry(Old::with_image(&old), &mut flash, 256);
    assert_eq!(flash.data[..new.len()], new);

    // A page larger than an erase block.
    let mut flash = Flash::<1, 4, 256>::dirty(new.len());
    geometry(Flash::<2, 1, 4096>::with_image(&old), &mut flash, 2048);
    assert_eq!(flash.data[..new.len()], new);
}

#[test]
fn erases_only_what_the_new_image_needs_and_pads_with_ff() {
    let (old, new, patch) = case("small", "none");
    let mut flash = Flash::<1, 256, 1024>::dirty(32 * 1024);
    run(
        Old::with_image(&old),
        &mut flash,
        config(&old, &new),
        &patch,
        64,
    )
    .unwrap();
    let erased = new.len().next_multiple_of(1024);
    assert_eq!(flash.erases, new.len().div_ceil(1024));
    assert!(
        flash.data[new.len()..erased]
            .iter()
            .all(|byte| *byte == 0xff)
    );
    assert!(flash.data[erased..].iter().all(|byte| *byte == 0x00));
}

#[test]
fn an_empty_new_image_touches_no_flash() {
    let (old, new, patch) = case("empty-new", "none");
    let mut flash = New::dirty(4096);
    assert_eq!(
        run(
            Old::with_image(&old),
            &mut flash,
            config(&old, &new),
            &patch,
            1
        ),
        Ok(0)
    );
    assert_eq!((flash.erases, flash.writes), (0, 0));
}
