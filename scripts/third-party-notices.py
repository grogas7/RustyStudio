"""Collects the licences of all crates that are in the program, for the packages.

    python scripts/third-party-notices.py <target> <output file> [--features <features>]

`target` is a target of Rust, such as x86_64-pc-windows-msvc. The crates that only build or test the
program are left out.
"""

import argparse
import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAMES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")

HEADER = """RustyStudio contains the work of others, whose licences follow. Its own licence is the GNU General
Public License, see LICENSE. The source of every crate is at https://crates.io/crates/<name>.
"""

ASIO = """The builds for Windows also contain code of the ASIO SDK by Steinberg Media Technologies GmbH,
which is used under its GPLv3 option. It can be downloaded from https://www.steinberg.net/developers.
"""


def metadata(target, features):
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    command += ["--filter-platform", target]
    if features:
        command += ["--features", features]
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True)
    return json.loads(result.stdout)


def used_packages(data):
    """The packages from other sources that the program needs when it runs."""
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    waiting = [data["resolve"]["root"]]
    used = set()
    while waiting:
        package = waiting.pop()
        if package in used:
            continue
        used.add(package)
        for dependency in nodes[package]["deps"]:
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                waiting.append(dependency["pkg"])
    packages = [p for p in data["packages"] if p["id"] in used and p["source"]]
    return sorted(packages, key=lambda package: (package["name"], package["version"]))


def licence_files(package):
    folder = Path(package["manifest_path"]).parent
    files = [f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(NAMES)]
    if package["license_file"]:
        files.append(folder / package["license_file"])
    # Fonts have theirs next to them.
    files += folder.glob("fonts/*.txt")
    return sorted({file.resolve() for file in files})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("target")
    parser.add_argument("output", type=Path)
    parser.add_argument("--features", default="")
    args = parser.parse_args()

    packages = used_packages(metadata(args.target, args.features))
    parts = [HEADER]
    if "asio" in args.features:
        parts.append(ASIO)
    # Many licences are the same word for word, so each text is there only once.
    texts = {}
    without = []
    for package in packages:
        name = f"{package['name']} {package['version']}"
        parts.append(f"{name}: {package['license'] or 'see below'}")
        files = licence_files(package)
        if not files:
            without.append(name)
        for file in files:
            text = file.read_text(encoding="utf-8", errors="replace").strip()
            texts.setdefault(text, []).append(name)
    for text, names in texts.items():
        parts.append(f"\n{'=' * 80}\n{', '.join(names)}\n{'=' * 80}\n\n{text}")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text("\n".join(parts) + "\n", encoding="utf-8", newline="\n")
    print(f"{args.output}: {len(packages)} crates, {len(texts)} different texts")
    if without:
        print(f"without a file of their own: {', '.join(without)}")


if __name__ == "__main__":
    main()
