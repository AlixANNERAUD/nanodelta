//! A program that applies one patch, to measure the flash, RAM and stack that
//! `nanodelta` needs. `run.py` writes the parameters and runs it in an
//! emulator.
//!
//! Without the feature `decoder`, it only holds the flash driver, which is the
//! base that `run.py` subtracts.

#![no_std]
#![no_main]

use core::convert::Infallible;
use core::panic::PanicInfo;

use embedded_storage::nor_flash::{ErrorType, NorFlash, ReadNorFlash};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    panicked()
}

/// A program that can panic holds this symbol. `run.py` looks for it, because
/// link time optimisation can remove the symbols of `core::panicking`.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn panicked() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Written by `run.py` before the start, at a fixed address.
#[repr(C)]
struct Parameters {
    old: *mut u8,
    old_length: usize,
    patch: *const u8,
    patch_length: usize,
    new: *mut u8,
    new_capacity: usize,
    window: *mut u8,
    window_length: usize,
    page: *mut u8,
    page_length: usize,
    sha256: [u8; 32],
    // Written by the program.
    result: u32,
    new_size: u32,
    state_size: u32,
    write_future_size: u32,
    finish_future_size: u32,
}

const PARAMETERS: *mut Parameters = 0x3000_0000 as *mut Parameters;

/// A memory-mapped flash.
struct Flash {
    base: *mut u8,
    capacity: usize,
}

impl ErrorType for Flash {
    type Error = Infallible;
}

impl ReadNorFlash for Flash {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Infallible> {
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: `run.py` maps the whole flash, and the patcher stays in
            // its capacity.
            *byte = unsafe { self.base.add(offset as usize + index).read_volatile() };
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.capacity
    }
}

impl NorFlash for Flash {
    const WRITE_SIZE: usize = 8;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Infallible> {
        for offset in from..to {
            // SAFETY: as in `read`.
            unsafe { self.base.add(offset as usize).write_volatile(0xff) };
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Infallible> {
        for (index, byte) in bytes.iter().enumerate() {
            // SAFETY: as in `read`.
            unsafe { self.base.add(offset as usize + index).write_volatile(*byte) };
        }
        Ok(())
    }
}

#[cfg(feature = "async")]
mod asynchronous {
    use core::future::Future;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

    use super::Flash;

    impl embedded_storage_async::nor_flash::ReadNorFlash for Flash {
        const READ_SIZE: usize = 1;

        async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            ReadNorFlash::read(self, offset, bytes)
        }

        fn capacity(&self) -> usize {
            self.capacity
        }
    }

    impl embedded_storage_async::nor_flash::NorFlash for Flash {
        const WRITE_SIZE: usize = 8;
        const ERASE_SIZE: usize = 4096;

        async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            NorFlash::erase(self, from, to)
        }

        async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            NorFlash::write(self, offset, bytes)
        }
    }

    pub fn block_on<F: Future>(future: F) -> F::Output {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = pin!(future);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }
}

/// Bytes of the patch for each call of `write`.
#[cfg(feature = "decoder")]
const CHUNK: usize = 64;

#[cfg(all(feature = "decoder", not(feature = "async")))]
fn apply(parameters: &mut Parameters, old: Flash, new: Flash, buffers: Buffers) -> Option<u32> {
    let Buffers {
        config,
        patch,
        window,
        page,
    } = buffers;
    parameters.state_size = size_of::<nanodelta::Patcher<Flash, Flash>>() as u32;
    let mut patcher = nanodelta::Patcher::new(old, new, config, window, page).ok()?;
    for chunk in patch.chunks(CHUNK) {
        patcher.write(chunk).ok()?;
    }
    #[cfg(not(feature = "caller-sha256"))]
    return patcher.finish().ok();
    #[cfg(feature = "caller-sha256")]
    return patcher.finish_with(Engine).ok();
}

/// A hasher without code of its own, so that the measure only holds the
/// decoder. It stands for a hardware engine, and returns the expected value.
#[cfg(feature = "caller-sha256")]
struct Engine;

#[cfg(feature = "caller-sha256")]
impl nanodelta::Sha256Hasher for Engine {
    fn update(&mut self, _data: &[u8]) {}

    fn finalize(self) -> [u8; 32] {
        // SAFETY: `run.py` writes the parameters before the start.
        unsafe { core::ptr::addr_of!((*PARAMETERS).sha256).read_volatile() }
    }
}

#[cfg(feature = "async")]
fn apply(parameters: &mut Parameters, old: Flash, new: Flash, buffers: Buffers) -> Option<u32> {
    let Buffers {
        config,
        patch,
        window,
        page,
    } = buffers;
    parameters.state_size = size_of::<nanodelta::AsyncPatcher<Flash, Flash>>() as u32;
    let mut patcher = nanodelta::AsyncPatcher::new(old, new, config, window, page).ok()?;
    for chunk in patch.chunks(CHUNK) {
        let future = patcher.write(chunk);
        parameters.write_future_size = size_of_val(&future) as u32;
        asynchronous::block_on(future).ok()?;
    }
    let future = patcher.finish();
    parameters.finish_future_size = size_of_val(&future) as u32;
    asynchronous::block_on(future).ok()
}

#[cfg(feature = "decoder")]
struct Buffers {
    config: nanodelta::Config,
    patch: &'static [u8],
    window: &'static mut [u8],
    page: &'static mut [u8],
}

#[unsafe(no_mangle)]
extern "C" fn start() -> ! {
    // SAFETY: `run.py` writes a valid block there, and nothing else uses it.
    let parameters = unsafe { &mut *PARAMETERS };
    let old = Flash {
        base: parameters.old,
        capacity: parameters.old_length,
    };
    let new = Flash {
        base: parameters.new,
        capacity: parameters.new_capacity,
    };

    #[cfg(feature = "decoder")]
    {
        // SAFETY: `run.py` gives three regions that do not overlap.
        let buffers = unsafe {
            Buffers {
                config: nanodelta::Config {
                    old_size: parameters.old_length as u32,
                    max_new_size: parameters.new_capacity as u32,
                    sha256: parameters.sha256,
                },
                patch: core::slice::from_raw_parts(parameters.patch, parameters.patch_length),
                window: core::slice::from_raw_parts_mut(
                    parameters.window,
                    parameters.window_length,
                ),
                page: core::slice::from_raw_parts_mut(parameters.page, parameters.page_length),
            }
        };
        match apply(parameters, old, new, buffers) {
            Some(size) => parameters.new_size = size,
            None => parameters.result = 1,
        }
    }

    // The base uses the driver too, so that its size is in both programs.
    #[cfg(not(feature = "decoder"))]
    {
        let (mut old, mut new) = (old, new);
        let mut byte = [0];
        let _ = old.read(parameters.patch_length as u32, &mut byte);
        let _ = new.erase(0, parameters.patch_length as u32);
        let _ = new.write(0, &byte);
    }

    halt()
}

#[unsafe(no_mangle)]
#[inline(never)]
// The body differs from that of `panicked`, so that the compiler does not merge
// the two functions.
#[allow(clippy::empty_loop)]
extern "C" fn halt() -> ! {
    loop {}
}
