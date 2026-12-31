/// A SHA-256 computation that the caller supplies, for example a hardware
/// engine.
///
/// Give it to `finish_with`. The patcher calls [`update`](Self::update) with the
/// new image, in order and in parts of any size, then
/// [`finalize`](Self::finalize). The result must be the SHA-256 of these bytes:
/// it is the check that the new image is correct.
pub trait Sha256Hasher {
    /// Adds the next bytes of the new image.
    fn update(&mut self, data: &[u8]);

    /// Returns the SHA-256 of all the bytes.
    fn finalize(self) -> [u8; 32];
}
