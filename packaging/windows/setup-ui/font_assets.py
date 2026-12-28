"""One-time rebuild of the two small static Manrope faces used by GDI.

Run with fontTools from the repo. The checked-in files keep fontTools out
of the release build. License and copyright in ui/fonts/OFL.txt.
"""
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont


HERE = Path(__file__).resolve().parent
for name, weight in (("Text", 540), ("Title", 800)):
    font = TTFont(HERE.parents[2] / "ui/fonts/Manrope.ttf", recalcTimestamp=False)
    instantiateVariableFont(font, {"wght": weight}, inplace=True)
    family = "RS Setup " + name
    names = {1: family, 2: "Regular", 3: family + " 1", 4: family,
             6: family.replace(" ", ""), 16: family, 17: "Regular"}
    table = font["name"]
    for entry in list(table.names):
        if entry.nameID in names:
            table.setName(names[entry.nameID], entry.nameID, entry.platformID,
                          entry.platEncID, entry.langID)
    font["OS/2"].usWeightClass = 400
    options = subset.Options()
    options.name_IDs = ["*"]
    ranges = [(0x20, 0x100), (0x400, 0x500), (0x2000, 0x2070), (0x2116, 0x2117)]
    sub = subset.Subsetter(options)
    sub.populate(unicodes=[i for start, end in ranges for i in range(start, end)])
    sub.subset(font)
    font.save(HERE / "assets" / (name + ".ttf"))
