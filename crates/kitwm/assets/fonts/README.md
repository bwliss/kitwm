# Bundled fonts

These static instances are embedded into `kitwm` so the built-in Material 3
Expressive cards and titlebars do not depend on the host font setup.

| File | Family | License |
| --- | --- | --- |
| `GoogleSansFlex-*.ttf` | Google Sans Flex | SIL OFL 1.1 (`OFL-GoogleSansFlex.txt`) |
| `RobotoFlex-*.ttf` | Roboto Flex | SIL OFL 1.1 (`OFL-RobotoFlex.txt`) |
| `PlusJakartaSans-*.ttf` | Plus Jakarta Sans | SIL OFL 1.1 (`OFL-PlusJakartaSans.txt`) |
| `GoogleSansCode-*.ttf` | Google Sans Code | SIL OFL 1.1 (`OFL-GoogleSansCode.txt`) |
| `MaterialSymbolsRounded-*.ttf` | Material Symbols Rounded | Apache-2.0 (`LICENSE-MaterialSymbols.txt`) |

Plus Jakarta Sans occupies the circular geometric slot; it is used as the
open-source replacement for the proprietary Euclid Circular family. Google
Sans Flex provides the rounded M3 Expressive brand/headline voice, Roboto Flex
the plain body/label voice, and Google Sans Code tracebacks. Material Symbols
Rounded provides the full outlined and filled icon faces; the compositor
switches between them with interaction state.

Regenerate with `python3 scripts/build-fonts.py`. The script expects the
variable source fonts in the locations documented at the top of the file; the
generated statics are committed, so normal builds are offline.
