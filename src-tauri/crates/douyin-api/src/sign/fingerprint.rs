//! Browser fingerprint generation for `a_bogus`.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `utils/abogus.py` (`BrowserFingerprintGenerator`, L484+).
//!
//! The reference generates a random `1536|864|1560|939|0|30|0|0|…|Win32`-shaped
//! screen/window fingerprint string per request and feeds it to the ABogus
//! signer (the fingerprint bytes ride the signed payload verbatim). Only the
//! shape matters to the algorithm — the reference draws every dimension —
//! so this port keeps the exact draw ranges and the platform-per-browser
//! table, and takes the random source as a parameter so tests can pin it
//! (`rand` draws, like the reference's `random` module).

use rand::Rng;

/// Browser kinds the reference generator knows, with the navigator platform
/// each one reports (the trailing fingerprint field).
///
/// Mapping (reference `BrowserFingerprintGenerator.browsers`):
/// Chrome/Firefox/Edge → `Win32`, Safari → `MacIntel`; unknown browser names
/// fall back to Chrome, so do unknown strings here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    /// Chrome — `Win32`.
    Chrome,
    /// Firefox — `Win32`.
    Firefox,
    /// Safari — `MacIntel`.
    Safari,
    /// Edge — `Win32`.
    Edge,
}

impl BrowserKind {
    /// The navigator platform string the reference generator pairs with this
    /// browser (`generate_chrome_fingerprint` etc. → `_generate_fingerprint`).
    fn platform(self) -> &'static str {
        match self {
            BrowserKind::Chrome | BrowserKind::Firefox | BrowserKind::Edge => "Win32",
            BrowserKind::Safari => "MacIntel",
        }
    }
}

/// Generates one browser fingerprint string for `browser`, drawing every
/// dimension from `rng` — the reference's `generate_fingerprint`
/// (its `random.randint` bounds are inclusive; the ranges below match).
///
/// Shape: `inner_w|inner_h|outer_w|outer_h|0|screen_y|0|0|size_w|size_h|
/// avail_w|avail_h|inner_w|inner_h|24|24|platform` (17 fields, 16 pipes —
/// the reference's exact `f"…"` join).
pub fn generate_fingerprint(browser: BrowserKind, rng: &mut impl Rng) -> String {
    let inner_width = rng.random_range(1024..=1920);
    let inner_height = rng.random_range(768..=1080);
    let outer_width = inner_width + rng.random_range(24..=32);
    let outer_height = inner_height + rng.random_range(75..=90);
    let screen_x = 0;
    let screen_y = if rng.random_bool(0.5) { 0 } else { 30 };
    let size_width = rng.random_range(1024..=1920);
    let size_height = rng.random_range(768..=1080);
    let avail_width = rng.random_range(1280..=1920);
    let avail_height = rng.random_range(800..=1080);

    format!(
        "{inner_width}|{inner_height}|{outer_width}|{outer_height}|\
         {screen_x}|{screen_y}|0|0|{size_width}|{size_height}|\
         {avail_width}|{avail_height}|{inner_width}|{inner_height}|24|24|{}",
        browser.platform()
    )
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    use super::*;

    /// One generated fingerprint, split into its 17 fields.
    fn fields(browser: BrowserKind, seed: u64) -> Vec<String> {
        let fingerprint = generate_fingerprint(browser, &mut StdRng::seed_from_u64(seed));
        let parts: Vec<String> = fingerprint.split('|').map(str::to_owned).collect();
        assert_eq!(parts.len(), 17, "17 fields, 16 pipes: {fingerprint}");
        parts
    }

    #[test]
    fn shape_matches_the_reference_template() {
        let parts = fields(BrowserKind::Chrome, 1);
        // Fixed slots: screen_x=0 at index 4, the two 0|0 at 6/7, the
        // color-depth pair 24|24 at 14/15, the platform last.
        assert_eq!(parts[4], "0");
        assert_eq!(parts[6], "0");
        assert_eq!(parts[7], "0");
        assert_eq!(parts[14], "24");
        assert_eq!(parts[15], "24");
        assert_eq!(parts[16], "Win32");
        // inner_w/inner_h repeat at 0/1 and 12/13 (the reference repeats the
        // window size twice).
        assert_eq!(parts[0], parts[12]);
        assert_eq!(parts[1], parts[13]);
    }

    #[test]
    fn browsers_map_to_the_reference_platforms() {
        assert_eq!(fields(BrowserKind::Chrome, 2)[16], "Win32");
        assert_eq!(fields(BrowserKind::Firefox, 2)[16], "Win32");
        assert_eq!(fields(BrowserKind::Edge, 2)[16], "Win32");
        assert_eq!(fields(BrowserKind::Safari, 2)[16], "MacIntel");
    }

    #[test]
    fn every_draw_stays_inside_the_reference_ranges() {
        for seed in 0..200u64 {
            let parts = fields(BrowserKind::Chrome, seed);
            let inner_w: u32 = parts[0].parse().expect("inner_w numeric");
            let inner_h: u32 = parts[1].parse().expect("inner_h numeric");
            let outer_w: u32 = parts[2].parse().expect("outer_w numeric");
            let outer_h: u32 = parts[3].parse().expect("outer_h numeric");
            let screen_y: u32 = parts[5].parse().expect("screen_y numeric");
            let size_w: u32 = parts[8].parse().expect("size_w numeric");
            let size_h: u32 = parts[9].parse().expect("size_h numeric");
            let avail_w: u32 = parts[10].parse().expect("avail_w numeric");
            let avail_h: u32 = parts[11].parse().expect("avail_h numeric");
            assert!((1024..=1920).contains(&inner_w), "inner_w {inner_w}");
            assert!((768..=1080).contains(&inner_h), "inner_h {inner_h}");
            assert!((24..=32).contains(&(outer_w - inner_w)), "outer delta");
            assert!((75..=90).contains(&(outer_h - inner_h)), "outer delta");
            assert!(screen_y == 0 || screen_y == 30, "screen_y {screen_y}");
            assert!((1024..=1920).contains(&size_w), "size_w {size_w}");
            assert!((768..=1080).contains(&size_h), "size_h {size_h}");
            assert!((1280..=1920).contains(&avail_w), "avail_w {avail_w}");
            assert!((800..=1080).contains(&avail_h), "avail_h {avail_h}");
        }
    }

    #[test]
    fn seeded_generation_is_deterministic_and_varies_by_seed() {
        let a = generate_fingerprint(BrowserKind::Chrome, &mut StdRng::seed_from_u64(7));
        let b = generate_fingerprint(BrowserKind::Chrome, &mut StdRng::seed_from_u64(7));
        assert_eq!(a, b);
        // The 200-seed sweep above proves variety; a single differing seed
        // here pins it cheaply too (2^-24-ish collision odds per field set).
        let c = generate_fingerprint(BrowserKind::Chrome, &mut StdRng::seed_from_u64(8));
        assert_ne!(a, c);
    }

    /// The reference feeds the fingerprint into ABogus unmodified; the sign
    /// side consumes it as bytes. A generated fingerprint must therefore
    /// sign fine (pure-ASCII shape) — pinned from the ABogus side by the
    /// golden fixtures; here we only pin that generation itself is pure
    /// ASCII (no exotic char ever enters the signed payload).
    #[test]
    fn generated_fingerprints_are_pure_ascii() {
        for seed in 0..50u64 {
            let fingerprint =
                generate_fingerprint(BrowserKind::Edge, &mut StdRng::seed_from_u64(seed));
            assert!(
                fingerprint.is_ascii(),
                "non-ASCII fingerprint would break the ABogus byte walk: {fingerprint}"
            );
        }
    }
}
