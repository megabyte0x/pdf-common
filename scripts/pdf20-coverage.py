#!/usr/bin/env python3
"""PDF 2.0 coverage of pdf-common, measured against the Arlington PDF Model.

The Arlington PDF Model (PDF Association, Apache-2.0) lists every PDF object
and key with the version that introduced or retired it. This script keeps
three things in step:

  docs/pdf20/items.tsv   every object new in 2.0, every key added in 2.0 and
                         every key retired in 2.0, each filed under an area
                         (generated from the model: --import <arlington>/tsv/latest)
  docs/pdf20/areas.tsv   what pdf-common does for each area: read, keep, write
                         (maintained by hand, one line per area)
  docs/PDF20.md          the coverage table between the two COVERAGE markers
                         (regenerated on every run)

Usage:
  scripts/pdf20-coverage.py                    rewrite the table in docs/PDF20.md
  scripts/pdf20-coverage.py --check            fail if the table or an area is out of date
  scripts/pdf20-coverage.py --import <dir>     rebuild items.tsv from the model's TSV set

Read: pdf-common understands the item, and acts on it where it changes
pixels, text or security. Keep: the item survives save, merge, split and
extract, or the operation refuses with a reason. Write: an interface can
create it; for a retired item, a file that declares 2.0 never gets it.
Each is `yes`, `part`, `no` or `n/a`. Standard library only.
"""
import csv
import re
import sys
from collections import OrderedDict, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ITEMS = ROOT / "docs" / "pdf20" / "items.tsv"
AREAS = ROOT / "docs" / "pdf20" / "areas.tsv"
PAGE = ROOT / "docs" / "PDF20.md"
BEGIN, END = "<!-- COVERAGE:BEGIN -->", "<!-- COVERAGE:END -->"
STATES = ("yes", "part", "no", "n/a")
SCORE = {"yes": 1.0, "part": 0.5, "no": 0.0}
VERBS = ("read", "keep", "write")

# First match wins. Matched against "Object.Key" (objects new in 2.0: "Object.").
RULES = [
    (r"^(DevExtensions|ISO_DevExtensions|ArrayOfDevExtensions)\.", "extensions"),
    (r"^EncryptedPayload\.|^(AF)?FileSpecification\.EP$", "encryption-wrapper"),
    (r"^(CryptFilter|CryptFilterPublicKey|EncryptionPublicKey|EncryptionStandard)\.", "encryption-retired"),
    (r"^CertSeedValue\.|^DocTimeStamp\.|^SignatureReference|^URTransformParam|^Permissions\.UR3$"
     r"|^LegalAttestation\.", "signatures"),
    (r"^(DestOutputProfileRef|SpectralData|ArrayOfURLs)\.|^OutputIntents\.|^PageObject\.OutputIntents$",
     "output-intents"),
    (r"^GraphicsStateParameter\.(HTO|UseBlackPtComp)$", "graphics-state"),
    (r"^GraphicsStateParameter\.(TR|TR2)$|^ArrayOfBlendModes?\.", "graphics-retired"),
    (r"^(OPIVersion|ArrayOfOPI|XObjectForm\w*\.OPI|XObjectImage\w*\.OPI)|\.OPI$", "opi"),
    (r"TrapNet|^TrapRegion\.|^ArrayOfAnnotStates\.|^AnnotTrapNetwork\.|^ArrayOfTrapRegions\."
     r"|^ArrayOfFonts\.|^ArrayOf_ArrayOfNumbers\.", "trapping"),
    (r"^Separation\.|^ViewerPreferences\.(PrintArea|PrintClip|ViewArea|ViewClip)$", "prepress-retired"),
    (r"^(AnnotMovie|AnnotSound|ActionMovie|ActionSound|Movie|MovieActivation|SoundObject|ArrayOfDuration)\.",
     "movie-sound"),
    (r"^AnnotProjection\.|^AnnotRichMedia\.|^RichMedia|^ActionRichMediaExecute\.|^ArrayOfRichMedia",
     "rich-media"),
    (r"^(ArrayOfArraysPaths|ArrayOfPaths)\.|^Annot(Ink|PolyLine|Polygon)\.Path$|^AnnotStamp\.IT$"
     r"|^Annot\w+\.(BM|CA|ca|Lang|AF)$", "annotations"),
    (r"^(Namespace|RoleMapNS|ArrayOfNamespace|ArrayOf_RoleMapNS)\.|^StructTreeRoot\.|^StructElem\."
     r"|^StructureAttributesDict\.|^MarkInfo\.|^ArrayOfClassNamesRevisions\.|^ArrayOfTags\.", "tagged-pdf"),
    (r"^Dest\w*StructArray\.|^(ActionGoTo|ActionGoToR|DestDict)\.SD$", "structure-destinations"),
    (r"^(AFFileSpecification|ArrayOfFileSpecifications|AFEmbeddedFileParameter)\.", "associated-files"),
    (r"^(FileSpecification|ActionLaunch|Mac|MicrosoftWindowsLaunchParam|EmbeddedFileParameter)\.",
     "file-names-retired"),
    (r"^DPart\.|^ActionGoToDp\.", "document-parts"),
    (r"^(CollectionColors|CollectionSplit|Navigator|ArrayOfNavigatorLayoutNames|Collection)\.", "collections"),
    (r"^Requirements", "requirements"),
    (r"^MeasureGEO\.|^Viewport\.PtData$|^Annot3D\.GEO$", "geospatial"),
    (r"^(3D|ArrayOf3D)", "3d"),
    (r"^Thread\.Metadata$", "metadata"),
    (r"^DocInfo\.", "info-dictionary"),
    (r"^Resource\.ProcSet$|^ArrayOfNamesForProcSet\.|^Font\w*\.Name$|^XObject\w*\.Name$|^\w+\.Name$", "procset-and-names"),
    (r"^(FontDescriptor\w*|CIDFontDescriptorMetrics)\.(CIDSet|CharSet)$", "font-sets-retired"),
    (r"^InteractiveForm\.(XFA|NeedAppearances)$|^ArrayOfXFA\.|^Name\.XFAResources$|^ActionSubmitForm\.CharSet$"
     r"|^AnnotWidget\.PMD$|^PaperMetaData\.", "forms"),
    (r"^Catalog\.NeedsRendering$|^Name\.AlternatePresentations$|^SlideShow\.", "alternate-presentations"),
    (r"^WebCapture|^SourceInformation\.|^Catalog\.SpiderInfo$|^Name\.(IDS|URLS)$|^PageObject\.ID$"
     r"|^ArrayOfWebCapture|^ArrayOfSourceInformation\.|^XObjectImage(Mask)?\.ID$", "web-capture"),
    (r"^XRefStream\.(F|FFilter|FDecodeParms)$", "external-streams"),
]


def area_of(name):
    for pattern, area in RULES:
        if re.search(pattern, name):
            return area
    return None


def import_model(directory):
    objects = {}
    for path in sorted(Path(directory).glob("*.tsv")):
        with path.open(newline="", encoding="utf-8") as handle:
            objects[path.stem] = list(csv.DictReader(handle, delimiter="\t"))
    if not objects:
        raise SystemExit(f"no TSV files in {directory}")
    rows, unfiled = [], []

    def add(kind, name):
        area = area_of(name)
        if area is None:
            unfiled.append(name)
        rows.append((kind, name, area or "?"))

    new_objects = set()
    for name, keys in objects.items():
        sinces = [k["SinceVersion"] for k in keys]
        if all(s == "2.0" or "Extension" in s for s in sinces) and any(s == "2.0" for s in sinces):
            new_objects.add(name)
            add("object", f"{name}.")
    for name, keys in objects.items():
        for key in keys:
            if key["SinceVersion"] == "2.0" and name not in new_objects:
                add("added", f"{name}.{key['Key']}")
            if key["DeprecatedIn"] == "2.0":
                add("retired", f"{name}.{key['Key']}")
    if unfiled:
        raise SystemExit("no area rule for: " + ", ".join(sorted(unfiled)))
    rows.sort()
    ITEMS.parent.mkdir(parents=True, exist_ok=True)
    with ITEMS.open("w", newline="", encoding="utf-8") as handle:
        handle.write("kind\titem\tarea\n")
        for row in rows:
            handle.write("\t".join(row) + "\n")
    print(f"{len(rows)} items written to {ITEMS.relative_to(ROOT)}")


def load():
    with ITEMS.open(newline="", encoding="utf-8") as handle:
        items = list(csv.DictReader(handle, delimiter="\t"))
    with AREAS.open(newline="", encoding="utf-8") as handle:
        areas = OrderedDict((row["area"], row) for row in csv.DictReader(handle, delimiter="\t"))
    problems = []
    for area, row in areas.items():
        for verb in VERBS:
            if row[verb] not in STATES:
                problems.append(f"{area}: {verb} is '{row[verb]}', expected one of {', '.join(STATES)}")
    used = {item["area"] for item in items}
    problems += [f"items.tsv uses area '{a}', which areas.tsv does not list" for a in sorted(used - set(areas))]
    problems += [f"areas.tsv lists '{a}', which no item uses" for a in sorted(set(areas) - used)]
    if problems:
        raise SystemExit("\n".join(problems))
    return items, areas


def table(items, areas):
    counts = defaultdict(lambda: defaultdict(int))
    for item in items:
        counts[item["area"]][item["kind"]] += 1
    totals = {verb: [0.0, 0] for verb in VERBS}
    lines = ["| Area | What it covers | New objects | Keys added | Keys retired | Read | Keep | Write | Stage |",
             "| --- | --- | ---: | ---: | ---: | --- | --- | --- | --- |"]
    for area, row in areas.items():
        kinds = counts[area]
        weight = sum(kinds.values())
        for verb in VERBS:
            if row[verb] != "n/a":
                totals[verb][0] += SCORE[row[verb]] * weight
                totals[verb][1] += weight
        lines.append(f"| {area} | {row['covers']} | {kinds['object']} | {kinds['added']} | {kinds['retired']} "
                     f"| {row['read']} | {row['keep']} | {row['write']} | {row['stage']} |")
    share = {verb: (100.0 * done / total if total else 100.0) for verb, (done, total) in totals.items()}
    head = (f"{len(items)} items of the model: {sum(1 for i in items if i['kind'] == 'object')} objects new in 2.0, "
            f"{sum(1 for i in items if i['kind'] == 'added')} keys added to older objects and "
            f"{sum(1 for i in items if i['kind'] == 'retired')} keys retired. "
            f"Share covered, counting `part` as half: **read {share['read']:.0f}%, "
            f"keep {share['keep']:.0f}%, write {share['write']:.0f}%**.")
    return "\n".join([head, ""] + lines)


def main():
    args = sys.argv[1:]
    if args[:1] == ["--import"] and len(args) == 2:
        import_model(args[1])
        return 0
    if args not in ([], ["--check"]):
        raise SystemExit(__doc__)
    items, areas = load()
    text = PAGE.read_text(encoding="utf-8")
    if BEGIN not in text or END not in text:
        raise SystemExit(f"{PAGE.relative_to(ROOT)} lacks the COVERAGE markers")
    before, rest = text.split(BEGIN, 1)
    after = rest.split(END, 1)[1]
    updated = f"{before}{BEGIN}\n{table(items, areas)}\n{END}{after}"
    if args == ["--check"]:
        if updated != text:
            raise SystemExit("docs/PDF20.md is out of date: run scripts/pdf20-coverage.py")
        print("coverage table is up to date")
        return 0
    PAGE.write_text(updated, encoding="utf-8")
    print(f"coverage table written to {PAGE.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
