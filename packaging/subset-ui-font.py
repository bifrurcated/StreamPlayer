"""Rebuild the bundled interface font from NotoSansCJKjp-Regular.otf."""

import argparse
import hashlib
import json
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Upstream Noto Sans CJK JP Regular OTF")
    args = parser.parse_args()
    expected = "68a3fc98800b2a27b371f2fb79991daf3633bd89309d4ffaa6946fd587f375b5"
    if hashlib.sha256(args.source.read_bytes()).hexdigest() != expected:
        parser.error("Unexpected source font. See docs/build.md for the matching version.")

    assets = Path(__file__).resolve().parents[1] / "assets"
    characters = set("日本語한국어简体中文繁體中文")
    for path in (assets / "locales").glob("*.json"):
        messages = json.loads(path.read_text(encoding="utf-8"))
        characters.update(c for value in messages.values() for c in value if ord(c) >= 0x2E80)

    with TTFont(args.source, recalcTimestamp=False) as font:
        keep = subset.Subsetter()
        keep.populate(text="".join(sorted(characters)))
        keep.subset(font)
        family = "Stream Player UI CJK"
        postscript = "StreamPlayerUICJK-Regular"
        names = {1: family, 3: postscript, 4: family + " Regular", 6: postscript, 16: family}
        for entry in font["name"].names:
            if entry.nameID in names:
                entry.string = names[entry.nameID].encode(entry.getEncoding())
        cff = font["CFF "].cff
        cff.topDictIndex[0].FamilyName = family
        cff.topDictIndex[0].FullName = names[4]
        cff.fontNames = [postscript]
        font.save(assets / "fonts" / "ui-cjk.otf")


if __name__ == "__main__":
    main()
