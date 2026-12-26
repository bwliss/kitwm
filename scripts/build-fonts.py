#!/usr/bin/env python3
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont


def main() -> None:
    kit = Path(__file__).resolve().parents[1]
    source = kit.parent / "libglint/assets/fonts/AlloVariable.ttf"
    destination = kit / "crates/kitwm/assets/fonts"

    for weight in (400, 500, 700, 850):
        font = TTFont(source, recalcTimestamp=False)
        axes = {axis.axisTag: axis.defaultValue for axis in font["fvar"].axes}
        axes["wght"] = weight
        instance = instantiateVariableFont(font, axes, inplace=True)
        instance.save(destination / f"AlloVariable-{weight}.ttf")


if __name__ == "__main__":
    main()
