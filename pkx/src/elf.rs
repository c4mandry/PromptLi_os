//! What a program or library needs, read from the file itself (64-bit
//! x86-64 ELF): the libraries it loads, the symbol versions it wants from
//! each of them, and the symbols it uses and offers.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Elf {
    pub soname: Option<String>,
    pub needed: Vec<String>,
    pub rpath: Option<String>,
    pub runpath: Option<String>,
    /// The loader it asks for: set for programs, not for libraries.
    pub interp: Option<String>,
    /// (library, version) pairs that must exist, or it does not start.
    pub verneed: Vec<(String, String)>,
    /// The functions it takes from each library that has versions. (A
    /// version mark can stay while what is behind it changes: Qt's
    /// Qt_6_PRIVATE_API.)
    pub wants: HashMap<String, Vec<String>>,
    /// Versions this library offers.
    pub verdef: HashSet<String>,
    /// Symbols it uses and does not have, without a version (a versioned
    /// one is covered by `verneed`); weak ones may be missing.
    pub undefined: Vec<String>,
    pub defined: HashSet<String>,
    /// Data after the end of the ELF file (self-extracting programs, bun,
    /// pkg): changing such a file breaks it.
    pub trailing: bool,
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;

/// Reads parts of a file; every read is bounds-checked.
struct Reader<'a> {
    file: &'a File,
    len: u64,
}

impl Reader<'_> {
    fn bytes(&self, off: u64, len: u64) -> Option<Vec<u8>> {
        if len > 512 << 20 || off.checked_add(len)? > self.len {
            return None;
        }
        let mut b = vec![0u8; len as usize];
        self.file.read_exact_at(&mut b, off).ok()?;
        Some(b)
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn str_at(tab: &[u8], o: usize) -> Option<String> {
    let s = tab.get(o..)?;
    let end = s.iter().position(|c| *c == 0)?;
    Some(String::from_utf8_lossy(&s[..end]).into_owned())
}

/// Is this a 64-bit x86-64 program or library?
pub fn is_elf64(path: &Path) -> bool {
    let Ok(f) = File::open(path) else { return false };
    let mut h = [0u8; 20];
    f.read_exact_at(&mut h, 0).is_ok()
        && &h[..6] == b"\x7fELF\x02\x01"
        && matches!(u16_at(&h, 16), Some(2 | 3))
        && u16_at(&h, 18) == Some(62)
}

/// Read `path`. None when it is not a (whole) 64-bit x86-64 ELF file.
/// Without a dynamic section (a static program) every list is empty.
pub fn read(path: &Path) -> Option<Elf> {
    if !is_elf64(path) {
        return None;
    }
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let r = Reader { file: &file, len };
    let h = r.bytes(0, 64)?;
    let (phoff, shoff) = (u64_at(&h, 32)?, u64_at(&h, 40)?);
    let (phentsize, phnum) = (u64::from(u16_at(&h, 54)?), u64::from(u16_at(&h, 56)?));
    let (shentsize, shnum) = (u64::from(u16_at(&h, 58)?), u64::from(u16_at(&h, 60)?));
    if phentsize < 56 {
        return None;
    }
    let mut e = Elf::default();
    let mut end = phoff + phentsize * phnum;

    // Program headers: where each address is in the file.
    let ph = r.bytes(phoff, phentsize * phnum)?;
    let mut loads: Vec<(u64, u64, u64)> = Vec::new(); // vaddr, offset, size in file
    let mut dynamic = None;
    for i in 0..phnum as usize {
        let p = ph.get(i * phentsize as usize..)?;
        let (kind, off, vaddr, size) = (u32_at(p, 0)?, u64_at(p, 8)?, u64_at(p, 16)?, u64_at(p, 32)?);
        end = end.max(off.saturating_add(size));
        match kind {
            PT_LOAD => loads.push((vaddr, off, size)),
            PT_DYNAMIC => dynamic = Some((off, size)),
            PT_INTERP => {
                let b = r.bytes(off, size)?;
                e.interp = Some(String::from_utf8_lossy(&b).trim_end_matches('\0').to_string());
            }
            _ => {}
        }
    }
    // Section headers: only for the end of the file (they may be stripped).
    if shoff != 0 && shentsize >= 64 {
        end = end.max(shoff.saturating_add(shentsize * shnum));
        if let Some(sh) = r.bytes(shoff, shentsize * shnum) {
            for i in 0..shnum as usize {
                let s = &sh[i * shentsize as usize..];
                // (SHT_NOBITS takes no room in the file)
                if u32_at(s, 4)? != 8 {
                    end = end.max(u64_at(s, 24)?.saturating_add(u64_at(s, 32)?));
                }
            }
        }
    }
    e.trailing = len > end.saturating_add(64);

    let Some((doff, dsize)) = dynamic else { return Some(e) };
    let to_off = |addr: u64| {
        loads.iter().find(|(v, _, s)| addr >= *v && addr < v.saturating_add(*s)).map(|(v, o, _)| addr - v + o)
    };
    let d = r.bytes(doff, dsize)?;
    let (mut names, mut strtab, mut strsz) = (Vec::new(), 0, 0);
    let (mut symtab, mut hash, mut gnu_hash, mut versym) = (0, 0, 0, 0);
    let (mut verneed, mut verneednum, mut verdef, mut verdefnum) = (0, 0, 0, 0);
    let (mut rela, mut relasz) = (0, 0);
    for ent in d.chunks_exact(16) {
        let (tag, val) = (u64_at(ent, 0)?, u64_at(ent, 8)?);
        match tag {
            0 => break,
            1 | 14 | 15 | 29 => names.push((tag, val)),
            4 => hash = val,
            5 => strtab = val,
            6 => symtab = val,
            7 => rela = val,
            8 => relasz = val,
            10 => strsz = val,
            0x6fff_fef5 => gnu_hash = val,
            0x6fff_fff0 => versym = val,
            0x6fff_fffc => verdef = val,
            0x6fff_fffd => verdefnum = val,
            0x6fff_fffe => verneed = val,
            0x6fff_ffff => verneednum = val,
            _ => {}
        }
    }
    if strtab == 0 {
        return Some(e);
    }
    let strs = r.bytes(to_off(strtab)?, strsz)?;
    for (tag, val) in names {
        let s = str_at(&strs, val as usize)?;
        match tag {
            1 => e.needed.push(s),
            14 => e.soname = Some(s),
            15 => e.rpath = Some(s),
            _ => e.runpath = Some(s),
        }
    }

    // Versions it needs from each library. (vn_version, vn_cnt, vn_file,
    // vn_aux, vn_next; each version: hash, flags, other, name, next)
    let mut need_index: HashMap<u16, String> = HashMap::new();
    if verneed != 0 {
        let mut o = to_off(verneed)?;
        for _ in 0..verneednum {
            let n = r.bytes(o, 16)?;
            let lib = str_at(&strs, u32_at(&n, 4)? as usize)?;
            let mut a = o + u64::from(u32_at(&n, 8)?);
            for _ in 0..u16_at(&n, 2)? {
                let v = r.bytes(a, 16)?;
                need_index.insert(u16_at(&v, 6)? & 0x7fff, lib.clone());
                // (weak: the loader only warns)
                if u16_at(&v, 4)? & 2 == 0 {
                    e.verneed.push((lib.clone(), str_at(&strs, u32_at(&v, 8)? as usize)?));
                }
                let next = u64::from(u32_at(&v, 12)?);
                if next == 0 {
                    break;
                }
                a += next;
            }
            let next = u64::from(u32_at(&n, 12)?);
            if next == 0 {
                break;
            }
            o += next;
        }
    }
    // Versions it offers. (vd_version, flags, ndx, cnt, hash, aux, next)
    if verdef != 0 {
        let mut o = to_off(verdef)?;
        for _ in 0..verdefnum {
            let n = r.bytes(o, 20)?;
            let a = r.bytes(o + u64::from(u32_at(&n, 12)?), 8)?;
            e.verdef.insert(str_at(&strs, u32_at(&a, 0)? as usize)?);
            let next = u64::from(u32_at(&n, 16)?);
            if next == 0 {
                break;
            }
            o += next;
        }
    }

    // Symbols.
    let count = symbol_count(&r, &to_off, hash, gnu_hash).unwrap_or(0);
    if symtab != 0 && count > 0 {
        let syms = r.bytes(to_off(symtab)?, count * 24)?;
        // A program's copy of a library's data (R_X86_64_COPY): it looks
        // like the program's own, but the library must have it.
        let mut copies: HashSet<usize> = HashSet::new();
        if rela != 0 && relasz != 0 {
            for c in r.bytes(to_off(rela)?, relasz)?.chunks_exact(24) {
                let info = u64_at(c, 8)?;
                if info & 0xffff_ffff == 5 {
                    copies.insert((info >> 32) as usize);
                }
            }
        }
        let vers = if versym != 0 { r.bytes(to_off(versym)?, count * 2) } else { None };
        for (i, s) in syms.chunks_exact(24).enumerate().skip(1) {
            let bind = s[4] >> 4;
            let defined = u16_at(s, 6)? != 0 && !copies.contains(&i);
            let name = u32_at(s, 0)? as usize;
            if name == 0 || !matches!(bind, 1 | 2 | 10) {
                continue;
            }
            if defined {
                // hidden and internal symbols are not offered to others
                if !matches!(s[5] & 3, 1 | 2) {
                    e.defined.insert(str_at(&strs, name)?);
                }
            } else if bind != 2 {
                let v = vers.as_ref().and_then(|v| u16_at(v, i * 2)).unwrap_or(1) & 0x7fff;
                let symbol = str_at(&strs, name)?;
                match need_index.get(&v) {
                    Some(lib) => e.wants.entry(lib.clone()).or_default().push(symbol),
                    None => e.undefined.push(symbol),
                }
            }
        }
    }
    Some(e)
}

/// The number of dynamic symbols: DT_HASH has it, DT_GNU_HASH only the
/// chains to walk.
fn symbol_count(r: &Reader, to_off: &dyn Fn(u64) -> Option<u64>, hash: u64, gnu: u64) -> Option<u64> {
    if hash != 0 {
        return Some(u64::from(u32_at(&r.bytes(to_off(hash)?, 8)?, 4)?));
    }
    if gnu == 0 {
        return None;
    }
    let o = to_off(gnu)?;
    let h = r.bytes(o, 16)?;
    let (nbuckets, symoffset, bloom) =
        (u64::from(u32_at(&h, 0)?), u64::from(u32_at(&h, 4)?), u64::from(u32_at(&h, 8)?));
    let buckets_at = o + 16 + bloom * 8;
    let b = r.bytes(buckets_at, nbuckets * 4)?;
    let last = b.chunks_exact(4).filter_map(|c| u32_at(c, 0)).max().map(u64::from)?;
    if last < symoffset {
        return Some(symoffset);
    }
    // the last chain ends at the entry with the lowest bit set
    let chains = buckets_at + nbuckets * 4;
    let mut i = last;
    loop {
        let c = r.bytes(chains + (i - symoffset) * 4, 4)?;
        i += 1;
        if u32_at(&c, 0)? & 1 == 1 {
            return Some(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_itself_and_libc() {
        let me = read(&std::env::current_exe().unwrap()).expect("the test program is an ELF file");
        assert!(me.interp.as_deref().unwrap_or("").contains("ld-linux"));
        assert!(me.needed.iter().any(|n| n == "libc.so.6"), "{:?}", me.needed);
        assert!(me.verneed.iter().any(|(l, v)| l == "libc.so.6" && v.starts_with("GLIBC_2.")));
        assert!(me.wants["libc.so.6"].iter().any(|s| s == "malloc"), "{:?}", me.wants);
        assert!(!me.trailing);
        let libc = ["/lib/x86_64-linux-gnu/libc.so.6", "/usr/lib/libc.so.6", "/lib64/libc.so.6"]
            .iter()
            .find_map(|p| read(Path::new(p)));
        if let Some(libc) = libc {
            assert_eq!(libc.soname.as_deref(), Some("libc.so.6"));
            assert!(libc.verdef.contains("GLIBC_2.34"));
            assert!(libc.defined.contains("printf") && libc.defined.contains("malloc"));
        }
    }

    #[test]
    fn data_after_the_end_is_noticed() {
        let p = std::env::temp_dir().join(format!("pkx-elf-{}", std::process::id()));
        let mut b = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        b.extend_from_slice(&[7u8; 4096]);
        std::fs::write(&p, &b).unwrap();
        assert!(read(&p).unwrap().trailing);
        // cut in half, or no ELF file at all: no panic
        std::fs::write(&p, &b[..b.len() / 2]).unwrap();
        let _ = read(&p);
        std::fs::write(&p, b"\x7fELF\x02\x01garbage-garbage").unwrap();
        assert!(read(&p).is_none());
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        assert!(read(&p).is_none());
        let _ = std::fs::remove_file(&p);
    }
}
