//! Rebuild a new firmware image from the old image and a small patch, on the
//! device.
//!
//! The patch comes from the Python tool
//! [`detools`](https://github.com/eerimoq/detools), with the `sequential`
//! patch type and the compression `none` or `heatshrink`:
//!
//! ```sh
//! detools create_patch --compression heatshrink old.bin new.bin update.patch
//! ```
//!
//! [`Patcher`] reads the old image from a flash, takes the patch in chunks and
//! writes the new image to another flash, with the traits of
//! [`embedded-storage`](https://docs.rs/embedded-storage):
//!
//! ```
//! # use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
//! use nanodelta::{Config, Error, Patcher};
//!
//! fn update<O: ReadNorFlash, N: NorFlash>(
//!     old: O,
//!     new: N,
//!     config: Config,
//!     chunks: &[&[u8]],
//! ) -> Result<u32, Error<O::Error, N::Error>> {
//!     let mut window = [0; 256];
//!     let mut page = [0; 1024];
//!     let mut patcher = Patcher::new(old, new, config, &mut window, &mut page)?;
//!     for chunk in chunks {
//!         patcher.write(chunk)?;
//!     }
//!     patcher.finish()
//! }
//! ```
//!
//! The library does no download, no signature check and no slot selection.
//! The SHA-256 in [`Config`] must come from a source that you trust.
//!
//! # Features
//!
//! - `heatshrink` (default): patches with `heatshrink` compression.
//! - `async`: `AsyncPatcher`, for the traits of `embedded-storage-async`.

#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]

// The sizes of the patch format are 32-bit values, which become `usize` values.
#[cfg(target_pointer_width = "16")]
compile_error!("nanodelta needs a target with pointers of 32 bits or more");

#[cfg(feature = "async")]
mod asynch;
mod blocking;
mod decoder;
mod error;
mod hasher;
#[cfg(feature = "heatshrink")]
mod heatshrink;

#[cfg(feature = "async")]
pub use asynch::AsyncPatcher;
pub use blocking::Patcher;
pub use error::{Error, PatchError, SetupError};
pub use hasher::Sha256Hasher;

/// Compiles the example of the README with the tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct Readme;

/// The facts about an update that do not come from the patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Size of the old image, in bytes. The patch cannot read past it.
    pub old_size: u32,
    /// Largest size of the new image, in bytes: usually the size of its slot.
    pub max_new_size: u32,
    /// SHA-256 of the new image, from a source that you trust.
    pub sha256: [u8; 32],
}
