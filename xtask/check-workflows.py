"""Refuse a GitHub Action not pinned to a full commit SHA (supply chain, SR-008 of 037).

A tag can be moved to other code after review; a commit SHA cannot. Local
reusable workflows (`./...`) and Docker images by digest are allowed.
"""

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
USES = re.compile(r"^\s*(?:-\s*)?uses:\s*([^\s#]+)\s*(#.*)?$")
PINNED = re.compile(r"^[\w.-]+/[\w./-]+@[0-9a-f]{40}$")


def problems(text, name):
    for number, line in enumerate(text.splitlines(), 1):
        match = USES.match(line)
        if not match:
            continue
        target, comment = match.groups()
        if target.startswith("./") or target.startswith("docker://") and "@sha256:" in target:
            continue
        if not PINNED.match(target):
            yield f"{name}:{number}: {target} is not pinned to a commit SHA"
        elif not comment:
            yield f"{name}:{number}: {target} needs its release tag as a comment (# vX.Y.Z)"


def self_check():
    """The check must catch a tag, a branch and a pin without its tag (SR-008)."""
    sample = """steps:
  - uses: actions/checkout@v4
  - uses: actions/setup-node@main # v6
  - uses: docker/login-action@8aa5831fb8d48d8f76594c7ddde61ae58019f550
  - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
  - uses: ./.github/actions/local
"""
    assert [p.split(":")[1] for p in problems(sample, "sample")] == ["2", "3", "4"]


def main():
    self_check()
    found = [p for f in sorted((ROOT / ".github/workflows").glob("*.y*ml"))
             for p in problems(f.read_text(), f.relative_to(ROOT))]
    for problem in found:
        print(problem, file=sys.stderr)
    if found:
        sys.exit(1)
    print("workflow actions pinned")


if __name__ == "__main__":
    main()
