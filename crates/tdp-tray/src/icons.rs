//! Embedded tray icon, decoded once.

use std::io::Cursor;
use std::sync::LazyLock;

const ICON_24: &[u8] = include_bytes!("../assets/tray-24.png");
const ICON_32: &[u8] = include_bytes!("../assets/tray-32.png");
const ICON_64: &[u8] = include_bytes!("../assets/tray-64.png");

static PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[ICON_24, ICON_32, ICON_64]));

/// Returns ARGB32 pixmaps at 24×24, 32×32, and 64×64 for `StatusNotifierItem` hosts.
pub fn tray_pixmaps() -> Vec<ksni::Icon> {
    PIXMAPS.clone()
}

fn decode_set(pngs: &[&[u8]]) -> Vec<ksni::Icon> {
    pngs.iter().map(|bytes| decode_png_argb32(bytes)).collect()
}

fn decode_png_argb32(bytes: &[u8]) -> ksni::Icon {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("embedded icon PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("embedded icon PNG size")];
    let info = reader
        .next_frame(&mut buf)
        .expect("embedded icon PNG frame");
    assert_eq!(
        info.color_type,
        png::ColorType::Rgba,
        "embedded icon must decode to RGBA"
    );
    let data_len = info.buffer_size();
    let mut data = buf[..data_len].to_vec();
    for pixel in data.chunks_exact_mut(4) {
        pixel.rotate_right(1);
    }
    ksni::Icon {
        width: i32::try_from(info.width).expect("icon width"),
        height: i32::try_from(info.height).expect("icon height"),
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_decodes_to_three_argb_pixmaps() {
        let pixmaps = tray_pixmaps();
        let dims: Vec<(i32, i32)> = pixmaps.iter().map(|p| (p.width, p.height)).collect();
        assert_eq!(dims, [(24, 24), (32, 32), (64, 64)]);
        for icon in &pixmaps {
            assert_eq!(
                icon.data.len(),
                usize::try_from(icon.width * icon.height * 4).unwrap()
            );
            // ARGB32 network byte order: byte 0 of each pixel is alpha.
            assert!(
                icon.data.chunks_exact(4).any(|px| px[0] > 0),
                "{}x{} has no visible pixels",
                icon.width,
                icon.height
            );
        }
    }
}
