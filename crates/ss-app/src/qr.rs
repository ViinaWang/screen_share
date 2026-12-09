//! QR codes: the viewer link (handy for phones/tablets on the LAN) and the control-key image.

use gpui_kit::*;
use qrcode::{Color, QrCode};

/// Quiet zone in modules: narrow on screen, the full 4 of the spec in saved images (which may be
/// re-photographed or cropped).
const QUIET_SCREEN: usize = 2;
#[cfg(any(windows, test))]
const QUIET_IMAGE: usize = 4;

/// Dark/light modules including the quiet zone, row by row, and the side length.
fn modules(text: &str, quiet: usize) -> Option<(Vec<bool>, usize)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let n = w + quiet * 2;
    let mut out = vec![false; n * n];
    for y in 0..w {
        for x in 0..w {
            out[(y + quiet) * n + x + quiet] = colors[y * w + x] == Color::Dark;
        }
    }
    Some((out, n))
}

pub fn render(text: &str, module_px: f32) -> AnyElement {
    let Some((dark, n)) = modules(text, QUIET_SCREEN) else {
        return div().child("QR unavailable").into_any_element();
    };
    let mut col = div().flex().flex_col().bg(rgb(0xffffff)).p(px(2.));
    for y in 0..n {
        let mut row = div().flex().flex_row();
        for x in 0..n {
            row = row.child(div().size(px(module_px)).bg(if dark[y * n + x] { rgb(0x000000) } else { rgb(0xffffff) }));
        }
        col = col.child(row);
    }
    col.into_any_element()
}

/// The QR code as an 8-bit grayscale PNG, `module_px` pixels per module.
#[cfg(any(windows, test))]
pub fn png(text: &str, module_px: usize) -> Option<Vec<u8>> {
    let (dark, n) = modules(text, QUIET_IMAGE)?;
    let side = n * module_px;
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        for x in 0..side {
            pixels.push(if dark[(y / module_px) * n + x / module_px] { 0u8 } else { 255 });
        }
    }
    let mut out = vec![];
    let mut enc = png::Encoder::new(&mut out, side as u32, side as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().ok()?;
    w.write_image_data(&pixels).ok()?;
    w.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_has_header_and_size() {
        let bytes = super::png("http://192.168.1.10:7800/#ck=00", 8).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let d = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let (w, h) = (d.info().width, d.info().height);
        assert_eq!(w, h);
        assert_eq!(w % 8, 0);
    }
}
