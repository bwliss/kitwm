#!/usr/bin/env python3
"""Combine compositor PPM captures into a labelled contact sheet.

Usage:
  capture-sheet.py CAPTURE_DIR OUTPUT.png [--columns N] [--crop x,y,w,h]
                   [--thumb WxH] [--title TEXT]

The compositor writes frames when KIT_CAPTURE_DIR is set; this script only
reads them. It also reports frames that are entirely black or identical to the
previous frame, which makes render gaps and stalls obvious.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from PIL import Image, ImageDraw


def parse_crop(value: str | None) -> tuple[int, int, int, int] | None:
    if not value:
        return None
    parts = [int(part) for part in value.split(",")]
    if len(parts) != 4:
        raise argparse.ArgumentTypeError("crop must be x,y,w,h")
    return tuple(parts)  # type: ignore[return-value]


def parse_size(value: str) -> tuple[int, int]:
    width, height = value.lower().split("x")
    return int(width), int(height)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--columns", type=int, default=6)
    parser.add_argument("--crop")
    parser.add_argument("--thumb", type=parse_size, default=(320, 200))
    parser.add_argument("--title", default="Kit frame capture")
    args = parser.parse_args()

    crop = parse_crop(args.crop)
    frames = sorted(args.directory.glob("frame-*.ppm"))
    if not frames:
        print(f"no frames in {args.directory}", file=sys.stderr)
        return 1

    thumb_size = args.thumb
    padding = 8
    label_height = 16
    columns = max(1, args.columns)
    rows = (len(frames) + columns - 1) // columns
    cell_width = thumb_size[0] + padding * 2
    cell_height = thumb_size[1] + padding * 2 + label_height
    sheet = Image.new(
        "RGB",
        (columns * cell_width, rows * cell_height + 28),
        (16, 17, 20),
    )
    draw = ImageDraw.Draw(sheet)
    draw.text((10, 8), f"{args.title} — {len(frames)} frames", fill=(230, 232, 236))

    previous: bytes | None = None
    problems: list[str] = []
    for index, path in enumerate(frames):
        image = Image.open(path).convert("RGB")
        if crop:
            x, y, w, h = crop
            image = image.crop((x, y, x + w, y + h))
        resized = image.resize(thumb_size, Image.Resampling.LANCZOS)
        column = index % columns
        row = index // columns
        x = column * cell_width + padding
        y = row * cell_height + padding + 28
        sheet.paste(resized, (x, y))
        draw.rectangle(
            [x - 1, y - 1, x + thumb_size[0], y + thumb_size[1]],
            outline=(48, 50, 56),
        )
        draw.text(
            (x, y + thumb_size[1] + 2),
            f"#{index:03d}  {path.name}",
            fill=(170, 174, 182),
        )
        extrema = resized.convert("L").getextrema()
        if extrema[1] == 0:
            problems.append(f"{path.name}: entirely black")
        payload = resized.tobytes()
        if previous is not None and payload == previous:
            problems.append(f"{path.name}: identical to previous frame")
        previous = payload

    args.output.parent.mkdir(parents=True, exist_ok=True)
    sheet.save(args.output)
    print(f"wrote {args.output} ({len(frames)} frames, {columns} columns)")
    if problems:
        print("suspicious frames:", file=sys.stderr)
        for problem in problems[:20]:
            print(f"  {problem}", file=sys.stderr)
    else:
        print("no black or duplicate frames detected")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
