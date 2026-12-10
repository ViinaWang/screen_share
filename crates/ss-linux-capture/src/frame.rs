use anyhow::{Result, ensure};
use std::time::Instant;

pub(crate) const MAX_WIDTH: u32 = 7680;
pub(crate) const MAX_HEIGHT: u32 = 4320;
pub(crate) const MAX_MAPPED_BYTES: usize = 160 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

/// CPU-readable packed rows in their negotiated channel order. No padding,
/// compositing, orientation correction, scaling or encoding is performed here.
#[derive(Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Local monotonic time when the consumer dequeued the buffer.
    pub captured_at: Instant,
    pub bytes: Box<[u8]>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

impl Layout {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=MAX_WIDTH).contains(&self.width) && (1..=MAX_HEIGHT).contains(&self.height),
            "native portal capture size is outside the 7680×4320 raw-frame limit"
        );
        Ok(())
    }

    pub fn copy(
        &self,
        data: &[u8],
        offset: u32,
        size: u32,
        stride: i32,
        captured_at: Instant,
    ) -> Result<Frame> {
        self.validate()?;
        ensure!(
            data.len() <= MAX_MAPPED_BYTES,
            "oversized shared frame buffer"
        );
        let row = self.width as usize * 4;
        let height = self.height as usize;
        let stride = usize::try_from(stride)?;
        ensure!(
            stride >= row && stride <= data.len(),
            "invalid packed frame stride"
        );
        let needed = (height - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(row))
            .ok_or_else(|| anyhow::anyhow!("frame layout overflow"))?;
        let offset = offset as usize;
        let size = size as usize;
        ensure!(
            needed <= size && offset <= data.len() && size <= data.len() - offset,
            "truncated or wrapping shared frame chunk"
        );
        // Never read row padding or adjacent data outside this chunk.
        let pixels = &data[offset..offset + needed];
        let bytes = if stride == row {
            Box::from(pixels)
        } else {
            let mut packed = Vec::with_capacity(row * height);
            for i in 0..height {
                let start = i * stride;
                packed.extend_from_slice(&pixels[start..start + row]);
            }
            packed.into_boxed_slice()
        };
        Ok(Frame {
            width: self.width,
            height: self.height,
            format: self.format,
            captured_at,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Layout = Layout {
        width: 2,
        height: 2,
        format: PixelFormat::Bgrx,
    };

    #[test]
    fn copies_nonzero_offset_padded_rows_without_other_bytes() {
        let raw = [
            0xee, 1, 2, 3, 4, 5, 6, 7, 8, 0xff, 9, 10, 11, 12, 13, 14, 15, 16, 0xee,
        ];
        let time = Instant::now();
        let f = LAYOUT.copy(&raw, 1, 17, 9, time).unwrap();
        assert_eq!(&*f.bytes, &(1..=16).collect::<Vec<_>>());
        assert_eq!(f.captured_at, time);
        assert_eq!((f.width, f.height, f.format), (2, 2, PixelFormat::Bgrx));
    }

    #[test]
    fn packed_rgb_and_alpha_channels_are_left_as_advertised() {
        let raw = [52, 10, 177, 255, 14, 222, 144, 0];
        for format in [
            PixelFormat::Bgrx,
            PixelFormat::Bgra,
            PixelFormat::Rgbx,
            PixelFormat::Rgba,
        ] {
            let f = Layout {
                width: 2,
                height: 1,
                format,
            }
            .copy(&raw, 0, 8, 8, Instant::now())
            .unwrap();
            assert_eq!(f.format, format);
            assert_eq!(&*f.bytes, &raw);
        }
    }

    #[test]
    fn bounds_bad_stride_short_or_wrapping_chunk_and_dimensions() {
        let now = Instant::now();
        let bytes = [0; 32];
        for (offset, size, stride) in [
            (0, 32, -8),
            (0, 32, 0),
            (0, 32, 7),
            (0, 15, 8),
            (0, 32, i32::MAX),
            (8, 32, 8),
            (u32::MAX, 32, 8),
            (0, u32::MAX, 8),
        ] {
            assert!(LAYOUT.copy(&bytes, offset, size, stride, now).is_err());
        }
        for (width, height) in [(0, 2), (2, 0), (u32::MAX, 2), (2, 4321)] {
            assert!(
                Layout {
                    width,
                    height,
                    ..LAYOUT
                }
                .copy(&bytes, 0, 32, 8, now)
                .is_err()
            );
        }
    }
}
