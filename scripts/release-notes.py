"""Prints the section of CHANGELOG.md about a version, for the release on GitHub.

    python scripts/release-notes.py 0.1.0

Fails if there is none, or if the version is not the one in Cargo.toml.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def unwrapped(text):
    """Joins the lines of a paragraph or an entry, because GitHub shows line breaks as they are."""
    return re.sub(r"(?<=\S)\n *(?=[^\s#|-])", " ", text)


def main():
    version = sys.argv[1].removeprefix("v")
    manifest = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    current = re.search(r'^version = "(.+)"$', manifest, re.MULTILINE)
    if not current or current[1] != version:
        sys.exit(f"Cargo.toml does not have the version {version}")
    changelog = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    heading = rf"^## \[?{re.escape(version)}\]?[^\n]*\n"
    section = re.search(heading + r"(.*?)(?=^## |\Z)", changelog, re.MULTILINE | re.DOTALL)
    if not section or not section[1].strip():
        sys.exit(f"CHANGELOG.md says nothing about {version}")
    sys.stdout.reconfigure(encoding="utf-8")
    print(unwrapped(section[1].strip()))


if __name__ == "__main__":
    main()
