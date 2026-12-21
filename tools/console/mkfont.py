#!/usr/bin/env python3
"""Build the zyvon OS console fonts (zyvon16/24/32.psf.gz).

The Linux console holds at most 512 glyphs, so a console font is always a
choice. All fonts come from Terminus 8x16, 12x24 or 16x32 (xfonts-terminus,
ter-u16n_unicode / ter-u24n_unicode / ter-u32n_unicode; zyvon-console-font
picks the size from the screen). There are two sets:

braille (default; editions 1, 3, 4) — Debian's console fonts have no
braille, so btop's graphs and braille logos came out as rows of diamonds:

    ASCII, Latin-1, all 256 braille patterns, box drawing (light, rounded,
    double), block elements, common punctuation/arrows/check marks, then
    Latin Extended-A until the font is full.

letters (--letters; edition 2, the Server edition, which ships no btop or
fastfetch and whose logo is block characters) — the braille block's 256
slots go to letters instead, so text in any European language shows:

    ASCII, Latin-1, all of Latin Extended-A (ą č ę ė ł ń ő ř ś ş ů ű ź ż
    ğ ı ...), Romanian ș ț, Azerbaijani ə, Cyrillic (Russian, Ukrainian,
    Belarusian, Bulgarian, Serbian, Macedonian), modern Greek, box drawing,
    blocks, shapes, punctuation, arrows, check marks, common math; then
    symbols, Kazakh letters and braille (btop graphs and spinners first)
    until the font is full. Characters Terminus draws with exactly the same
    bitmap share one glyph (Cyrillic А and Greek Α use the Latin A), which
    is how all of that fits.

In both sets, characters without their own glyph but with an obvious
look-alike are mapped onto it in the unicode table (heavy box lines ->
light, ➜ -> →, ✔ -> ✓ ...), which costs no glyph slots.

Usage: mkfont.py [--letters] ter-u16n.bdf zyvon16.psf.gz
       mkfont.py [--letters] ter-u24n.bdf zyvon24.psf.gz
       mkfont.py [--letters] ter-u32n.bdf zyvon32.psf.gz
(get the BDF with: pcf2bdf -o ter-u16n.bdf ter-u16n_unicode.pcf)
"""
import gzip
import re
import struct
import sys
import unicodedata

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


def required(letters):
    """Glyphs that MUST be in the font (the build fails if they don't fit)."""
    w = []
    w += range(0x20, 0x7F)                       # ASCII
    w += range(0xA0, 0x100)                      # Latin-1 (õ ä ö ü ...)
    if letters:
        w += range(0x100, 0x180)                 # Latin Extended-A
        w += chars("ȘșȚțƏəƒ")                    # Romanian, Azerbaijani, florin
        w += range(0x410, 0x450)                 # Cyrillic А-я
        w += chars("ЁёЂђЃѓЄєЅѕІіЇїЈјЉљЊњЋћЌќЎўЏџҐґ")   # uk, be, sr, mk
        w += [c for c in range(0x390, 0x3CF) if c != 0x3A2]   # Greek letters
        w += chars("ΆΈΉΊΌΎΏ")                    # Greek capitals with tonos
        w += [0xFFFD]                            # replacement character
        w += chars("─│┌┐└┘├┤┬┴┼╭╮╯╰═║╔╗╚╝╠╣╦╩╬")  # box drawing
        w += chars("█▀▄▌▐░▒▓■●○◆▲▼►◄▶◀")        # blocks + shapes
        w += chars("‘’‚“”„•…–—‹›€™")             # punctuation
        w += chars("←↑→↓✓✗≤≥≠≈∞√")               # arrows, marks, math
        return uniq(w)
    w += range(0x2800, 0x2900)                   # braille: logo + btop graphs
    w += [0xFFFD]                                # replacement character
    w += chars("─│┌┐└┘├┤┬┴┼╭╮╯╰═║╔╗╚╝")          # box drawing
    w += chars("█▀▄▌▐░▒▓■●◆▲▼")                 # blocks + shapes
    w += chars("‘’“”•…–—€")                      # punctuation
    w += chars("←↑→↓✓✗")                         # arrows + marks
    w += chars("ŠšŽž")                           # Estonian/Finnish
    return uniq(w)


def braille(dots_list):
    """Braille cells from lists of dot numbers (1-8)."""
    return [0x2800 + sum(1 << (d - 1) for d in dots) for dots in dots_list]


def bars(left_col, right_col):
    """btop-style braille graph cells: two bars, each 0-4 dots high."""
    return braille([left_col[:a] + right_col[:b] for a in range(5) for b in range(5)])


def fill(letters):
    """Nice to have, in order, until the font is full."""
    if not letters:
        return uniq(chars("♥♦★") + list(range(0x100, 0x180)) + list(range(0x391, 0x3CA)))
    w = chars("♥♦♠♣↔↕↵▁▂▃▅▆▇‰†‡′″΄΅")
    w += chars("ЀЍѐѝҒғҚқҢңҮүҰұҺһӘәӨө")         # rare Cyrillic, Kazakh
    w += bars([7, 3, 2, 1], [8, 6, 5, 4])        # btop graphs (bars up)
    w += chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏⣾⣽⣻⢿⡿⣟⣯⣷")           # spinners
    w += bars([1, 2, 3, 7], [4, 5, 6, 8])        # btop graphs (bars down)
    w += range(0x2800, 0x2900)                   # the rest of braille
    return uniq(w)


# Extra code points drawn with an existing glyph: {target: [sources]}.
EQUIV = {
    "─": "━┄┅┈┉╌╍╴╶╸╺",
    "│": "┃┆┇┊┋╎╏╵╷╹╻",
    "┌": "┏┍┎", "┐": "┓┑┒", "└": "┗┕┖", "┘": "┛┙┚",
    "┼": "╋┿╂┽┾╀╁╃╄╅╆╇╈╉╊╬╪╫",
    "├": "┣┝┠┞┟┡┢╠╞╟", "┤": "┫┥┨┦┧┩┪╣╡╢", "┬": "┳┯┰┭┮┱┲╦╤╥", "┴": "┻┷┸┵┶┹┺╩╧╨",
    "→": "➜➔➙➛➝➞➟➠➡⟶⇒", "←": "⟵⇐", "✓": "✔√", "✗": "✘✕✖×",
    "-": "‐‑‒−", " ": "\u2002\u2003\u2007\u2009\u200a\u202f",
    "•": "∙⋅", "█": "▉▇",
    "'": "′‚", '"': "″„", "▲": "▴△", "▼": "▾▽", ">": "❯⟩›►▶", "<": "❮⟨‹◄◀",
    "■": "⬛□▪▫", "●": "⬤○◦", "◆": "◇♦",
}

# More look-alikes for the letters set. A source that has a glyph of its
# own already is skipped, and these targets come first, so the double box
# lines (which have glyphs in this set) win over the light ones.
EQUIV_LETTERS = {
    "╔": "╒╓", "╗": "╕╖", "╚": "╘╙", "╝": "╛╜",
    "╠": "╞╟", "╣": "╡╢", "╦": "╤╥", "╩": "╧╨", "╬": "╪╫",
    "►": "▸▹▻‣", "◄": "◂◃◅", "○": "◦",
    "✓": "✅☑", "✗": "❌", "-": "⁃",
    "*": "★☆✱", "!": "⚠", "Σ": "∑", "Π": "∏",
}


def printable(c):
    return unicodedata.category(chr(c)) not in ("Cc", "Cf", "Cs", "Co", "Cn", "Zl", "Zp")


def build(bdf, out, letters=False):
    src = parse_bdf(bdf)
    req = required(letters)
    missing = [hex(c) for c in req if c not in src]
    if missing:
        sys.exit(f"required glyphs missing from the source font: {missing}")

    entries = []     # one list of code points per glyph, the first = its own
    by_bitmap = {}   # bitmap -> index into entries
    done = set()

    def add(c, must):
        if c in done:
            return
        bm = src[c]
        # letters: a character drawn like one already in the font shares
        # its glyph. ASCII always gets its own: it sits at its own position.
        if letters and bm in by_bitmap and not 0x20 <= c < 0x7F:
            entries[by_bitmap[bm]].append(c)
            done.add(c)
            return
        if len(entries) >= GLYPHS:
            if must:
                sys.exit(f"the required glyphs do not fit in {GLYPHS}")
            return
        by_bitmap.setdefault(bm, len(entries))
        entries.append([c])
        done.add(c)

    for c in req:
        add(c, True)
    nreq = len(entries)
    for c in fill(letters):
        if c in src:
            add(c, False)   # letters: keeps collecting free look-alikes once full
    if letters:
        # Anything else in Terminus with the very same drawing is free too.
        for c in sorted(src):
            if c not in done and printable(c) and src[c] in by_bitmap:
                entries[by_bitmap[src[c]]].append(c)
                done.add(c)
    if len(entries) < GLYPHS:
        sys.exit(f"only {len(entries)} glyphs available, need {GLYPHS}")

    # The console erases with glyph 32, so ASCII must sit at its own code
    # points (setfont: "font position 32 is nonblank"); other glyphs fill
    # positions 0-31 and everything after 126.
    ascii_ = [e for e in entries if 0x20 <= e[0] < 0x7F]
    assert [e[0] for e in ascii_] == list(range(0x20, 0x7F))
    rest = [e for e in entries if not 0x20 <= e[0] < 0x7F]
    entries = rest[:0x20] + ascii_ + rest[0x20:]

    first = {e[0]: e for e in entries}
    for table in ([EQUIV_LETTERS] if letters else []) + [EQUIV]:
        for target, sources in table.items():
            e = first.get(ord(target))
            if e is None:
                continue
            for s in sources:
                if ord(s) not in done:
                    e.append(ord(s))
                    done.add(ord(s))
    allcp = [u for e in entries for u in e]
    assert len(allcp) == len(set(allcp)), "a code point is mapped twice"

    header = struct.pack("<8I", 0x864AB572, 0, 32, 1, GLYPHS, H * ((W + 7) // 8), H, W)
    bitmaps = b"".join(src[e[0]] for e in entries)
    table = b"".join(b"".join(chr(u).encode() for u in e) + b"\xff" for e in entries)
    with open(out, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as f:
        f.write(header + bitmaps + table)
    nbraille = sum(1 for e in entries if 0x2800 <= e[0] < 0x2900)
    print(f"{out}: {GLYPHS} glyphs ({nreq} required, {nbraille} braille), "
          f"{len(allcp)} code points")


if __name__ == "__main__":
    args = sys.argv[1:]
    letters = "--letters" in args
    args = [a for a in args if a != "--letters"]
    if len(args) != 2:
        sys.exit("usage: mkfont.py [--letters] ter-u16n.bdf zyvon16.psf.gz")
    build(args[0], args[1], letters)
