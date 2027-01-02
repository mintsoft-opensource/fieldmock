"""Collects the licence texts of everything that ships with FieldMock into THIRD_PARTY_LICENSES.txt.

Run it after a dependency changes: python3 scripts/licenses.py
It needs the crates (cargo fetch) and ui/node_modules (npm ci) to be on disk.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAMES = re.compile(r"^(licen[cs]e|copying|notice|copyright|unlicense)", re.I)
# Packages of the web view that end up in the exported pages. shadcn only gives a style sheet, so its own dependencies stay out.
WEB = ["@base-ui/react", "@tauri-apps/api", "class-variance-authority", "cn", "lucide-react", "next", "pretendard", "react", "react-dom", "tw-animate-css"]
WEB_ALONE = ["shadcn"]
BUILD_ONLY = re.compile(r"^(@img/|@next/swc|sharp$|caniuse-lite$|browserslist$|baseline-browser-mapping$|postcss$|typescript$|@types/)")


def texts(folder):
    files = [path for path in folder.iterdir() if path.is_file() and NAMES.match(path.name)]
    files += [path for path in [*folder.glob("LICENSES/*"), *folder.glob("dist/LICENSE*")] if path.is_file()]
    found = [path.read_text("utf-8", "replace").replace("\r\n", "\n").strip() for path in sorted(files)]
    return [text for text in found if text]


def crates():
    meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--locked"], cwd=ROOT))
    nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}
    # Test-only dependencies of our own crates do not ship
    queue, seen = list(meta["workspace_members"]), set()
    while queue:
        node = queue.pop()
        if node in seen:
            continue
        seen.add(node)
        queue += [dep["pkg"] for dep in nodes[node]["deps"] if any(kind["kind"] != "dev" for kind in dep["dep_kinds"])]
    for package in meta["packages"]:
        if package["id"] in seen and package["source"]:
            yield package["name"], package["version"], package["license"] or "see the text", ", ".join(package["authors"]), Path(package["manifest_path"]).parent


def web():
    lock = json.loads((ROOT / "ui/package-lock.json").read_text("utf-8"))["packages"]
    queue, seen = [f"node_modules/{name}" for name in WEB + WEB_ALONE], set()
    while queue:
        path = queue.pop()
        name = path.split("node_modules/")[-1]
        if path in seen or path not in lock or BUILD_ONLY.match(name):
            continue
        seen.add(path)
        if name not in WEB_ALONE:
            for dep in lock[path].get("dependencies", {}):
                inner = f"{path}/node_modules/{dep}"
                queue.append(inner if inner in lock else f"node_modules/{dep}")
        folder = ROOT / "ui" / path
        author = json.loads((folder / "package.json").read_text("utf-8")).get("author", "")
        yield name, lock[path]["version"], lock[path].get("license", "see the text"), author.get("name", "") if isinstance(author, dict) else author, folder


groups, bare = {}, []
for name, version, licence, authors, folder in sorted([*crates(), *web()], key=lambda one: (one[0].lower(), one[1])):
    found = texts(folder)
    if not found:
        bare.append((name, version, licence, authors))
    for text in found:
        groups.setdefault(text, []).append(f"{name} {version} ({licence})")

out = ["FieldMock contains the software below. Each text applies to the packages listed above it."]
for text, users in sorted(groups.items(), key=lambda one: (-len(one[1]), one[1])):
    out.append("=" * 80 + "\n" + "\n".join(dict.fromkeys(users)) + "\n" + "-" * 80 + "\n" + text)
if bare:
    lines = "\n".join(f"{name} {version} ({licence}){' by ' + authors if authors else ''}" for name, version, licence, authors in bare)
    out.append("=" * 80 + "\nThese packages name their licence but ship no text of it. The standard texts are above.\n" + "-" * 80 + "\n" + lines)
everything = "\n".join(groups)
for title in ["Permission is hereby granted, free of charge", "Apache License", "Mozilla Public License Version 2.0", "Redistribution and use in source and binary forms", "SIL OPEN FONT LICENSE"]:
    assert title in everything, f"no text with: {title}"
(ROOT / "THIRD_PARTY_LICENSES.txt").write_text("\n\n".join(out) + "\n", "utf-8")
print(f"{sum(map(len, groups.values()))} notices, {len(groups)} texts, {len(bare)} without a text", file=sys.stderr)
for one in bare:
    print("  no text:", *one[:3], file=sys.stderr)
