//! The QR code: plain text inside, so a phone reads it without internet.

use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};

/// White border around the code, in modules (the standard asks for 4).
pub const QUIET: i32 = 4;

/// Bytes that fit at error correction level L, for versions 1 to 40.
const CAPACITY: [usize; 40] = [
    17, 32, 53, 78, 106, 134, 154, 192, 230, 271, 321, 367, 425, 458, 520, 586, 644, 718, 792, 858, 929, 1003, 1091,
    1171, 1273, 1367, 1465, 1528, 1628, 1732, 1840, 1952, 2068, 2188, 2303, 2431, 2563, 2699, 2809, 2953,
];

/// The largest version used: more text makes a code that phones read badly
/// from a screen.
pub const MAX_VERSION: u8 = 25;

pub fn capacity(version: u8) -> usize {
    CAPACITY[(version.clamp(1, 40) - 1) as usize]
}

/// Modules of a version, with its white border.
pub fn modules(version: u8) -> i32 {
    17 + 4 * version as i32 + 2 * QUIET
}

/// The largest version of which `side` pixels (or character cells) show
/// every module with at least `min` of them.
pub fn version_for(side: i32, min: i32) -> u8 {
    (1..=MAX_VERSION).rev().find(|&v| modules(v) * min <= side).unwrap_or(1)
}

pub struct Code(QrCode);

impl Code {
    /// `text` must fit into `version` (see `capacity`); a longer one is cut.
    pub fn new(text: &str, version: u8) -> Code {
        let version = version.clamp(1, 40);
        let bytes = &text.as_bytes()[..text.len().min(capacity(version))];
        let seg = [QrSegment::make_bytes(bytes)];
        let code = QrCode::encode_segments_advanced(
            &seg,
            QrCodeEcc::Low,
            Version::new(1),
            Version::new(version),
            None,
            true, // better error correction where there is room for it
        );
        Code(code.expect("the text was cut to fit"))
    }

    /// Modules on each side, without the border.
    pub fn size(&self) -> i32 {
        self.0.size()
    }

    /// Dark? The border and everything outside is light.
    pub fn dark(&self, x: i32, y: i32) -> bool {
        self.0.get_module(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacities_are_the_librarys() {
        for v in 1..=40u8 {
            let full = "a".repeat(capacity(v));
            let c = Code::new(&full, v);
            assert_eq!(c.size(), 17 + 4 * v as i32, "version {v}");
        }
    }

    #[test]
    fn versions_for_sizes() {
        assert_eq!(version_for(125 * 4, 4), 25);
        assert_eq!(version_for(10_000, 1), 25);
        assert_eq!(version_for(124 * 4, 4), 24);
        assert_eq!(version_for(10, 1), 1);
    }
}
