//! The PC's old text mode. A BIOS start without a graphics mode (the live
//! USB, above all) has it until the graphics driver comes: 80 by 25 cells in
//! the video memory, each a character and its colours. The code is written
//! right into them while the console itself is hidden, so nothing that Linux
//! writes can be seen, and the letters stay the ones the BIOS has loaded.

use crate::qr::{Code, QUIET};
use crate::sys;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};

const MEMORY: u64 = 0xb8000;
/// Black on light grey. (With white the cells would blink.)
const PAPER: u16 = 0x7000;
const EMPTY: u16 = 0x0720;

pub struct TextMode(File);

impl TextMode {
    pub fn open() -> Option<TextMode> {
        if !sys::console_drivers().iter().any(|n| n.contains("VGA+")) {
            return None;
        }
        OpenOptions::new().write(true).custom_flags(libc::O_CLOEXEC).open("/dev/mem").ok().map(TextMode)
    }

    pub fn draw(&self, cells: &[u16]) -> io::Result<()> {
        let bytes: Vec<u8> = cells.iter().flat_map(|c| c.to_le_bytes()).collect();
        self.0.write_all_at(&bytes, MEMORY)
    }
}

/// The code in the middle of `cols` by `rows` cells, two modules in each:
/// half blocks, as code page 437 has them.
pub fn cells(code: &Code, cols: i32, rows: i32) -> Vec<u16> {
    let side = code.size() + 2 * QUIET;
    let (left, top) = ((cols - side).max(0) / 2, (rows - (side + 1) / 2).max(0) / 2);
    let mut out = Vec::with_capacity((cols * rows) as usize);
    for row in 0..rows {
        for col in 0..cols {
            let (x, y) = (col - left, (row - top) * 2);
            if x < 0 || x >= side || y < 0 || y >= side {
                out.push(EMPTY);
                continue;
            }
            let dark = |y: i32| code.dark(x - QUIET, y - QUIET);
            out.push(PAPER | match (dark(y), dark(y + 1)) {
                (false, false) => 0x20,
                (true, false) => 0xdf,
                (false, true) => 0xdc,
                (true, true) => 0xdb,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qr;

    #[test]
    fn the_code_stands_in_the_middle() {
        let version = qr::version_for(50, 1);
        let code = Code::new(&"x".repeat(qr::capacity(version)), version);
        let c = cells(&code, 80, 25);
        assert_eq!(c.len(), 80 * 25);
        // 49 modules wide: 15 empty columns before it, 16 after it
        assert_eq!((c[14], c[15], c[63], c[64]), (EMPTY, 0x7020, 0x7020, EMPTY));
        // Two rows of border, then the top edge of the finder pattern: dark,
        // with light under it but for its left side
        let row = &c[2 * 80..3 * 80];
        assert_eq!(&row[18..27], [0x7020, 0x70db, 0x70df, 0x70df, 0x70df, 0x70df, 0x70df, 0x70db, 0x7020]);
        // Every module is where the code has it
        for y in 0..code.size() {
            for x in 0..code.size() {
                let cell = c[((y + QUIET) / 2 * 80 + 15 + QUIET + x) as usize] & 0xff;
                let half = if (y + QUIET) % 2 == 0 { [0xdf, 0xdb] } else { [0xdc, 0xdb] };
                assert_eq!(half.contains(&cell), code.dark(x, y), "{x} {y}");
            }
        }
    }
}
