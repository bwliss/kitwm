#!/usr/bin/env python3
"""Build the static font faces Kit embeds.

Sources are SIL Open Font License. The generated files are committed under
crates/kitwm/assets/fonts, so a normal Rust build needs no network access.
"""

from pathlib import Path
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
from fontTools import subset

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/kitwm/assets/fonts"
HOME = Path.home()
SOURCES = {
    # Google Sans Flex and Roboto Flex are the two M3 Expressive typefaces.
    "GoogleSansFlex": HOME / ".local/share/fonts/bwliss/GoogleSansFlex-VF.ttf",
    "RobotoFlex": HOME / ".local/share/fonts/bwliss/RobotoFlex-VF.ttf",
    # Circular geometric companion (the slot Euclid Circular would occupy).
    "PlusJakartaSans": Path("/tmp/opencode/fonts/PlusJakartaSans-VF.ttf"),
    # Code and traceback face.
    "GoogleSansCode": HOME / ".local/share/fonts/bwliss/GoogleSansCode-VF.ttf",
}

UNICODES = (
    "U+0000-024F,U+02B0-02FF,U+0300-036F,U+1E00-1EFF,"
    "U+2000-206F,U+20A0-20CF,U+2100-214F,U+2190-21FF,"
    "U+2200-22FF,U+25A0-25FF,U+FFFD"
)


def axes(font, **pins):
    values = {axis.axisTag: axis.defaultValue for axis in font["fvar"].axes}
    values.update(pins)
    return values


def build(name, suffix, pins):
    font = TTFont(SOURCES[name])
    instance = instantiateVariableFont(
        font, axes(font, **pins), updateFontNames=False, optimize=True
    )
    options = subset.Options()
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.name_legacy = True
    options.symbol_cmap = True
    options.notdef_outline = True
    options.recommended_glyphs = True
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(unicodes=subset.parse_unicodes(UNICODES))
    subsetter.subset(instance)
    path = OUT / f"{name}-{suffix}.ttf"
    instance.save(path)
    print(path.name, path.stat().st_size)


OUT.mkdir(parents=True, exist_ok=True)

for weight, suffix in [(400, "Regular"), (500, "Medium"), (700, "Bold"), (850, "Heavy")]:
    build(
        "GoogleSansFlex",
        suffix,
        {
            "wght": weight,
            "wdth": 115 if weight == 850 else 100,
            "opsz": 36 if weight == 850 else (28 if weight == 700 else 16),
            "ROND": 100,
            "slnt": 0,
        },
    )

for weight, suffix in [(400, "Regular"), (500, "Medium"), (700, "Bold")]:
    build(
        "RobotoFlex",
        suffix,
        {
            "wght": weight,
            "wdth": 100,
            "opsz": 20 if weight == 700 else 14,
            "GRAD": 0,
            "slnt": 0,
        },
    )

for weight, suffix in [(400, "Regular"), (500, "Medium"), (700, "Bold"), (800, "ExtraBold")]:
    build("PlusJakartaSans", suffix, {"wght": weight})

for weight, suffix in [(400, "Regular"), (500, "Medium"), (700, "Bold")]:
    build("GoogleSansCode", suffix, {"wght": weight, "MONO": 1})



# Material Symbols Rounded is a separate icon face. Keep the full glyph set and
# build both the outlined and filled instances so state changes can swap them.
symbol_source = Path("/tmp/opencode/fonts/MaterialSymbolsRounded.ttf")
if symbol_source.exists():
    for fill, suffix in [(0, "Outlined"), (1, "Filled")]:
        font = TTFont(symbol_source)
        instance = instantiateVariableFont(
            font,
            axes(font, FILL=fill, GRAD=0, opsz=24, wght=500),
            updateFontNames=False,
            optimize=True,
        )
        path = OUT / f"MaterialSymbolsRounded-{suffix}.ttf"
        instance.save(path)
        print(path.name, path.stat().st_size)
