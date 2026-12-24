#!/usr/bin/env python3
"""Roadmap check: a contribution updates ROADMAP.md, or says why it does not need to.

Looks at every commit between a base and a head. It passes when
  - every commit was made by Dependabot (a version bump is not a roadmap item), or
  - ROADMAP.md is among the changed files, or
  - one of the commit messages has a line of its own saying:  Roadmap: none - <reason>

It cannot judge whether the roadmap edit is a good one. That is for the reviewer.

Usage:  python3 scripts/check_roadmap.py <base> [<head>]      # head defaults to HEAD
        python3 scripts/check_roadmap.py origin/main          # before opening a pull request
"""
import re
import subprocess
import sys

ROADMAP = "ROADMAP.md"
DEPENDABOT = "dependabot[bot]"
NOT_NEEDED = re.compile(r"^Roadmap: none - \S", re.IGNORECASE | re.MULTILINE)

HELP = f"""{ROADMAP} was not updated.

Every contribution updates {ROADMAP} in the same pull request: tick and date the item you
finished, add the item you found, or move what you deferred.

If your change touches no item, say why on a line of its own in a commit message:

    Roadmap: none - fixes a typo in the README

You can add that without changing any file:

    git commit --allow-empty -m "Roadmap: none - fixes a typo in the README"
"""


def only_dependabot(authors: list[str]) -> bool:
    """True when there are commits and Dependabot wrote all of them, merge commits aside."""
    return bool(authors) and all(author == DEPENDABOT for author in authors)


def is_satisfied(changed_files: list[str], messages: str) -> bool:
    """True when nothing changed, the roadmap changed, or a message gives a reason."""
    return not changed_files or ROADMAP in changed_files or bool(NOT_NEEDED.search(messages))


def git(*args: str) -> str:
    result = subprocess.run(["git", *args], capture_output=True, text=True, encoding="utf-8")
    if result.returncode != 0:
        sys.exit(f"git {' '.join(args)} failed:\n{result.stderr}")
    return result.stdout


def main(argv: list[str]) -> int:
    if len(argv) not in (1, 2):
        sys.exit(__doc__)
    base = argv[0]
    head = argv[1] if len(argv) == 2 else "HEAD"
    # Three dots: only what this branch changed, not what the base gained in the meantime.
    changed = git("diff", "--name-only", f"{base}...{head}").splitlines()
    messages = git("log", "--format=%B", f"{base}..{head}")
    authors = git("log", "--no-merges", "--format=%an", f"{base}..{head}").splitlines()
    if only_dependabot(authors) or is_satisfied(changed, messages):
        print("Roadmap check passed.")
        return 0
    print(HELP, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
