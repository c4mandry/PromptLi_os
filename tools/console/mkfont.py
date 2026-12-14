#!/usr/bin/env python3
"""Build zyvon16.psf.gz / zyvon32.psf.gz, the zyvon OS console fonts.

The Linux console holds at most 512 glyphs. Debian's default (Fixed 8x16)
has no braille, so the zyvon logo (braille art, printed by fastfetch at
every login) and btop's graphs came out as rows of diamonds. This picks
512 glyphs from Terminus 8x16, 12x24 or 16x32 (xfonts-terminus,
ter-u16n_unicode / ter-u24n_unicode / ter-u32n_unicode; zyvon-console-font
picks the size from the screen):

    ASCII, Latin-1, all 256 braille patterns, box drawing (light, rounded,
    double), block elements, common punctuation/arrows/check marks, then
    Latin Extended-A until the font is full.

Characters without their own glyph but with an obvious look-alike are
mapped onto it in the unicode table (heavy box lines -> light, ➜ -> →,
✔ -> ✓ ...), which costs no glyph slots.

Usage: mkfont.py ter-u16n.bdf zyvon16.psf.gz
       mkfont.py ter-u24n.bdf zyvon24.psf.gz
       mkfont.py ter-u32n.bdf zyvon32.psf.gz
(get the BDF with: pcf2bdf -o ter-u16n.bdf ter-u16n_unicode.pcf)
"""
import gzip
import re
import struct
import sys

GLYPHS = 512
W, H = 8, 16   # set from the BDF by parse_bdf()


def parse_bdf(path):
    global W, H
    text = open(path, encoding="latin-1").read()
    fbb = re.search(r"^FONTBOUNDINGBOX (\d+) (\d+) (-?\d+) (-?\d+)", text, re.M)
    fw, fh, _, fy = map(int, fbb.groups())
    assert (fw, fh) in ((8, 16), (12, 24), (16, 32)), f"need an 8x16, 12x24 or 16x32 font, got {fw}x{fh}"
    W, H = fw, fh
    rowbytes = (W + 7) // 8
    ascent = fh + fy
    glyphs = {}
    for block in re.findall(r"STARTCHAR.*?ENDCHAR", text, re.S):
        enc = int(re.search(r"^ENCODING (-?\d+)", block, re.M).group(1))
        if enc < 0:
            continue
        w, h, _xo, yo = map(int, re.search(r"^BBX (\d+) (\d+) (-?\d+) (-?\d+)", block, re.M).groups())
        rows = re.search(r"BITMAP\n(.*?)\nENDCHAR", block, re.S)
        rows = rows.group(1).split() if rows else []
        cell = [0] * H
        top = ascent - (yo + h)
        for i, r in enumerate(rows):
            y = top + i
            if 0 <= y < H:
                v, bits = int(r, 16), len(r) * 4
                v = v >> (bits - W) if bits > W else v << (W - bits)
                cell[y] = v & ((1 << W) - 1)
        # PSF rows are padded on the right (12-pixel rows use 16 bits).
        pad = rowbytes * 8 - W
        glyphs[enc] = b"".join((c << pad).to_bytes(rowbytes, "big") for c in cell)
    return glyphs


def chars(s):
    return [ord(c) for c in s]


def uniq(seq):
    seen, out = set(), []
    for c in seq:
        if c not in seen:
            seen.add(c)
            out.append(c)
    return out


def required():
    """Glyphs that MUST be in the font (the build fails if they don't fit)."""
    w = []
    w += range(0x20, 0x7F)                       # ASCII
    w += range(0xA0, 0x100)                      # Latin-1 (õ ä ö ü ...)
    w += range(0x2800, 0x2900)                   # braille: logo + btop graphs
    w += [0xFFFD]                                # replacement character
    w += chars("─│┌┐└┘├┤┬┴┼╭╮╯╰═║╔╗╚╝")          # box drawing
    w += chars("█▀▄▌▐░▒▓■●◆▲▼")                 # blocks + shapes
    w += chars("‘’“”•…–—€")                      # punctuation
    w += chars("←↑→↓✓✗")                         # arrows + marks
    w += chars("ŠšŽž")                           # Estonian/Finnish
    return uniq(w)


def fill():
    """Nice to have, in order, until the font is full."""
    return uniq(chars("♥♦★") + list(range(0x100, 0x180)) + list(range(0x391, 0x3CA)))


# Extra code points drawn with an existing glyph: {target: [sources]}.
EQUIV = {
    "─": "━┄┅┈┉╌╍╴╶╸╺",
    "│": "┃┆┇┊┋╎╏╵╷╹╻",
    "┌": "┏┍┎", "┐": "┓┑┒", "└": "┗┕┖", "┘": "┛┙┚",
    "┼": "╋┿╂┽┾╀╁╃╄╅╆╇╈╉╊╬╪╫",
    "├": "┣┝┠┞┟┡┢╠╞╟", "┤": "┫┥┨┦┧┩┪╣╡╢", "┬": "┳┯┰┭┮┱┲╦╤╥", "┴": "┻┷┸┵┶┹┺╩╧╨",
    "→": "➜➔➙➛➝➞➟➠➡⟶⇒", "←": "⟵⇐", "✓": "✔√", "✗": "✘✕✖×",
    "-": "‐‑‒−", " ": "      ",
    "•": "∙⋅", "█": "▉▇",
    "'": "′‚", '"': "″„", "▲": "▴△", "▼": "▾▽", ">": "❯⟩›►▶", "<": "❮⟨‹◄◀",
    "■": "⬛□▪▫", "●": "⬤○◦", "◆": "◇♦",
}


def build(bdf, out):
    src = parse_bdf(bdf)
    req = required()
    missing = [hex(c) for c in req if c not in src]
    if missing:
        sys.exit(f"required glyphs missing from the source font: {missing}")
    if len(req) > GLYPHS:
        sys.exit(f"{len(req)} required glyphs do not fit in {GLYPHS}")
    order = uniq(req + [c for c in fill() if c in src])[:GLYPHS]
    if len(order) < GLYPHS:
        sys.exit(f"only {len(order)} glyphs available, need {GLYPHS}")
    # The console erases with glyph 32, so ASCII must sit at its own code
    # points (setfont: "font position 32 is nonblank"); other glyphs fill
    # positions 0-31 and everything after 126.
    ascii_ = [c for c in order if 0x20 <= c < 0x7F]
    assert ascii_ == list(range(0x20, 0x7F))
    rest = [c for c in order if not 0x20 <= c < 0x7F]
    order = rest[:0x20] + ascii_ + rest[0x20:]
    have = set(order)
    maps = {c: [c] for c in order}
    for target, sources in EQUIV.items():
        t = ord(target)
        if t not in have:
            continue
        for s in sources:
            if ord(s) not in have:
                maps[t].append(ord(s))
    allcp = [u for v in maps.values() for u in v]
    dup = {hex(u) for u in allcp if allcp.count(u) > 1}
    assert not dup, f"code points mapped twice: {dup}"
    header = struct.pack("<8I", 0x864AB572, 0, 32, 1, GLYPHS, H * ((W + 7) // 8), H, W)
    bitmaps = b"".join(src[c] for c in order)
    table = b"".join(b"".join(chr(u).encode() for u in maps[c]) + b"\xff" for c in order)
    with gzip.GzipFile(out, "wb", mtime=0) as f:
        f.write(header + bitmaps + table)
    braille = sum(1 for c in order if 0x2800 <= c < 0x2900)
    print(f"{out}: {GLYPHS} glyphs ({len(req)} required, {braille} braille), "
          f"{sum(len(v) for v in maps.values())} code points")


if __name__ == "__main__":
    build(sys.argv[1], sys.argv[2])
