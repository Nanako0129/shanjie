#!/usr/bin/env python3
"""Deterministic generator and verifier for windows/assets/shanjie.ico.

Generates multi-resolution frames from the official app icon PNGs in site/assets/:
  - 16, 24, 32, 48, 64, 96, 128: 32-bpp BGRA BI_RGB DIB (BITMAPINFOHEADER with
    biHeight = 2*h, bottom-up BGRA pixels, plus 1-bpp AND mask derived from
    alpha == 0 padded to 4-byte rows).
  - 256: exact raw PNG bytes of site/assets/shanjie-icon-256.png (bWidth = 0, bHeight = 0).

Uses only Python 3 standard library for bit-exact reproducibility across platforms.
"""

from __future__ import annotations

import argparse
import math
import struct
import sys
import zlib
from pathlib import Path

PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
BI_RGB = 0
ICO_TYPE = 1
DIB_SIZES = (16, 24, 32, 48, 64, 96, 128)
ALL_SIZES = (*DIB_SIZES, 256)


def decode_rgba_png(path: Path) -> tuple[int, int, list[bytearray]]:
    data = path.read_bytes()
    if not data.startswith(PNG_MAGIC):
        raise ValueError(f"{path}: invalid PNG signature")
    pos = 8
    idat = bytearray()
    w = h = 0
    seen_ihdr = False
    while pos < len(data):
        if pos + 8 > len(data):
            raise ValueError(f"{path}: truncated PNG chunk header")
        length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
        pos += 8
        if pos + length + 4 > len(data):
            raise ValueError(f"{path}: truncated PNG chunk {ctype!r}")
        chunk = data[pos : pos + length]
        pos += length + 4  # skip CRC
        if ctype == b"IHDR":
            w, h, bit_depth, color_type, comp, flt, inter = struct.unpack(">IIBBBBB", chunk)
            if (bit_depth, color_type, comp, flt, inter) != (8, 6, 0, 0, 0):
                raise ValueError(
                    f"{path}: expected 8-bit non-interlaced RGBA PNG, got {(bit_depth, color_type, comp, flt, inter)}"
                )
            seen_ihdr = True
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break
    if not seen_ihdr or w <= 0 or h <= 0:
        raise ValueError(f"{path}: missing or invalid IHDR")

    raw = zlib.decompress(bytes(idat))
    stride = w * 4
    expected_len = h * (1 + stride)
    if len(raw) != expected_len:
        raise ValueError(f"{path}: expected {expected_len} decompressed bytes, got {len(raw)}")

    rows: list[bytearray] = []
    prev = bytearray(stride)
    idx = 0
    for _ in range(h):
        ftype = raw[idx]
        idx += 1
        row = bytearray(raw[idx : idx + stride])
        idx += stride
        if ftype == 0:
            pass
        elif ftype == 1:
            for x in range(4, stride):
                row[x] = (row[x] + row[x - 4]) & 0xFF
        elif ftype == 2:
            for x in range(stride):
                row[x] = (row[x] + prev[x]) & 0xFF
        elif ftype == 3:
            for x in range(stride):
                a = row[x - 4] if x >= 4 else 0
                row[x] = (row[x] + ((a + prev[x]) >> 1)) & 0xFF
        elif ftype == 4:
            for x in range(stride):
                a = row[x - 4] if x >= 4 else 0
                b = prev[x]
                c = prev[x - 4] if x >= 4 else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[x] = (row[x] + pr) & 0xFF
        else:
            raise ValueError(f"{path}: unsupported PNG filter type {ftype}")
        rows.append(row)
        prev = row
    return w, h, rows


def _lanczos3(t: float) -> float:
    at = abs(t)
    if at >= 3.0:
        return 0.0
    if at < 1e-12:
        return 1.0
    pt = math.pi * t
    return 3.0 * math.sin(pt) * math.sin(pt / 3.0) / (pt * pt)


def _weights_1d(src_n: int, dst_n: int) -> list[list[tuple[int, float]]]:
    scale = src_n / dst_n
    radius = 3.0 * scale if scale > 1.0 else 3.0
    inv_s = (1.0 / scale) if scale > 1.0 else 1.0
    table: list[list[tuple[int, float]]] = []
    for d in range(dst_n):
        center = (d + 0.5) * scale - 0.5
        lo = max(0, int(math.floor(center - radius)))
        hi = min(src_n - 1, int(math.ceil(center + radius)))
        pairs = []
        wsum = 0.0
        for s in range(lo, hi + 1):
            w = _lanczos3((s - center) * inv_s)
            if w != 0.0:
                pairs.append((s, w))
                wsum += w
        if wsum == 0.0:
            nearest = min(max(int(round(center)), 0), src_n - 1)
            table.append([(nearest, 1.0)])
        else:
            table.append([(s, w / wsum) for s, w in pairs])
    return table


def downsample_rgba(src_w: int, src_h: int, rows: list[bytearray], dst_size: int) -> list[bytearray]:
    if src_w == dst_size and src_h == dst_size:
        return [bytearray(r) for r in rows]

    # Convert to premultiplied linear-ish float RGBA for halo-free Lanczos-3 downsampling.
    pm_rows: list[list[tuple[float, float, float, float]]] = []
    for y in range(src_h):
        r = rows[y]
        prow: list[tuple[float, float, float, float]] = []
        for x in range(src_w):
            o = x * 4
            a = float(r[o + 3])
            af = a / 255.0
            prow.append((r[o] * af, r[o + 1] * af, r[o + 2] * af, a))
        pm_rows.append(prow)

    wx = _weights_1d(src_w, dst_size)
    wy = _weights_1d(src_h, dst_size)

    horiz: list[list[tuple[float, float, float, float]]] = []
    for y in range(src_h):
        srow = pm_rows[y]
        hrow: list[tuple[float, float, float, float]] = []
        for taps in wx:
            c0 = c1 = c2 = c3 = 0.0
            for sx, w in taps:
                p0, p1, p2, p3 = srow[sx]
                c0 += p0 * w
                c1 += p1 * w
                c2 += p2 * w
                c3 += p3 * w
            hrow.append((c0, c1, c2, c3))
        horiz.append(hrow)

    out_rows: list[bytearray] = []
    for taps_y in wy:
        out = bytearray(dst_size * 4)
        for dx in range(dst_size):
            c0 = c1 = c2 = c3 = 0.0
            for sy, w in taps_y:
                p0, p1, p2, p3 = horiz[sy][dx]
                c0 += p0 * w
                c1 += p1 * w
                c2 += p2 * w
                c3 += p3 * w
            a_int = min(255, max(0, int(round(c3))))
            o = dx * 4
            if a_int == 0:
                out[o] = out[o + 1] = out[o + 2] = out[o + 3] = 0
            else:
                af = c3 / 255.0
                if af <= 1e-9:
                    out[o] = out[o + 1] = out[o + 2] = 0
                else:
                    out[o] = min(255, max(0, int(round(c0 / af))))
                    out[o + 1] = min(255, max(0, int(round(c1 / af))))
                    out[o + 2] = min(255, max(0, int(round(c2 / af))))
                out[o + 3] = a_int
        out_rows.append(out)
    return out_rows


def encode_dib_frame(size: int, rgba_rows: list[bytearray]) -> bytes:
    and_stride = ((size + 31) // 32) * 4
    xor_size = size * size * 4
    and_size = and_stride * size
    header = struct.pack(
        "<IiiHHIIiiii",
        40,  # biSize
        size,  # biWidth
        size * 2,  # biHeight (XOR + AND masks)
        1,  # biPlanes
        32,  # biBitCount
        BI_RGB,  # biCompression
        xor_size + and_size,  # biSizeImage
        0,  # biXPelsPerMeter
        0,  # biYPelsPerMeter
        0,  # biClrUsed
        0,  # biClrImportant
    )
    xor_buf = bytearray(xor_size)
    and_buf = bytearray(and_size)

    for dst_y in range(size):
        src_y = size - 1 - dst_y  # DIB is bottom-up
        src_row = rgba_rows[src_y]
        xor_row_off = dst_y * size * 4
        and_row_off = dst_y * and_stride
        for x in range(size):
            so = x * 4
            do = xor_row_off + x * 4
            r, g, b, a = src_row[so], src_row[so + 1], src_row[so + 2], src_row[so + 3]
            xor_buf[do] = b
            xor_buf[do + 1] = g
            xor_buf[do + 2] = r
            xor_buf[do + 3] = a
            if a == 0:
                and_buf[and_row_off + (x >> 3)] |= 0x80 >> (x & 7)

    return header + bytes(xor_buf) + bytes(and_buf)


def build_ico(assets_dir: Path) -> bytes:
    png64 = decode_rgba_png(assets_dir / "shanjie-icon-64.png")
    png128 = decode_rgba_png(assets_dir / "shanjie-icon-128.png")
    png256_path = assets_dir / "shanjie-icon-256.png"
    png256_bytes = png256_path.read_bytes()
    w256, h256, _ = decode_rgba_png(png256_path)
    if (png64[0], png64[1]) != (64, 64) or (png128[0], png128[1]) != (128, 128) or (w256, h256) != (256, 256):
        raise ValueError("source icon dimensions do not match 64/128/256")
    png256_rgba = decode_rgba_png(png256_path)

    sources = {
        16: png64,
        24: png128,
        32: png64,
        48: png128,
        64: png64,
        96: png256_rgba,
        128: png128,
    }

    frames: list[tuple[int, bytes]] = []
    for sz in DIB_SIZES:
        sw, sh, srows = sources[sz]
        scaled = downsample_rgba(sw, sh, srows, sz)
        frames.append((sz, encode_dib_frame(sz, scaled)))
    frames.append((256, png256_bytes))

    count = len(frames)
    offset = 6 + 16 * count
    directory = bytearray(struct.pack("<HHH", 0, ICO_TYPE, count))
    payloads = bytearray()
    for sz, payload in frames:
        b_dim = 0 if sz == 256 else sz
        directory.extend(struct.pack("<BBBBHHII", b_dim, b_dim, 0, 0, 1, 32, len(payload), offset))
        payloads.extend(payload)
        offset += len(payload)

    return bytes(directory) + bytes(payloads)


def verify_ico(ico_bytes: bytes, expected_256_png: bytes) -> list[tuple[int, str, int]]:
    if len(ico_bytes) < 6:
        raise ValueError("ICO too short")
    reserved, itype, count = struct.unpack("<HHH", ico_bytes[:6])
    if reserved != 0 or itype != ICO_TYPE or count != len(ALL_SIZES):
        raise ValueError(f"unexpected ICO header: reserved={reserved}, type={itype}, count={count}")

    entries = []
    for i in range(count):
        off = 6 + i * 16
        bw, bh, cc, res, planes, bpp, size, img_off = struct.unpack("<BBBBHHII", ico_bytes[off : off + 16])
        w = 256 if bw == 0 else bw
        h = 256 if bh == 0 else bh
        if w != ALL_SIZES[i] or h != ALL_SIZES[i]:
            raise ValueError(f"entry {i}: expected {ALL_SIZES[i]}x{ALL_SIZES[i]}, got {w}x{h}")
        if cc != 0 or res != 0 or planes != 1 or bpp != 32:
            raise ValueError(f"entry {i} ({w}x{h}): unexpected metadata {(cc, res, planes, bpp)}")
        if img_off + size > len(ico_bytes):
            raise ValueError(f"entry {i} ({w}x{h}): payload out of bounds")
        payload = ico_bytes[img_off : img_off + size]
        if w == 256:
            if payload != expected_256_png:
                raise ValueError("256x256 entry does not match raw shanjie-icon-256.png bytes")
            entries.append((w, "PNG", size))
        else:
            bi_size, bi_w, bi_h, bi_planes, bi_bpp, bi_comp, bi_img = struct.unpack("<IiiHHII", payload[:24])
            if (bi_size, bi_w, bi_h, bi_planes, bi_bpp, bi_comp) != (40, w, 2 * h, 1, 32, BI_RGB):
                raise ValueError(f"entry {i} ({w}x{h}): bad BITMAPINFOHEADER {(bi_size, bi_w, bi_h, bi_planes, bi_bpp, bi_comp)}")
            and_stride = ((w + 31) // 32) * 4
            expected_payload = 40 + w * h * 4 + and_stride * h
            if len(payload) != expected_payload or bi_img != w * h * 4 + and_stride * h:
                raise ValueError(f"entry {i} ({w}x{h}): payload len {len(payload)} != expected {expected_payload}")
            entries.append((w, "BGRA_DIB", size))
    return entries


def main() -> int:
    repo = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, default=repo / "site" / "assets")
    parser.add_argument("--out", type=Path, default=repo / "windows" / "assets" / "shanjie.ico")
    parser.add_argument("--check", action="store_true", help="verify existing .ico matches deterministic output")
    args = parser.parse_args()

    ico_bytes = build_ico(args.assets)
    png256_bytes = (args.assets / "shanjie-icon-256.png").read_bytes()
    entries = verify_ico(ico_bytes, png256_bytes)

    if args.check:
        existing = args.out.read_bytes()
        if existing != ico_bytes:
            print(f"FAIL: {args.out} differs from generated output", file=sys.stderr)
            return 1
        print(f"OK: {args.out} ({len(ico_bytes)} bytes): {entries}")
        return 0

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(ico_bytes)
    print(f"Wrote {args.out} ({len(ico_bytes)} bytes): {entries}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
