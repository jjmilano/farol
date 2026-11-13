"""Genera assets/farol.ico: un farol minimalista sobre fondo oscuro.

Sin dependencias: PNG a mano (zlib) y contenedor ICO con payload PNG.
Uso: python3 tools/make_icon.py
"""

import math
import struct
import zlib
from pathlib import Path

SIZE = 256
AMBER = (232, 172, 74)
AMBER_HI = (255, 214, 132)
DARK = (26, 24, 22)
STONE = (58, 52, 46)


def rounded_rect(x, y, w, h, r):
    """Devuelve una función de pertenencia para un rectángulo redondeado."""
    def inside(px, py):
        if not (x <= px <= x + w and y <= py <= y + h):
            return False
        cx = min(max(px, x + r), x + w - r)
        cy = min(max(py, y + r), y + h - r)
        return (px - cx) ** 2 + (py - cy) ** 2 <= r * r
    return inside


def render(px_size):
    """Dibuja el icono en memoria a `px_size` con muestreo 3x3."""
    img = [[(0, 0, 0, 0)] * px_size for _ in range(px_size)]
    scale = SIZE / px_size

    body = rounded_rect(78, 92, 100, 116, 16)
    cap = rounded_rect(70, 74, 116, 22, 8)
    base = rounded_rect(66, 206, 124, 20, 8)

    for j in range(px_size):
        for i in range(px_size):
            # muestreo 3x3 dentro del píxel para suavizar bordes
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(3):
                for sx in range(3):
                    px = (i + (sx + 0.5) / 3) * scale
                    py = (j + (sy + 0.5) / 3) * scale
                    r, g, b, a = sample(px, py, body, cap, base)
                    acc[0] += r * a
                    acc[1] += g * a
                    acc[2] += b * a
                    acc[3] += a
            total_a = acc[3] / 9
            if acc[3] > 0:
                img[j][i] = (
                    int(acc[0] / acc[3]),
                    int(acc[1] / acc[3]),
                    int(acc[2] / acc[3]),
                    int(total_a * 255),
                )
    return img


def sample(px, py, body, cap, base):
    """Color y alfa de un punto del icono (coordenadas 0..256)."""
    cx, cy = 128, 160

    # Resplandor detrás del farol
    dist = math.hypot((px - cx) / 1.05, (py - cy) / 1.15)
    glow = max(0.0, 1.0 - dist / 118.0)
    if glow > 0:
        bg = (
            DARK[0] + int(70 * glow * glow),
            DARK[1] + int(52 * glow * glow),
            DARK[2] + int(20 * glow * glow),
            255,
        )
    else:
        bg = (*DARK, 255)

    inside_glass = body(px, py)
    if inside_glass:
        # Vidrio iluminado: más claro en el centro
        t = max(0.0, 1.0 - math.hypot(px - cx, (py - cy + 6)) / 78.0)
        color = tuple(
            int(AMBER[k] + (AMBER_HI[k] - AMBER[k]) * (t ** 0.7)) for k in range(3)
        )
        return (*color, 1.0)

    if cap(px, py) or base(px, py):
        return (*STONE, 1.0)

    # Asa del farol
    arc_dist = abs(math.hypot(px - cx, py - 96) - 26)
    if arc_dist < 5.0 and py <= 96:
        return (*STONE, 1.0)

    return (*bg[:3], 1.0)


def to_png(img):
    size = len(img)
    raw = bytearray()
    for row in img:
        raw.append(0)
        for r, g, b, a in row:
            raw.extend((r, g, b, a))

    def chunk(tag, data):
        out = struct.pack(">I", len(data)) + tag + data
        return out + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def main():
    out = Path(__file__).resolve().parent.parent / "assets" / "farol.ico"
    out.parent.mkdir(parents=True, exist_ok=True)
    sizes = [16, 32, 48, 64, 128, 256]
    payloads = [(s, to_png(render(s))) for s in sizes]

    header = struct.pack("<HHH", 0, 1, len(payloads))
    offset = 6 + 16 * len(payloads)
    entries = b""
    body = b""
    for size, data in payloads:
        entries += struct.pack(
            "<BBBBHHII", size if size < 256 else 0, size if size < 256 else 0, 0, 0, 1, 32,
            len(data), offset
        )
        offset += len(data)
        body += data
    out.write_bytes(header + entries + body)
    print(f"escrito {out} ({out.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
