//! Embedded tray and menu icons, decoded once per state variant.

use std::io::Cursor;
use std::sync::LazyLock;
use tdp_core::ipc::ProfileSummary;

/// Visual state represented by the tray and header icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Silent,
    Balanced,
    Performance,
    Turbo,
    Warning,
}

const SILENT_24: &[u8] = include_bytes!("../assets/tray-silent-24.png");
const SILENT_32: &[u8] = include_bytes!("../assets/tray-silent-32.png");
const SILENT_64: &[u8] = include_bytes!("../assets/tray-silent-64.png");

const BALANCED_24: &[u8] = include_bytes!("../assets/tray-balanced-24.png");
const BALANCED_32: &[u8] = include_bytes!("../assets/tray-balanced-32.png");
const BALANCED_64: &[u8] = include_bytes!("../assets/tray-balanced-64.png");

const PERFORMANCE_24: &[u8] = include_bytes!("../assets/tray-performance-24.png");
const PERFORMANCE_32: &[u8] = include_bytes!("../assets/tray-performance-32.png");
const PERFORMANCE_64: &[u8] = include_bytes!("../assets/tray-performance-64.png");

const TURBO_24: &[u8] = include_bytes!("../assets/tray-turbo-24.png");
const TURBO_32: &[u8] = include_bytes!("../assets/tray-turbo-32.png");
const TURBO_64: &[u8] = include_bytes!("../assets/tray-turbo-64.png");

const WARNING_24: &[u8] = include_bytes!("../assets/tray-warning-24.png");
const WARNING_32: &[u8] = include_bytes!("../assets/tray-warning-32.png");
const WARNING_64: &[u8] = include_bytes!("../assets/tray-warning-64.png");

static SILENT_PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[SILENT_24, SILENT_32, SILENT_64]));
static BALANCED_PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[BALANCED_24, BALANCED_32, BALANCED_64]));
static PERFORMANCE_PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[PERFORMANCE_24, PERFORMANCE_32, PERFORMANCE_64]));
static TURBO_PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[TURBO_24, TURBO_32, TURBO_64]));
static WARNING_PIXMAPS: LazyLock<Vec<ksni::Icon>> =
    LazyLock::new(|| decode_set(&[WARNING_24, WARNING_32, WARNING_64]));

/// Maps the active profile name (or its wattage rank among configured profiles) to an icon state.
pub fn classify_profile(active_name: &str, ordered: &[&ProfileSummary]) -> IconKind {
    let lower = active_name.to_ascii_lowercase();
    if contains_any(
        &lower,
        &["silent", "quiet", "eco", "low", "saver", "battery"],
    ) {
        return IconKind::Silent;
    }
    if contains_any(
        &lower,
        &["turbo", "max", "boost", "extreme", "overdrive", "high"],
    ) {
        return IconKind::Turbo;
    }
    if contains_any(&lower, &["perf", "fast", "sport", "gaming"]) {
        return IconKind::Performance;
    }
    if contains_any(&lower, &["bal", "normal", "default", "stock", "medium"]) {
        return IconKind::Balanced;
    }

    if ordered.len() <= 1 {
        return IconKind::Balanced;
    }
    let Some(pos) = ordered.iter().position(|p| p.name == active_name) else {
        return IconKind::Balanced;
    };
    let ratio = pos as f64 / (ordered.len() - 1) as f64;
    if ratio <= 0.25 {
        IconKind::Silent
    } else if ratio <= 0.55 {
        IconKind::Balanced
    } else if ratio <= 0.85 {
        IconKind::Performance
    } else {
        IconKind::Turbo
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Returns ARGB32 pixmaps at 24×24, 32×32, and 64×64 for StatusNotifierItem hosts.
pub fn tray_pixmaps(kind: IconKind) -> Vec<ksni::Icon> {
    match kind {
        IconKind::Silent => SILENT_PIXMAPS.clone(),
        IconKind::Balanced => BALANCED_PIXMAPS.clone(),
        IconKind::Performance => PERFORMANCE_PIXMAPS.clone(),
        IconKind::Turbo => TURBO_PIXMAPS.clone(),
        IconKind::Warning => WARNING_PIXMAPS.clone(),
    }
}

/// Returns the 24×24 PNG bytes for `com.canonical.dbusmenu` `icon-data`.
pub fn menu_png(kind: IconKind) -> Vec<u8> {
    match kind {
        IconKind::Silent => SILENT_24,
        IconKind::Balanced => BALANCED_24,
        IconKind::Performance => PERFORMANCE_24,
        IconKind::Turbo => TURBO_24,
        IconKind::Warning => WARNING_24,
    }
    .to_vec()
}

fn decode_set(pngs: &[&[u8]]) -> Vec<ksni::Icon> {
    pngs.iter().map(|bytes| decode_png_argb32(bytes)).collect()
}

fn decode_png_argb32(bytes: &[u8]) -> ksni::Icon {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("embedded icon PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size()];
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
        width: info.width as i32,
        height: info.height as i32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, stapm_w: u32) -> ProfileSummary {
        ProfileSummary {
            name: name.into(),
            stapm_w,
            slow_w: stapm_w,
            fast_w: stapm_w + 5,
            temp_c: 90,
            active: false,
        }
    }

    #[test]
    fn all_icon_sets_decode_to_three_argb_pixmaps() {
        for kind in [
            IconKind::Silent,
            IconKind::Balanced,
            IconKind::Performance,
            IconKind::Turbo,
            IconKind::Warning,
        ] {
            let pixmaps = tray_pixmaps(kind);
            let dims: Vec<(i32, i32)> = pixmaps.iter().map(|p| (p.width, p.height)).collect();
            assert_eq!(dims, [(24, 24), (32, 32), (64, 64)], "{kind:?}");
            for icon in &pixmaps {
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
                // ARGB32 network byte order: byte 0 of each pixel is alpha.
                assert!(
                    icon.data.chunks_exact(4).any(|px| px[0] > 0),
                    "{kind:?} {}x{} has no visible pixels",
                    icon.width,
                    icon.height
                );
            }
            assert!(menu_png(kind).starts_with(b"\x89PNG\r\n\x1a\n"));
        }
    }

    #[test]
    fn classifies_default_and_keyword_names() {
        assert_eq!(classify_profile("silent", &[]), IconKind::Silent);
        assert_eq!(classify_profile("Ultra_Eco", &[]), IconKind::Silent);
        assert_eq!(classify_profile("balanced", &[]), IconKind::Balanced);
        assert_eq!(classify_profile("Performance", &[]), IconKind::Performance);
        assert_eq!(classify_profile("turbo", &[]), IconKind::Turbo);
        assert_eq!(classify_profile("max_boost", &[]), IconKind::Turbo);
    }

    #[test]
    fn classifies_custom_names_by_wattage_rank() {
        let p1 = profile("alpha", 8);
        let p2 = profile("beta", 15);
        let p3 = profile("gamma", 22);
        let p4 = profile("delta", 30);
        let ordered = [&p1, &p2, &p3, &p4];

        assert_eq!(classify_profile("alpha", &ordered), IconKind::Silent);
        assert_eq!(classify_profile("beta", &ordered), IconKind::Balanced);
        assert_eq!(classify_profile("gamma", &ordered), IconKind::Performance);
        assert_eq!(classify_profile("delta", &ordered), IconKind::Turbo);

        // Single custom profile falls back to Balanced.
        assert_eq!(classify_profile("custom", &[&p2]), IconKind::Balanced);
    }
}
