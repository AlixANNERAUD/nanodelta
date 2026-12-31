# Design

## Scope

`nanodelta` rebuilds a new firmware image on the device. The input is the old
image and a patch from the Python tool
[`detools`](https://github.com/eerimoq/detools). The library reads the
`sequential` patch type, with compression `none` or `heatshrink`. It does not
define a format.

## C wrapper or Rust decoder

|        | Safe wrapper around the C decoder of `detools`       | Decoder in Rust                               |
|--------|------------------------------------------------------|-----------------------------------------------|
| Flash  | 2404 bytes on Thumb, before the wrapper and checks   | 5222 bytes with a compact SHA-256 check       |
| RAM    | 640 bytes of static state, 428 bytes of stack        | 968 bytes of stack, plus window and page      |
| Window | 8 and 7 bits only, fixed at compile time             | 4 to 15 bits, read from the patch             |
| Safety | `unsafe` calls and callbacks, C code reads the patch | No `unsafe`, no panic                         |
| Build  | Needs a C compiler and C headers for each target     | `cargo build`                                 |
| Limits | The wrapper must add the size limit and the hash     | Checks are part of the decoder                |
| Work   | Bindings, build script, callbacks, two languages     | A format of six fields and LZSS               |

The Rust decoder is larger. With a SHA-256 computation of the caller, it is
3818 bytes on Thumb, about 1.6 times the size of the C decoder. The format is
small and the patch is hostile input, so the choice is the Rust decoder.
`tools/size` measures both. The C decoder does not check the hash or the new
size, and writes without erasing.

The crate also has its own `heatshrink` decoder. `heatshrink` 0.2.0 needs the
whole input in memory. `embedded-heatshrink` 0.1.0 needs `alloc`.
`heatshrink-lib` 1.0.0 fixes the window and lookahead sizes at compile time,
but the patch gives them at run time.

## Public interface

```rust
pub struct Config { pub old_size: u32, pub max_new_size: u32, pub sha256: [u8; 32] }

impl<O: ReadNorFlash, N: NorFlash> Patcher<'_, O, N> {
    pub fn new(old: O, new: N, config: Config, window: &mut [u8], page: &mut [u8]) -> Result<Self, _>;
    pub fn write(&mut self, patch: &[u8]) -> Result<(), _>; // Chunks of any size.
    pub fn finish(self) -> Result<u32, _>;                  // Size of the new image.
    pub fn finish_with<H: Sha256Hasher>(self, hasher: H) -> Result<u32, _>;
}

pub trait Sha256Hasher { fn update(&mut self, data: &[u8]); fn finalize(self) -> [u8; 32]; }
```

`AsyncPatcher` (feature `async`) has the same functions with the
`embedded-storage-async` traits. Both drive one core that does no input or
output, so there is only one decoder. Feature `heatshrink` is on by default.

## SHA-256 of the caller

The software SHA-256 is most of the flash, and many microcontrollers have a
SHA-256 engine. The patcher computes the hash only at the end, so `finish_with`
takes the implementation there. The patcher type gets no parameter, and the
caller holds the engine only during this call. The `sha2` crate stays a
dependency: the linker removes its code from a program that does not call
`finish`, and `tools/size` checks this for `Patcher`.

The trait returns no error. An engine that fails returns a value that does not
match, so the result is `HashMismatch`. This keeps `Error` as it is.

The trait is part of this crate. The traits of the `digest` crate would make its
version a part of the public interface.

## Rules

- The library only reads `old`. It never writes outside `new`.
- The new size in the patch header must not exceed `max_new_size`. Each segment
  must fit in the rest of the new image and of the old image. These checks come
  before the read or the write.
- The library erases each block of `new` just before the first write to it. It
  pads the last write with `0xFF`.
- `finish` reads the new image back from flash and compares its SHA-256. This
  also finds a write that failed without an error.
- A patch that ends early is an error. A byte after the end of the patch is an
  error.
- An empty new image is valid and writes nothing. `detools` writes a stream for
  it with `match-blocks` and none with `bsdiff`. Both are valid.
- The number of groups of segments that add no byte to the new image is at most
  64, plus one for each 8 bytes of the image. A `heatshrink` stream can hold
  thousands of bytes in each of its own bytes, so this limit keeps the work in
  proportion to the size of the image. `bsdiff` writes runs of more than a
  hundred such groups on repetitive images, so a limit on a run is not
  possible. `bsdiff` writes a group only after it finds a match of more than 8 bytes,
  and then it searches after that match. It thus writes at most one group for
  each 9 bytes of the new image, plus one, which is below the limit. Patches
  from `match-blocks` had at most one such group in a row in the measurements.
- The target needs pointers of 32 bits or more.
- After an error, the patcher refuses all calls.

## Left out

- **Saved state for a restart.** A restart is safe: the old image does not
  change, and the caller applies the patch again. A saved state needs a
  versioned format, an integrity check, a second parser for hostile input and
  more flash writes. It only saves the time of one patch.
- **In-place and `hdiffpatch` patches**, other compressions and data formats
  (`--data-format`). Each one has a specific error.
- **Download, signature check and slot selection.** The application does these.
