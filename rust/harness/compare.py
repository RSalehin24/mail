"""Compares two replay result files and reports every difference."""

import json
import sys
from pathlib import Path


def differences(reference: dict, candidate: dict) -> list[str]:
    """Lists human-readable differences; an empty list means identical behaviour."""
    found = []
    for name in sorted(set(reference) | set(candidate)):
        if name not in reference or name not in candidate:
            side = "candidate" if name in candidate else "reference"
            found.append(f"{name}: present only in {side}")
        elif reference[name] != candidate[name]:
            found.append(f"{name}: reference {reference[name]} != candidate {candidate[name]}")
    return found


def main(arguments: list[str]) -> int:
    if len(arguments) != 2:
        print("usage: compare.py REFERENCE.json CANDIDATE.json", file=sys.stderr)
        return 2
    reference, candidate = (json.loads(Path(path).read_text()) for path in arguments)
    found = differences(reference, candidate)
    for line in found:
        print(line)
    print(f"{len(found)} difference(s) in {len(reference)} case(s)")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
