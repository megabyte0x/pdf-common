//! Resource limits applied while decoding untrusted files.

use crate::error::DecodeError;

/// Bounds on what a decode may allocate. Every check happens before the
/// corresponding allocation, so a hostile file cannot make the decoder
/// reserve more than these limits allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest canvas width accepted, in pixels. Default: 16 384.
    pub max_width_px: u32,
    /// Largest canvas height accepted, in pixels. Default: 16 384.
    pub max_height_px: u32,
    /// Largest canvas area accepted, in pixels. Default: 2^28 (256 Mi).
    pub max_pixels: u64,
    /// Largest number of animation frames accepted. Default: 4 096.
    pub max_frames: u32,
    /// Largest total number of output pixels for a whole animation
    /// (canvas area times frame count). Default: 2^30.
    pub max_animation_pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_width_px: 16_384,
            max_height_px: 16_384,
            max_pixels: 1 << 28,
            max_frames: 4_096,
            max_animation_pixels: 1 << 30,
        }
    }
}

impl Limits {
    /// Checks a canvas or frame size against the limits.
    pub(crate) fn check_canvas(&self, width_px: u32, height_px: u32) -> Result<(), DecodeError> {
        if width_px == 0 || height_px == 0 {
            return Err(DecodeError::Malformed("zero image dimension"));
        }
        if width_px > self.max_width_px || height_px > self.max_height_px {
            return Err(DecodeError::LimitExceeded("image dimension"));
        }
        if u64::from(width_px) * u64::from(height_px) > self.max_pixels {
            return Err(DecodeError::LimitExceeded("image area"));
        }
        Ok(())
    }
}
