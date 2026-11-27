//! Pre-baked 1-bit splash frames generated from the Rust In Synth wordmark.
//!
//! Each frame is already packed in the Canvas/SH1106 page format, so display
//! rendering is a fixed 1 KB copy on the Core 0 UI task.

pub const LOGO_FRAME_COUNT: usize = 60;
pub const LOGO_FRAME_BYTES: usize = 128 * 8;

static LOGO_FRAMES: &[u8; LOGO_FRAME_COUNT * LOGO_FRAME_BYTES] =
    include_bytes!("logo_splash.dat");

pub fn logo_frame(index: usize) -> &'static [u8; LOGO_FRAME_BYTES] {
    let index = index.min(LOGO_FRAME_COUNT - 1);
    let start = index * LOGO_FRAME_BYTES;
    LOGO_FRAMES[start..start + LOGO_FRAME_BYTES]
        .try_into()
        .expect("logo frame size")
}
