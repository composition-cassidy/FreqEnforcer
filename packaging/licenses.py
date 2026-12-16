"""Writes the licences of FreqEnforcer and everything compiled into it to the file given as the first argument."""
import json, re, subprocess, sys
from pathlib import Path

root = Path(__file__).parent.parent
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"], cwd=root))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
used, todo = set(), [meta["resolve"]["root"]]
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
used.remove(meta["resolve"]["root"])

texts = {}  # licence text -> what it covers
def add(name, path):
    texts.setdefault(path.read_text("utf-8", "replace").strip().replace("\r\n", "\n"), []).append(name)

vendor = root / "vendor"
add("FreqEnforcer and the Rubber Band Library", root / "LICENSE")
add("WORLD", vendor / "world/LICENSE.txt")
add("Speex resampler (in Rubber Band)", vendor / "rubberband/src/ext/speex/COPYING")
names = []
for p in sorted((packages[i] for i in used), key=lambda p: p["name"]):
    name = f"{p['name']} {p['version']}"
    names.append(f"{name}: {p['license']}, {p['repository'] or 'crates.io'}")
    for f in sorted(Path(p["manifest_path"]).parent.rglob("*")):
        if f.is_file() and re.match(r"(licen[sc]e|copying|notice|ofl|ufl)", f.name, re.I) and f.suffix.lower() in ("", ".txt", ".md"):
            add(name, f)

out = ["FreqEnforcer is free software under the GNU General Public License, version 2 or later.",
       "Source code: https://github.com/composition-cassidy/FreqEnforcer", "", "It contains:", "", *names]
for text, covers in texts.items():
    out += ["", "=" * 100, ", ".join(dict.fromkeys(covers)), "=" * 100, "", text]
Path(sys.argv[1]).write_text("\n".join(out) + "\n", "utf-8")
print(len(names), "crates,", len(texts), "licence texts")
