#!/usr/bin/env python3
"""Render the master app icon with real alpha, using only the standard library.

The artwork is a gold room-response curve settling onto a thin target line over
a graphite console tile. It replaces the earlier gold W and fader bank, whose
angular W over a reference line read as a pentagram with a crosshair at dock
size. The curve is deliberately simple so it stays legible at 16 px, and it
matches the app's WING-gold-on-graphite chrome instead of introducing a second
visual language.

Quick Look's SVG thumbnailer composites onto white, which puts an opaque white
square behind the rounded tile in the .icns. This small renderer is the shipping
master for the PNG/.icns and follows the geometry of macos/AppIcon.svg (the
design reference; joins and glow are simplified here). It writes straight RGBA
so launcher corners stay transparent.

Usage: python3 scripts/render_app_icon.py macos/AppIcon.png
"""

import math
import struct
import sys
import zlib

SIZE = 1024
SUPERSAMPLE = 2

TILE_TOP = (27, 28, 30)
TILE_BOTTOM = (8, 9, 10)
BORDER = (58, 59, 61)
GOLD_TOP = (255, 230, 128)
GOLD_MID = (242, 196, 25)
GOLD_BOTTOM = (215, 155, 0)

# The curve is a function of x, so the renderer can measure distance to it
# analytically instead of walking a long polyline for every sample.
CURVE_X0 = 170.0
CURVE_X1 = 854.0
CURVE_MID = 512.0
# (amplitude in px, centre, sigma); negative amplitude rises above the target.
CURVE_PEAK = (-170.0, 330.0, 150.0)
CURVE_DIP = (110.0, 620.0, 145.0)
CURVE_HALF = 33.0
GLOW_HALF = 120.0
TARGET_HALF = 3.0


def inside_round_rect(x, y, x0, y0, x1, y1, radius):
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = min(max(x, x0 + radius), x1 - radius)
    cy = min(max(y, y0 + radius), y1 - radius)
    dx = x - cx
    dy = y - cy
    return dx * dx + dy * dy <= radius * radius


def mix(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def gold_at(y):
    t = max(0.0, min(1.0, (y - 330.0) / 360.0))
    if t <= 0.55:
        return mix(GOLD_TOP, GOLD_MID, t / 0.55)
    return mix(GOLD_MID, GOLD_BOTTOM, (t - 0.55) / 0.45)


def _bump(x, amplitude, centre, sigma):
    z = (x - centre) / sigma
    return amplitude * math.exp(-z * z)


def curve_y(x):
    return CURVE_MID + _bump(x, *CURVE_PEAK) + _bump(x, *CURVE_DIP)


def curve_slope(x):
    total = 0.0
    for amplitude, centre, sigma in (CURVE_PEAK, CURVE_DIP):
        z = (x - centre) / sigma
        total += amplitude * (-2.0 * z / sigma) * math.exp(-z * z)
    return total


def distance_to_curve(x, y):
    """Perpendicular distance to the curve, treating it as y = f(x)."""
    if CURVE_X0 <= x <= CURVE_X1:
        slope = curve_slope(x)
        return abs(y - curve_y(x)) / math.sqrt(1.0 + slope * slope)
    # Round caps beyond either end.
    endpoint = CURVE_X0 if x < CURVE_X0 else CURVE_X1
    return math.hypot(x - endpoint, y - curve_y(endpoint))


def sample(x, y):
    """Return straight RGBA for one subpixel sample."""
    if not inside_round_rect(x, y, 24, 24, 1000, 1000, 220):
        return (0, 0, 0, 0)

    t = (y - 24.0) / 976.0
    color = mix(TILE_TOP, TILE_BOTTOM, t)

    # Inner hairline, drawn as the area between two rounded rectangles.
    if inside_round_rect(x, y, 44, 44, 980, 980, 200) and not inside_round_rect(
        x, y, 49, 49, 975, 975, 195
    ):
        color = BORDER

    distance = distance_to_curve(x, y)

    # Soft gold bloom behind the curve, matching the console's key light.
    if distance < GLOW_HALF:
        color = mix(color, GOLD_MID, 0.10 * (1.0 - distance / GLOW_HALF))

    # Flat target the curve is being corrected toward.
    if (
        CURVE_X0 - 24.0 <= x <= CURVE_X1 + 24.0
        and abs(y - CURVE_MID) <= TARGET_HALF
    ):
        color = mix(color, GOLD_MID, 0.28)

    # Gold response curve.
    if distance <= CURVE_HALF:
        color = gold_at(y)

    return (*color, 255)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "macos/AppIcon.png"
    rows = []
    step = 1.0 / SUPERSAMPLE
    for py in range(SIZE):
        row = bytearray()
        for px in range(SIZE):
            sum_r = sum_g = sum_b = sum_a = 0.0
            count = SUPERSAMPLE * SUPERSAMPLE
            for sy in range(SUPERSAMPLE):
                for sx in range(SUPERSAMPLE):
                    r, g, b, a = sample(px + (sx + 0.5) * step, py + (sy + 0.5) * step)
                    if a:
                        sum_r += r * a
                        sum_g += g * a
                        sum_b += b * a
                        sum_a += a
            if sum_a:
                row.extend(
                    (
                        round(sum_r / sum_a),
                        round(sum_g / sum_a),
                        round(sum_b / sum_a),
                        round(sum_a / count),
                    )
                )
            else:
                row.extend((0, 0, 0, 0))
        rows.append(b"\x00" + bytes(row))

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"".join(rows), 9))
        + chunk(b"IEND", b"")
    )
    with open(out, "wb") as handle:
        handle.write(png)


if __name__ == "__main__":
    main()
