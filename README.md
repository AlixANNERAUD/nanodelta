# nanodelta

[![CI](https://github.com/AlixANNERAUD/nanodelta/actions/workflows/check.yml/badge.svg)](https://github.com/AlixANNERAUD/nanodelta/actions/workflows/check.yml)

**Delta firmware updates for `no_std` Rust, without allocation.**
The device rebuilds the new firmware image from the old image and a small patch.
From MicroPython 1.26.0 to 1.26.1 on the ESP32-C3, the image is 1898384 bytes and the patch is 29855 bytes.
Your radio link can finally stop filing complaints.

The Python tool [`detools`](https://github.com/eerimoq/detools) creates the patch on your computer.
`nanodelta` applies it on the device. It defines no format of its own.

## Usage

Create a patch:

```sh
pip install detools
detools create_patch --compression heatshrink old.bin new.bin update.patch
```

Apply it on the device, with the traits of [`embedded-storage`](https://docs.rs/embedded-storage):

```rust
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use nanodelta::{Config, Error, Patcher};

fn update<O: ReadNorFlash, N: NorFlash>(
    old: O,
    new: N,
    config: Config,
    chunks: &[&[u8]],
) -> Result<u32, Error<O::Error, N::Error>> {
    let mut window = [0; 256];
    let mut page = [0; 1024];
    let mut patcher = Patcher::new(old, new, config, &mut window, &mut page)?;
    for chunk in chunks {
        patcher.write(chunk)?;
    }
    patcher.finish()
}
```

`Config` holds three values that do not come from the patch: the size of the old image, the largest size of the new image and the SHA-256 of the new image.

## Your part

The library rebuilds an image. It does not do these tasks:

- download the patch;
- check a signature;
- select, mark or start a slot.

> [!CAUTION]
> Get the SHA-256 from a source that you trust, for example a signed manifest.
> The library writes the flash while it reads the patch, and it checks the hash at the end.
> If `finish` or `finish_with` returns an error, the new area holds wrong data. Do not start it.

## Your own SHA-256

The software SHA-256 is most of the flash.
If your chip has a SHA-256 engine, or your program already holds another implementation, give it to `finish_with`:

```rust
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use nanodelta::{Error, Patcher, Sha256Hasher};
use sha2::{Digest, Sha256};

/// Stands for a hardware engine. Here, the `sha2` crate does the work.
struct Engine(Sha256);

impl Sha256Hasher for Engine {
    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    fn finalize(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

fn finish<O: ReadNorFlash, N: NorFlash>(
    patcher: Patcher<'_, O, N>,
) -> Result<u32, Error<O::Error, N::Error>> {
    patcher.finish_with(Engine(Sha256::new()))
}
```

A program that never calls `finish` does not contain the software SHA-256.

- The patcher trusts the result of your implementation. Test it: a wrong one can accept a wrong image.
- `update` and `finalize` are synchronous and return no error, also with `AsyncPatcher`. If your engine fails, return zeros from `finalize`: the result is then `HashMismatch`.
- The patcher can drop your implementation without a call of `finalize`. Release the engine in `Drop`.

## Flash and buffers

- `old` and `new` are two areas of flash that do not share a byte. Each one starts at offset 0, so give a partition, not the whole chip.
- `old_size` bytes must fit in `old`. `max_new_size`, rounded up to a whole erase block, must fit in `new`.
- The library erases each block of `new` just before the first write to it. It does not erase the blocks after the new image.
- The library pads the last write with `0xFF` up to the write size.
- `finish` reads the new image back from flash before it compares the SHA-256.
- `window` holds the `heatshrink` window. Its size is 2 to the power of the window setting of the patch: 256 bytes by default.
- `page` holds bytes of the new image before each write. Its size must be a multiple of the write size and of the read size of `new`. A larger page gives fewer flash operations.
- The read size of `old` must divide 64. A larger one does not compile.
- The target needs pointers of 32 bits or more.

A patch that ends early is an error. A byte after the end of the patch is an error.
After an error, the patcher refuses all calls.
A wrong old image is found only by `finish` or `finish_with`, after the new area holds the wrong result.
The patcher also limits the groups of segments that add no byte: 64, and one more for each 8 bytes of the new image. This bounds the work of a hostile patch. Patches from `bsdiff`, the default algorithm of `detools`, stay below the limit.

An interrupted update starts again from the first byte of the patch. The old image did not change, so this is safe. The library saves no state.

## Flash and RAM

Measured on 2027-01-01 with `rustc` 1.100.0, `opt-level = "s"`, LTO, one codegen unit and `panic = "abort"`. All sizes are in bytes.

| Program                             | Thumb flash | RISC-V flash | Thumb stack | RISC-V stack |
|-------------------------------------|------------:|-------------:|------------:|-------------:|
| `Patcher` without `heatshrink`      |       11512 |        15544 |         744 |          864 |
| `Patcher`                           |       11886 |        16174 |         784 |          896 |
| `AsyncPatcher`                      |       12350 |        16728 |        1392 |         1520 |
| `Patcher` with your own SHA-256     |        3818 |         3648 |         584 |          592 |
| `Patcher` with compact SHA-256      |        5222 |         4940 |         968 |          952 |

Thumb is `thumbv7em-none-eabihf`. RISC-V is `riscv32imc-unknown-none-elf`.
The measured flash has a read size of 1 for `old`, and a write size of 8 and an erase size of 4096 for `new`.
With a read size above 1 for `old`, the patcher reads through a block of 64 bytes on the stack, so it needs more stack and flash than the table shows.

- Flash is what the program adds to a program that only has the flash driver.
- Stack is the deepest byte that the program wrote. It includes the patcher and, for `AsyncPatcher`, its futures. The patcher itself is 152 bytes, or 136 bytes without `heatshrink`.
- Stack does not include your buffers: here 256 bytes of window and 1024 bytes of page.

SHA-256 is most of the flash: 7280 bytes on Thumb and 12028 bytes on RISC-V.
The row with your own SHA-256 uses [`finish_with`](#your-own-sha-256). Its numbers do not include your implementation.
The last row makes the [`sha2`](https://docs.rs/sha2) crate smaller. Only the final application can set this:

```sh
RUSTFLAGS='--cfg sha2_backend_soft="compact"' cargo build --release
```

The `Patcher` programs contain no panic code. The `AsyncPatcher` program contains the checks that the compiler adds to each `async fn` against a poll after completion.

`tools/size/run.py` repeats these measurements in an emulator.

## Features

| Feature      | Default | Adds                                                     |
|--------------|---------|----------------------------------------------------------|
| `heatshrink` | yes     | Patches with `heatshrink` compression                    |
| `async`      | no      | `AsyncPatcher`, for the `embedded-storage-async` traits  |

## Supported patches

| Property    | Supported            | Refused                     |
|-------------|----------------------|-----------------------------|
| Patch type  | `sequential`         | `in-place`, `hdiffpatch`    |
| Compression | `none`, `heatshrink` | `lzma`, `crle`, `bz2`, `zstd`, `lz4` |
| Data format | none                 | all values of `--data-format` |

The compression `lzma` is the default of `detools`. Always give `--compression`.

## Patch size

Measured with `detools` 0.53.1 on the official MicroPython images for the Raspberry Pi Pico 2 (Thumb) and the ESP32-C3 (RISC-V).
Sizes are in bytes. The percentage compares the patch with the new image.

| Core   | Releases         | New image | `heatshrink`, default | `heatshrink`, 11 and 10 bits |
|--------|------------------|----------:|----------------------:|-----------------------------:|
| Thumb  | 1.26.0 to 1.26.1 |    324864 |          9432 (2.9 %) |                 6752 (2.1 %) |
| Thumb  | 1.26.1 to 1.27.0 |    328704 |        41166 (12.5 %) |               41724 (12.7 %) |
| RISC-V | 1.26.0 to 1.26.1 |   1898384 |         29855 (1.6 %) |                 5300 (0.3 %) |
| RISC-V | 1.26.1 to 1.27.0 |   1724720 |       929839 (53.9 %) |              904216 (52.4 %) |

A patch is not always small. In the last row, the patch is more than half of the image.

The last column uses these options, and needs a window of 2048 bytes:

```sh
detools create_patch --compression heatshrink \
    --heatshrink-window-sz2 11 --heatshrink-lookahead-sz2 10 \
    old.bin new.bin update.patch
```

Measure with your own firmware. `tools/fixtures/firmware.py` repeats this table.

## Tests

- Round trips of patches from `detools`, between synthetic images and between public firmware images.
- A comparison with the decoder of `detools` on changed patches: `tools/fixtures/compare.py`.
- Fuzz targets for the decoder and for `heatshrink`: `tools/fuzz`.

The minimum Rust version is 1.85. The [design](https://github.com/AlixANNERAUD/nanodelta/blob/main/DESIGN.md) explains the choices.

## License

MIT. See [LICENSE](https://github.com/AlixANNERAUD/nanodelta/blob/main/LICENSE).
The test images in `crates/nanodelta/tests/data/micropython` have their own licences in the same directory.
