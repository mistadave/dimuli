#!/usr/bin/env -S python3 -I
"""Generate synthetic JPEGs for the desktop and Android gallery tests."""

import argparse
import os
import random
import struct
import subprocess
from datetime import date, datetime, time, timedelta
from itertools import islice
from pathlib import Path
from zoneinfo import ZoneInfo


CAMERA = "DCIM/Camera"
ALBUM = "Pictures/WhatsApp Images"
SCREENSHOTS = "Pictures/Screenshots"
EXPORTS = "Pictures/dimuli"
BUCKETS = (CAMERA, ALBUM, SCREENSHOTS, EXPORTS)
HOME = (47.3769, 8.5417, 408)
ZURICH = ZoneInfo("Europe/Zurich")


def exif_segment(taken, location, lens, orientation):
    def ascii_value(text):
        return text.encode("ascii") + b"\0"

    def rational(value, denominator=1_000_000):
        return struct.pack(">II", round(value * denominator), denominator)

    def dms(value):
        degrees, minutes = divmod(abs(value) * 60, 60)
        minute, seconds = divmod(minutes * 60, 60)
        return rational(degrees, 1) + rational(minute, 1) + rational(seconds)

    def ifd(entries, offset):
        size = 2 + 12 * len(entries) + 4
        body = bytearray(struct.pack(">H", len(entries)))
        extra = bytearray()
        for tag, kind, count, value in sorted(entries):
            body.extend(struct.pack(">HHI", tag, kind, count))
            if len(value) <= 4:
                body.extend(value.ljust(4, b"\0"))
            else:
                body.extend(struct.pack(">I", offset + size + len(extra)))
                extra.extend(value)
                if len(value) % 2:
                    extra.append(0)
        return bytes(body + b"\0\0\0\0" + extra)

    def root(exif_offset, gps_offset):
        return ifd([
            (0x0110, 2, 12, ascii_value("dimuli-test")),
            (0x0112, 3, 1, struct.pack(">H", orientation)),
            (0x8769, 4, 1, struct.pack(">I", exif_offset)),
            (0x8825, 4, 1, struct.pack(">I", gps_offset)),
        ], 8)

    exif_offset = 8 + len(root(0, 0))
    lens_value = ascii_value(lens)
    offset = taken.strftime("%z")
    metadata = ifd([
        (0x9003, 2, 20, ascii_value(taken.strftime("%Y:%m:%d %H:%M:%S"))),
        (0x9011, 2, 7, ascii_value(f"{offset[:3]}:{offset[3:]}")),
        (0xA434, 2, len(lens_value), lens_value),
    ], exif_offset)
    gps_offset = exif_offset + len(metadata)
    latitude, longitude, altitude = location
    gps = ifd([
        (1, 2, 2, ascii_value("N" if latitude >= 0 else "S")),
        (2, 5, 3, dms(latitude)),
        (3, 2, 2, ascii_value("E" if longitude >= 0 else "W")),
        (4, 5, 3, dms(longitude)),
        (5, 1, 1, bytes([int(altitude < 0)])),
        (6, 5, 1, rational(abs(altitude), 100)),
    ], gps_offset)
    data = (
        b"Exif\0\0MM" + struct.pack(">HI", 42, 8)
        + root(exif_offset, gps_offset) + metadata + gps
    )
    return b"\xff\xe1" + struct.pack(">H", len(data) + 2) + data


def base_jpegs(seed):
    colors = {
        "neutral": [],
        "blue": ["-colorspace", "Gray", "+level-colors", "#061857,#126bfb"],
        "green": ["-colorspace", "Gray", "+level-colors", "#12430d,#59d435"],
        "gray": ["-colorspace", "Gray"],
    }
    images = {}
    for color, effects in colors.items():
        for portrait in (False, True):
            for variant in range(2):
                size = "480x640" if portrait else "640x480"
                key = (color, portrait, variant)
                images[key] = subprocess.check_output([
                    "convert", "-seed", str(seed + len(images)), "-size", size,
                    "plasma:fractal", *effects, "-strip", "-quality", "80", "jpeg:-",
                ])
    images[("small", False, 0)] = subprocess.check_output([
        "convert", "-seed", str(seed), "-size", "150x150", "plasma:fractal",
        "-strip", "-quality", "80", "jpeg:-",
    ])
    return images


def easter(year):
    """Return Gregorian Easter Sunday."""
    a = year % 19
    b, c = divmod(year, 100)
    d, e = divmod(b, 4)
    f = (b + 8) // 25
    g = (b - f + 1) // 3
    h = (19 * a + b - d - g + 15) % 30
    i, k = divmod(c, 4)
    l = (32 + 2 * e + 2 * i - h - k) % 7
    m = (a + 11 * h + 22 * l) // 451
    month, day = divmod(h + l - 7 * m + 114, 31)
    return date(year, month, day + 1)


def historical_date(day, years):
    try:
        return day.replace(year=day.year - years)
    except ValueError:
        return day.replace(year=day.year - years, day=28)


def synthetic_life(today, rng):
    def event(day, count, tag, *, hour=13, minute=0, gap=11, location=HOME,
              bucket=CAMERA, color="neutral", portraits=False, orientation=1,
              front=False, exif=True, favorite=False):
        start = datetime.combine(day, time(hour, minute))
        for index in range(count):
            taken = (start + timedelta(minutes=gap * index)).replace(tzinfo=ZURICH)
            portrait = portraits and index % 2 == 0
            yield (taken, location, bucket, color, portrait, orientation, front,
                   exif, favorite, tag)

    last_month = today.replace(day=1) - timedelta(days=1)
    friday = today - timedelta(days=(today.weekday() - 4) % 7)
    if friday + timedelta(days=2) >= today:
        friday -= timedelta(days=7)
    summer = date(today.year, 6, 20)
    if summer >= today:
        summer = summer.replace(year=summer.year - 1)

    yield from event(today - timedelta(days=1), 8, "same-day", portraits=True,
                     favorite=True)
    for index in range(3):
        yield from event(friday + timedelta(days=index), 2, "weekend", hour=18)
    # The first evening crosses midnight, providing eight photos in one trip event.
    trip_location = (46.00, 8.95, 275)
    yield from event(today - timedelta(days=55), 8, "trip", hour=22, gap=25,
                     location=trip_location)
    for index in range(2, 5):
        yield from event(today - timedelta(days=55 - index), 2, "trip",
                         location=trip_location)
    yield from event(today - timedelta(days=28), 4, "mountain", location=(46.56, 8.56, 2350))
    yield from event(summer, 4, "sunset", hour=21, minute=0, gap=10)
    for offset in (32, 43, 58):
        yield from event(today - timedelta(days=offset), 2, "revisit",
                         location=(47.365, 8.31, 418))
    previous_year = today.year - 1
    for index in range(3):
        yield from event(date(previous_year, 12, 24 + index), 2, "christmas")
    yield from event(date(previous_year, 12, 31), 4, "new-years-eve", hour=20)
    yield from event(easter(previous_year), 4, "easter")
    yield from event(date(previous_year, 8, 1), 4, "swiss-national-day")
    for years in (1, 2):
        yield from event(historical_date(today, years), 3, f"anniversary-{years}")
    for index in range(10):
        yield from event(last_month - timedelta(days=index * 2), 1, "previous-month")
    yield from event(today - timedelta(days=3), 6, "blue", color="blue")
    yield from event(today - timedelta(days=4), 6, "grayscale", color="gray")
    yield from event(today - timedelta(days=5), 4, "front-camera", front=True)
    yield from event(today - timedelta(days=6), 2, "orientation-6", orientation=6)
    yield from event(today - timedelta(days=6), 2, "orientation-8", orientation=8)
    yield from event(today - timedelta(days=8), 3, "without-exif", exif=False)
    burst = next(event(today - timedelta(days=9), 1, "burst"))
    for second in range(5):
        yield (burst[0] + timedelta(seconds=second), *burst[1:])
    yield from event(today - timedelta(days=2), 4, "album", bucket=ALBUM)
    yield from event(today - timedelta(days=3), 2, "screenshot", bucket=SCREENSHOTS)
    yield from event(today - timedelta(days=4), 2, "app-export", bucket=EXPORTS)
    yield from event(today - timedelta(days=5), 2, "too-small", color="small")

    while True:
        day = today - timedelta(days=rng.randint(1, 730))
        latitude, longitude, altitude = HOME
        yield from event(day, 1, "home", hour=rng.randrange(8, 22),
                         minute=rng.randrange(60), portraits=bool(rng.getrandbits(1)),
                         location=(latitude + rng.uniform(-0.002, 0.002),
                                   longitude + rng.uniform(-0.002, 0.002), altitude))


def write_gallery(output, count, seed, today):
    images = base_jpegs(seed)
    rng = random.Random(seed)
    for bucket in BUCKETS:
        (output / bucket).mkdir(parents=True, exist_ok=True)
    # Refuse to overwrite any gallery: old files could silently spoil its count.
    manifest_path = output / "manifest.tsv"
    if any(next((output / bucket).glob("dt-*.jpg"), None) for bucket in BUCKETS):
        raise ValueError("output already contains generated photos")
    with manifest_path.open("x", encoding="utf-8", newline="\n") as manifest:
        manifest.write("file\tlocal_time\toffset\tscenario\n")
        for index, photo in enumerate(islice(synthetic_life(today, rng), count), 1):
            taken, location, bucket, color, portrait, orientation, front, exif, favorite, tag = photo
            variant = 0 if color == "small" else rng.randrange(2)
            jpeg = images[color, portrait, variant]
            if exif:
                lens = "front camera 2.5mm" if front else "rear camera 5.4mm"
                jpeg = jpeg[:2] + exif_segment(taken, location, lens, orientation) + jpeg[2:]
            name = f"dt-{'fav-' if favorite else ''}{index:04d}.jpg"
            relative_path = f"{bucket}/{name}"
            path = output / relative_path
            with path.open("xb") as image:
                image.write(jpeg)
            os.utime(path, (taken.timestamp(), taken.timestamp()))
            offset = taken.strftime("%z")
            manifest.write(f"{relative_path}\t{taken:%Y-%m-%d %H:%M:%S}\t{offset[:3]}:{offset[3:]}\t{tag}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--count", type=int, default=300)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--today", type=date.fromisoformat, default=date.today())
    args = parser.parse_args()
    if args.count < 1:
        parser.error("--count must be positive")
    try:
        write_gallery(args.out, args.count, args.seed, args.today)
    except (OSError, subprocess.CalledProcessError, ValueError, OverflowError) as error:
        parser.exit(1, f"gallery generation failed: {error}\n")


if __name__ == "__main__":
    main()
