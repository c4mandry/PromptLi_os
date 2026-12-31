//! Drawing on the screen without any graphics program: /dev/fb0. The
//! firmware's framebuffer is there half a second after the kernel starts;
//! later the graphics driver replaces it with its own.

use crate::picture::{BLACK, Picture};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};

const FBIOGET_VSCREENINFO: libc::c_ulong = 0x4600;
const FBIOPUT_VSCREENINFO: libc::c_ulong = 0x4601;
const FBIOGET_FSCREENINFO: libc::c_ulong = 0x4602;
const FBIOGET_CON2FBMAP: libc::c_ulong = 0x460F;
const FB_ACTIVATE_FORCE: u32 = 128;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Bits {
    offset: u32,
    length: u32,
    msb_right: u32,
}

/// struct fb_var_screeninfo
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Var {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: Bits,
    green: Bits,
    blue: Bits,
    transp: Bits,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    timing: [u32; 15],
}

/// struct fb_fix_screeninfo
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Fix {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    kind: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

pub struct Fb {
    file: File,
    var: Var,
    line: usize,
    name: String,
}

/// The number of the framebuffer that text console `vt` shows on.
fn console_fb(vt: u32) -> u32 {
    #[repr(C)]
    struct Map {
        console: u32,
        framebuffer: u32,
    }
    let mut m = Map { console: vt, framebuffer: 0 };
    let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_CLOEXEC).open("/dev/fb0") else { return 0 };
    let ok = unsafe { libc::ioctl(f.as_raw_fd(), FBIOGET_CON2FBMAP as _, &mut m) } == 0;
    if ok && m.framebuffer < 32 { m.framebuffer } else { 0 }
}

/// Which driver shows text console `vt` right now ("EFI VGA", "amdgpudrmfb").
fn driver(n: u32) -> String {
    fs::read_to_string(format!("/sys/class/graphics/fb{n}/name")).unwrap_or_default().trim().to_string()
}

impl Fb {
    pub fn open(vt: u32) -> Option<Fb> {
        let n = console_fb(vt);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC)
            .open(format!("/dev/fb{n}"))
            .ok()?;
        let mut var = Var::default();
        let mut fix = Fix::default();
        unsafe {
            if libc::ioctl(file.as_raw_fd(), FBIOGET_VSCREENINFO as _, &mut var) != 0
                || libc::ioctl(file.as_raw_fd(), FBIOGET_FSCREENINFO as _, &mut fix) != 0
            {
                return None;
            }
        }
        // Packed pixels in true colour, 16 to 32 bits: everything of the last
        // twenty years. (VGA's planes and palettes: the caller uses text.)
        let packed = fix.kind == 0 && matches!(fix.visual, 2 | 4) && matches!(var.bits_per_pixel, 16 | 24 | 32);
        if !packed || var.xres < 320 || var.yres < 200 || fix.line_length == 0 {
            return None;
        }
        Some(Fb { file, var, line: fix.line_length as usize, name: driver(n) })
    }

    pub fn w(&self) -> i32 {
        self.var.xres as i32
    }

    pub fn h(&self) -> i32 {
        self.var.yres as i32
    }

    /// Something that changes when another driver or another resolution came.
    pub fn identity(&self) -> (String, u32, u32) {
        (self.name.clone(), self.var.xres, self.var.yres)
    }

    /// A graphics driver that has just started may not show its (empty)
    /// framebuffer yet while the console is in graphics mode: ask for it.
    pub fn show(&self) {
        let mut v = self.var;
        v.activate = FB_ACTIVATE_FORCE;
        unsafe { libc::ioctl(self.file.as_raw_fd(), FBIOPUT_VSCREENINFO as _, &mut v) };
    }

    fn pixel(&self, rgb: u32) -> u32 {
        // 8 bits of a colour in as many as the screen has
        let part = |b: Bits, v: u32| -> u32 {
            match b.length {
                0 => 0,
                n @ 1..=8 => (v >> (8 - n)) << b.offset,
                n => (v << (n.min(16) - 8) | v >> (16 - n.min(16))) << b.offset,
            }
        };
        let v = &self.var;
        let opaque = mask(v.transp);
        part(v.red, rgb >> 16 & 0xff) | part(v.green, rgb >> 8 & 0xff) | part(v.blue, rgb & 0xff) | opaque
    }

    /// Put a picture on the screen; what lies outside is cut off.
    pub fn draw(&self, p: &Picture, x: i32, y: i32) -> io::Result<()> {
        let bytes = self.var.bits_per_pixel as usize / 8;
        let (x0, x1) = (x.clamp(0, self.w()), (x + p.w).clamp(0, self.w()));
        if x1 <= x0 {
            return Ok(());
        }
        let mut row = Vec::with_capacity((x1 - x0) as usize * bytes);
        // Pictures here have few colours, in long runs.
        let mut last = (p.px.first().copied().unwrap_or(0), 0u32);
        last.1 = self.pixel(last.0);
        let mut previous: Option<(usize, usize)> = None;
        for sy in 0..p.h {
            let dy = y + sy;
            if dy < 0 || dy >= self.h() {
                continue;
            }
            let from = (sy * p.w + (x0 - x)) as usize;
            let src = &p.px[from..from + (x1 - x0) as usize];
            // A row like the one before needs no second conversion.
            let same = previous.is_some_and(|(a, b)| p.px[a..b] == *src);
            if !same {
                row.clear();
                for &c in src {
                    if c != last.0 {
                        last = (c, self.pixel(c));
                    }
                    row.extend_from_slice(&last.1.to_le_bytes()[..bytes]);
                }
            }
            previous = Some((from, from + src.len()));
            self.write_row(&row, x0, dy)?;
        }
        Ok(())
    }

    fn write_row(&self, row: &[u8], x: i32, y: i32) -> io::Result<()> {
        let bytes = self.var.bits_per_pixel as usize / 8;
        let at = (self.var.yoffset as usize + y as usize) * self.line + (self.var.xoffset as usize + x as usize) * bytes;
        self.file.write_all_at(row, at as u64)
    }

    pub fn clear(&self) -> io::Result<()> {
        let row = vec![self.pixel(BLACK); self.w() as usize];
        let bytes = self.var.bits_per_pixel as usize / 8;
        let raw: Vec<u8> = row.iter().flat_map(|p| p.to_le_bytes()[..bytes].to_vec()).collect();
        for y in 0..self.h() {
            self.write_row(&raw, 0, y)?;
        }
        Ok(())
    }

    /// Is the pixel there still `rgb`? (Has the console drawn over it?)
    pub fn is(&self, x: i32, y: i32, rgb: u32) -> bool {
        let bytes = self.var.bits_per_pixel as usize / 8;
        let at = (self.var.yoffset as usize + y as usize) * self.line + (self.var.xoffset as usize + x as usize) * bytes;
        let mut b = [0u8; 4];
        // Only the colour bits: some drivers read the unused byte back as 0.
        let colour = mask(self.var.red) | mask(self.var.green) | mask(self.var.blue);
        match self.file.read_exact_at(&mut b[..bytes], at as u64) {
            Ok(()) => u32::from_le_bytes(b) & colour == self.pixel(rgb) & colour,
            Err(_) => false,
        }
    }
}

/// The bits of a pixel that belong to one colour.
fn mask(b: Bits) -> u32 {
    if b.length == 0 || b.length > 16 { 0 } else { ((1u32 << b.length) - 1) << b.offset }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_structures_have_their_sizes() {
        // sizeof() in <linux/fb.h> on x86-64
        assert_eq!(std::mem::size_of::<Var>(), 160);
        assert_eq!(std::mem::size_of::<Fix>(), 80);
        assert_eq!(std::mem::offset_of!(Fix, line_length), 48);
    }

    fn fake(bpp: u32, r: u32, g: u32, b: u32, lens: (u32, u32, u32), path: &std::path::Path) -> Fb {
        let bits = |offset, length| Bits { offset, length, msb_right: 0 };
        let var = Var {
            xres: 320,
            yres: 200,
            bits_per_pixel: bpp,
            red: bits(r, lens.0),
            green: bits(g, lens.1),
            blue: bits(b, lens.2),
            ..Var::default()
        };
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path).unwrap();
        let line = 320 * bpp as usize / 8 + 64; // padding at the end of a line, as real ones have
        file.set_len((line * 200) as u64).unwrap();
        Fb { file, var, line, name: "test".into() }
    }

    #[test]
    fn pictures_land_where_they_should() {
        let path = std::env::temp_dir().join(format!("zyvon-qr-fb-{}", std::process::id()));
        let kinds = [
            (32, 16, 8, 0, (8, 8, 8)),
            (32, 20, 10, 0, (10, 10, 10)),
            (24, 16, 8, 0, (8, 8, 8)),
            (16, 11, 5, 0, (5, 6, 5)),
        ];
        for (bpp, r, g, b, lens) in kinds {
            let fb = fake(bpp, r, g, b, lens, &path);
            let mut p = Picture::new(10, 10, 0xffffff);
            p.rect(5, 0, 5, 10, 0xd70a53);
            fb.draw(&p, 100, 50).unwrap();
            assert!(fb.is(100, 50, 0xffffff) && fb.is(104, 59, 0xffffff), "{bpp}");
            assert!(fb.is(105, 50, 0xd70a53) && fb.is(109, 59, 0xd70a53), "{bpp}");
            assert!(fb.is(99, 50, 0) && fb.is(110, 50, 0) && fb.is(100, 49, 0) && fb.is(100, 60, 0), "{bpp}");
            // over the edges: cut off, not wrapped to the next line
            fb.draw(&p, 315, 195).unwrap();
            assert!(fb.is(319, 199, 0xffffff) && fb.is(0, 196, 0), "{bpp}");
            fb.draw(&p, -5, -5).unwrap();
            assert!(fb.is(0, 0, 0xd70a53) && fb.is(5, 0, 0), "{bpp}");
            fb.clear().unwrap();
            assert!(fb.is(0, 0, 0) && fb.is(105, 50, 0), "{bpp}");
        }
        std::fs::remove_file(&path).unwrap();
    }
}
