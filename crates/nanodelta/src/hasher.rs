/// A SHA-256 computation that the caller supplies, for example a hardware
/// engine.
///
/// Give it to `finish_with`. The patcher calls [`update`](Self::update) with the
/// new image, in order and in parts of any size, then
/// [`finalize`](Self::finalize). The result must be the SHA-256 of these bytes:
/// it is the check that the new image is correct.
///
/// The patcher trusts the result. No function of this trait returns an error. If
/// the engine fails, return a value that cannot be the SHA-256 of the image, for
/// example zeros: `finish_with` then returns `HashMismatch`. Never return the
/// result of an earlier computation.
///
/// The patcher can drop the hasher without a call of `finalize`: after an error,
/// or when the caller drops the future of `AsyncPatcher`. If the engine needs a
/// release, do it in `Drop`.
///
/// The hasher is on the stack, and the future of `AsyncPatcher::finish_with` can
/// hold two copies of it. Keep it small, or implement the trait for
/// `&mut Engine`.
pub trait Sha256Hasher {
    /// Adds the next bytes of the new image.
    fn update(&mut self, data: &[u8]);

    /// Returns the SHA-256 of all the bytes.
    fn finalize(self) -> [u8; 32];
}
