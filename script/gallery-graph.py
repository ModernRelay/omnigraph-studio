#!/usr/bin/env python3
"""Rows for the gallery stress graph (script/gallery-graph.pg), as JSONL on stdout.

    script/gallery-graph.py --photo 10000 --sparse 1000 --lead 900 --docs 500 \\
        --broken --extreme --big --multi 500 --chunk-dir chunks

Each type is written only when asked for. Needs Pillow and NumPy (and pillow-heif for HEIC).
Rows reuse a small set of generated files, so a million rows cost a few KB each; `--big` writes
files up to 24 MiB, the most a default server takes (32 MiB a line, as base64). The output is deterministic.
"""
import argparse, base64, io, json, random, struct, sys, zlib

import numpy as np
from PIL import Image

RNG = np.random.default_rng(7)
# The largest file whose base64 fits the server's 32 MiB line limit.
LINE_MAX_RAW = 24 * 1024 * 1024 - 4096


def b64(data):
    return "base64:" + base64.b64encode(data).decode()


def picture(w, h, hue=0.0, noise=6.0):
    """A smooth gradient with a little noise, so it compresses like a photograph."""
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    r = 128 + 100 * np.sin(x / max(w, 1) * 6 + hue * 6.28)
    g = 128 + 100 * np.sin(y / max(h, 1) * 5 + hue * 3)
    b = 128 + 100 * np.cos((x + y) / max(w + h, 1) * 4 + hue)
    arr = np.stack([r, g, b], -1) + RNG.normal(0, noise, (h, w, 3))
    return Image.fromarray(np.clip(arr, 0, 255).astype(np.uint8))


def encode(img, fmt, **kw):
    out = io.BytesIO()
    img.save(out, fmt, **kw)
    return out.getvalue()


def pdf(pages=1, pad=0):
    body = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n"
    kids = " ".join(f"{3 + i} 0 R" for i in range(pages))
    body += f"2 0 obj<</Type/Pages/Kids[{kids}]/Count {pages}>>endobj\n".encode()
    for i in range(pages):
        body += f"{3 + i} 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]>>endobj\n".encode()
    if pad:
        body += b"%" + bytes(RNG.integers(65, 90, pad, dtype=np.uint8)) + b"\n"
    return body + b"trailer<</Root 1 0 R>>\n%%EOF\n"


SHAPES = [(300, 200), (200, 300), (240, 240), (360, 140), (160, 400), (320, 240), (220, 330), (400, 225)]


def small_files():
    imgs = []
    for i in range(24):
        w, h = SHAPES[i % len(SHAPES)]
        img = picture(w, h, (i * 0.137) % 1)
        imgs.append(encode(img, ["PNG", "JPEG", "WEBP"][i % 3]))
    return imgs


def mixed(i, rows_files, p_none):
    r = random.random()
    if r < p_none:
        return None
    r = random.random()
    imgs, pdfs, text, raw = rows_files
    if r < 0.12:
        return pdfs[i % len(pdfs)]
    if r < 0.2:
        return text
    if r < 0.26:
        return raw
    return imgs[random.randrange(len(imgs))]


def row(type_name, i, **blobs):
    data = {"slug": f"{type_name[:2].lower()}{i:07d}", "title": f"{type_name} {i}"}
    data.update({k: (b64(v) if isinstance(v, bytes) else v) for k, v in blobs.items() if v is not None})
    return json.dumps({"type": type_name, "data": data})


class Chunks:
    """Load files of at most 24 MiB of decoded Blob input and 8,000 rows, never mixing types: a
    server refuses more than 32 MiB of Blob input a type in one load (`resource limit exceeded
    for decoded blob input bytes`), 8,192 keyed entities a type (`keyed entities`), and a line
    of more than 32 MiB. The first file is loaded with `overwrite`, the rest with `append`."""

    LIMIT = 24 * 1024 * 1024
    ROWS = 8000

    def __init__(self, directory):
        import os
        os.makedirs(directory, exist_ok=True)
        self.directory, self.count, self.file, self.type, self.size, self.rows = directory, 0, None, None, 0, 0

    def write(self, line):
        kind = line[line.index('"type": "') + 9:].split('"', 1)[0]
        decoded = len(line) * 3 // 4
        if self.file is None or kind != self.type or self.size + decoded > self.LIMIT or self.rows >= self.ROWS:
            if self.file:
                self.file.close()
            self.file = open(f"{self.directory}/chunk-{self.count:05d}.jsonl", "w")
            self.count, self.type, self.size, self.rows = self.count + 1, kind, 0, 0
        self.file.write(line)
        self.size += decoded
        self.rows += 1

    def close(self):
        if self.file:
            self.file.close()


def main():
    ap = argparse.ArgumentParser()
    for name in ("photo", "multi", "sparse", "docs", "huge"):
        ap.add_argument(f"--{name}", type=int, default=0)
    ap.add_argument("--lead", type=int, default=0, help="Sparse: rows with no file before the first")
    ap.add_argument("--none", type=float, default=0.38, help="Photo and Multi: share of rows with no file")
    ap.add_argument("--broken", action="store_true")
    ap.add_argument("--extreme", action="store_true")
    ap.add_argument("--big", action="store_true")
    ap.add_argument("--chunk-dir", help="write size-bounded load files here instead of stdout")
    ap.add_argument("--big-mb", type=float, default=23, help="size of the PDF and raw-bytes cases")
    a = ap.parse_args()
    random.seed(7)
    imgs = small_files()
    pdfs = [pdf(1), pdf(3), pdf(40, 4000)]
    text = b"Meeting notes\n- ship the gallery\n- fix paging\n"
    raw = bytes(range(256)) * 4
    files = (imgs, pdfs, text, raw)
    out = Chunks(a.chunk_dir) if a.chunk_dir else sys.stdout
    for i in range(a.photo):
        out.write(row("Photo", i, attachment=mixed(i, files, a.none)) + "\n")
    for i in range(a.multi):
        out.write(row("Multi", i, cover=mixed(i, files, a.none), scan=mixed(i + 1, files, 0.7),
                      attachment=mixed(i + 2, files, a.none)) + "\n")
    for i in range(a.sparse):
        out.write(row("Sparse", i, attachment=None if i < a.lead else imgs[random.randrange(len(imgs))]) + "\n")
    for i in range(a.docs):
        out.write(row("Docs", i, attachment=pdfs[i % len(pdfs)]) + "\n")
    if a.huge:
        # Smooth gradients, so a 35-megapixel file is about a megabyte; a few made, many rows.
        sizes = [(7000, 5000), (6000, 6000), (6500, 5500), (7200, 5200), (5600, 6800)]
        fmts = [("JPEG", {"quality": 80}), ("PNG", {"compress_level": 6}), ("JPEG", {"quality": 70, "progressive": True}),
                ("WEBP", {"quality": 70}), ("PNG", {"compress_level": 9})]
        made = []
        for (w, h), (fmt, kw) in zip(sizes, fmts):
            made.append(encode(picture(w, h, len(made) / 5, noise=0.0), fmt, **kw))
        for i in range(a.huge):
            out.write(row("Huge", i, attachment=made[i % len(made)]) + "\n")
    if a.broken:
        good = encode(picture(300, 200), "PNG")
        jpeg = encode(picture(600, 400), "JPEG")
        bomb = bytearray(good)
        bomb[16:24] = struct.pack(">II", 60000, 60000)
        cases = [
            good[: len(good) // 2], jpeg[: len(jpeg) // 3], good[:40], jpeg[:2], bytes(bomb),
            b"\x89PNG\r\n\x1a\n" + bytes(RNG.integers(0, 255, 3000, dtype=np.uint8)),
            jpeg.replace(b"\xff\xd8", b"\x00\x00", 1), b"", b"not an image at all\n" * 50,
            good.replace(b"IDAT", b"IDAX"), encode(picture(64, 64), "GIF")[:20],
        ]
        for i, data in enumerate(cases * 3):
            out.write(row("Broken", i, attachment=data) + "\n")
    if a.extreme:
        shapes = [(1, 4000), (4000, 1), (2, 3000), (3000, 2), (10, 4000), (4000, 10), (1, 1), (200, 200)]
        for i, (w, h) in enumerate(shapes * 2):
            out.write(row("Extreme", i, attachment=encode(picture(w, h, i / 16), "PNG")) + "\n")
    if a.big:
        mb = int(a.big_mb * 1024 * 1024)
        cases = [
            encode(picture(4000, 3000, 0.1), "JPEG", quality=92),
            encode(picture(8000, 6000, 0.2, noise=3), "JPEG", quality=85, progressive=True),
            encode(picture(1800, 1800, 0.3, noise=60), "PNG", compress_level=1),
            encode(Image.new("RGB", (8192, 8192), (30, 90, 160)), "PNG"),
            encode(picture(6000, 4000, 0.4), "WEBP", quality=80),
            encode(picture(2000, 1500, 0.5), "AVIF", quality=60),
            None,  # HEIC, below
            encode(picture(400, 300, 0.6), "GIF", save_all=True, append_images=[picture(400, 300, 0.6 + k / 80) for k in range(1, 60)], duration=40, loop=0),
            pdf(500, mb // 2), pdf(2, mb),
            bytes(RNG.integers(0, 255, mb, dtype=np.uint8)),
            encode(picture(8000, 6000, 0.8, noise=45), "JPEG", quality=95, progressive=True),
            encode(picture(3000, 3000, 0.9, noise=70), "PNG", compress_level=1),
        ]
        try:
            import pillow_heif
            pillow_heif.register_heif_opener()
            cases[6] = encode(picture(2000, 1500, 0.7), "HEIF", quality=60)
        except Exception:
            cases[6] = None
        for i, data in enumerate(cases):
            # A server takes a JSONL line of at most 32 MiB (`graph_batch_line_bytes`), which a
            # Blob's base64 fills at 24 MiB: nothing larger can be stored (nor `blob put`, 32 MiB).
            if data is not None and len(data) <= LINE_MAX_RAW:
                out.write(row("Big", i, attachment=data) + "\n")
            elif data is not None:
                print(f"skipped Big {i}: {len(data) >> 20} MiB, over what a line holds", file=sys.stderr)
    if a.chunk_dir:
        out.close()


if __name__ == "__main__":
    main()
