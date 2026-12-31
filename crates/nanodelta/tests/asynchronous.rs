//! `AsyncPatcher` with a flash that suspends at each operation.

#![cfg(feature = "async")]

mod common;

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use common::*;
use embedded_storage::nor_flash::{self, ErrorType, NorFlashErrorKind};
use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};
use nanodelta::{AsyncPatcher, Error};

/// The blocking flash of `common`, which suspends once before each operation.
struct Slow<F>(F);

async fn suspend() {
    let mut suspended = false;
    poll_fn(|context| {
        if suspended {
            return Poll::Ready(());
        }
        suspended = true;
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

impl<F: ErrorType> ErrorType for Slow<F> {
    type Error = F::Error;
}

impl<F: nor_flash::ReadNorFlash> ReadNorFlash for Slow<F> {
    const READ_SIZE: usize = F::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        suspend().await;
        self.0.read(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl<F: nor_flash::NorFlash> NorFlash for Slow<F> {
    const WRITE_SIZE: usize = F::WRITE_SIZE;
    const ERASE_SIZE: usize = F::ERASE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        suspend().await;
        self.0.erase(from, to)
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        suspend().await;
        self.0.write(offset, bytes)
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

async fn run_async<const R: usize>(
    old: Flash<R, 1, 4096>,
    new: &mut New,
    config: nanodelta::Config,
    patch: &[u8],
    chunk: usize,
) -> Result<u32, Failure> {
    let mut window = [0xee; 256];
    let mut page = [0xee; 256];
    let mut patcher = AsyncPatcher::new(Slow(old), Slow(new), config, &mut window, &mut page)?;
    for part in patch.chunks(chunk) {
        patcher.write(part).await?;
    }
    patcher.finish().await
}

#[test]
fn rebuilds_each_image_with_each_old_read_size() {
    let patch_name = if cfg!(feature = "heatshrink") {
        "heatshrink"
    } else {
        "none"
    };
    for name in ["small", "empty-new", "empty-old", "unrelated"] {
        let (old, new, patch) = case(name, patch_name);
        for chunk in [1, 64, 4096] {
            let mut flash = New::dirty(1 << 16);
            let result = block_on(run_async(
                Flash::<1, 1, 4096>::with_image(&old),
                &mut flash,
                config(&old, &new),
                &patch,
                chunk,
            ));
            assert_eq!(result, Ok(new.len() as u32), "{name} {chunk}");
            assert_eq!(flash.data[..new.len()], new);

            let mut flash = New::dirty(1 << 16);
            let result = block_on(run_async(
                Flash::<32, 1, 4096>::with_image(&old),
                &mut flash,
                config(&old, &new),
                &patch,
                chunk,
            ));
            assert_eq!(result, Ok(new.len() as u32), "{name} {chunk}");
            assert_eq!(flash.data[..new.len()], new);
        }
    }
}

#[test]
fn reports_errors() {
    let (old, new, patch) = case("small", "none");
    let mut wrong = config(&old, &new);
    wrong.sha256[0] ^= 1;
    let mut flash = New::dirty(1 << 16);
    let result = block_on(run_async(
        Old::with_image(&old),
        &mut flash,
        wrong,
        &patch,
        64,
    ));
    assert_eq!(result, Err(Error::HashMismatch));

    let mut flash = New::dirty(1 << 16);
    flash.budget = 0;
    let result = block_on(run_async(
        Old::with_image(&old),
        &mut flash,
        config(&old, &new),
        &patch,
        64,
    ));
    assert_eq!(result, Err(Error::Erase(NorFlashErrorKind::Other)));
}

#[test]
fn refuses_all_calls_after_a_dropped_call() {
    let (old, new, patch) = case("small", "none");
    let mut window = [0; 256];
    let mut page = [0; 256];
    let mut patcher = AsyncPatcher::new(
        Slow(Old::with_image(&old)),
        Slow(New::dirty(1 << 16)),
        config(&old, &new),
        &mut window,
        &mut page,
    )
    .unwrap();
    {
        let mut context = Context::from_waker(Waker::noop());
        let mut write = pin!(patcher.write(&patch));
        assert!(write.as_mut().poll(&mut context).is_pending());
    }
    assert_eq!(block_on(patcher.write(&patch)), Err(Error::Failed));
    assert_eq!(block_on(patcher.finish()), Err(Error::Failed));
}
