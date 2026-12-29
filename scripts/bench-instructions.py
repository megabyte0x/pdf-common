#!/usr/bin/env python3
"""Instructions per call of a function, read from a callgrind profile.

Timing cannot settle a 3% question on a busy machine: the same race can read
25% apart between two rounds. The number of instructions one call executes
does not depend on what else the machine is doing, so it settles whether a
change made a code path longer.

Usage:
  valgrind --tool=callgrind --callgrind-out-file=head.out \\
      <bench executable> --bench --quick <race filter>
  scripts/bench-instructions.py head.out <part of the function name>

Run it for the base build and for this checkout (scripts/bench-compare.py
prints where it builds both), on the same race, and compare the
instructions per call. Prints one line for every called function whose name
holds the given text: calls, instructions including callees, and
instructions per call. Standard library only.
"""
import re
import sys

REFERENCE = re.compile(r"^(c?fn)=\((\d+)\)(?: (.*))?$")


def main():
    if len(sys.argv) != 3:
        sys.stderr.write(__doc__)
        return 2
    path, needle = sys.argv[1], sys.argv[2]
    names, totals = {}, {}
    callee, awaiting_cost = None, None
    with open(path, errors="replace") as profile:
        for line in profile:
            line = line.rstrip("\n")
            reference = REFERENCE.match(line)
            if reference:
                kind, ident, name = reference.groups()
                if name:
                    names[ident] = name
                if kind == "cfn":
                    callee = ident
                continue
            if line.startswith("calls=") and callee is not None:
                awaiting_cost = (callee, int(line[6:].split()[0]))
                callee = None
                continue
            if awaiting_cost is not None:
                ident, calls = awaiting_cost
                awaiting_cost = None
                parts = line.split()
                if len(parts) >= 2:
                    entry = totals.setdefault(ident, [0, 0])
                    entry[0] += calls
                    entry[1] += int(parts[1])
    found = False
    for ident, (calls, cost) in sorted(totals.items(), key=lambda item: -item[1][1]):
        name = names.get(ident, "?")
        if needle in name:
            found = True
            print(f"{calls:>8} calls {cost:>14} instructions {cost / calls:>14.1f} per call  {name}")
    if not found:
        sys.stderr.write(f"no called function has {needle!r} in its name\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
