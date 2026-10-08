//! QR code for the viewer link (handy for phones/tablets on the LAN).

use gpui_kit::*;
use qrcode::{Color, QrCode};

pub fn render(text: &str, module_px: f32) -> AnyElement {
    let Ok(code) = QrCode::new(text.as_bytes()) else {
        return div().child("QR unavailable").into_any_element();
    };
    let w = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let n = w + quiet * 2;
    let mut col = div().flex().flex_col().bg(rgb(0xffffff)).p(px(2.));
    for y in 0..n {
        let mut row = div().flex().flex_row();
        for x in 0..n {
            let dark = x >= quiet
                && y >= quiet
                && x < w + quiet
                && y < w + quiet
                && colors[(y - quiet) * w + (x - quiet)] == Color::Dark;
            row = row.child(div().size(px(module_px)).bg(if dark { rgb(0x000000) } else { rgb(0xffffff) }));
        }
        col = col.child(row);
    }
    col.into_any_element()
}
