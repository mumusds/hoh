#!/usr/bin/env python3
"""Machine-specific home path scan (DC-M4L1-001, M4L1-100, M4L1-101).

Refuses machine-specific `/home/<user>`, `/var/home/<user>` and `/Users/<user>` paths (quoted or unquoted, with or
without a trailing slash, any username; M4L3-205), `tempdir_in` calls targeting `/home` and shell default expansions naming the bare home directory in
Rust, Python, shell, TOML, YAML, and JSON sources unless explicitly allowlisted in
`scripts/product/machine-path-allowlist.json`. Every run first scans built-in canaries and fails if one is missed.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ALLOWLIST = ROOT / "scripts" / "product" / "machine-path-allowlist.json"
SCAN_DIRS = ("crates", "tests", "tools", "scripts", ".github")
EXTENSIONS = frozenset({".rs", ".py", ".sh", ".toml", ".yml", ".yaml", ".json"})
SKIP_DIRS = frozenset({".git", "target", ".hoh-dev", "node_modules", "__pycache__"})

# Matches `/home/<user>`, `/var/home/<user>` and `/Users/<user>` (M4L3-205, CR-059: Fedora Silverblue's and macOS's home
# directories; with optional trailing subpath) regardless of quoting or trailing slash,
# as well as `tempdir_in` targeting `/home` even without a username segment, and a shell default or alternative
# expansion (`${VAR:-..}`, `${VAR-..}`, `${VAR:=..}`, `${VAR=..}`, `${VAR:+..}`, `${VAR+..}`) whose word, quoted or not,
# is the home directory itself or a home path whose next segment is no literal user name (a variable, a second slash,
# a glob, a tilde: M4T03A-115, -205, -402, M4T03I-002); a word under /home/<user> is the first branch's, and no allowlist
# entry admits a match that is a shell expansion word (EXPANSION_WORD, M4T03I-001).
HOME_PATH = re.compile(
    r'(?<![A-Za-z0-9_])(?:/var/home|/home|/Users)/(?P<user>[A-Za-z0-9._-]+)(?P<rest>/[^\s"\'<>|;)\]},`\\]*)?'
    r'|tempdir_in\(\s*"' + r'/home(?:/[^"]*)?"?'
    r'|\$\{[A-Za-z_][A-Za-z0-9_]*:?[-=+]["\']?' + r'/home(?:/?(?=[}"\']|$)|/(?![A-Za-z0-9._-]))'
)
# The text right before a match that makes it the word of a ${VAR:-..}/${VAR-..}/${VAR:=..}/${VAR=..}/${VAR:+..}/
# ${VAR+..} expansion, quoted or not.
EXPANSION_WORD = re.compile(r'\$\{[A-Za-z_][A-Za-z0-9_]*:?[-=+]["\']?$')


def canaries() -> list[tuple[str, str]]:
    """Canary sources, built at run time so this file does not match itself (M4T03A-115, -205, -402)."""
    h = "/" + "home"
    var_home, users = "/var" + h, "/" + "Users"
    return [
        ("unquoted.sh", "slot=${HOH_X:-%s/someone/x}\n" % h),
        ("quoted-default.sh", 'slot="${HOH_X:-%s/someone/x}"\n' % h),
        ("assign-default.sh", "slot=${HOH_X:=%s/someone/x}\n" % h),
        ("unset-default.sh", "slot=${HOH_X-%s/someone/x}\n" % h),
        ("unset-assign-default.sh", "slot=${HOH_X=%s/someone/x}\n" % h),
        ("quoted-inner-default.sh", 'slot=${HOH_X:-"%s/someone/x"}\n' % h),
        ("set-alternative.sh", "slot=${HOH_X+%s/someone/x}\n" % h),
        ("nonempty-alternative.sh", "slot=${HOH_X:+%s/someone/x}\n" % h),
        ("bare-home.sh", "slot=${HOH_X:-%s}\n" % h),
        ("user-variable.sh", "slot=${HOH_X:-%s/$USER/x}\n" % h),
        ("braced-user-variable.sh", "slot=${HOH_X:-%s/${USER}/x}\n" % h),
        ("quoted.py", 'p = "%s/ai/x"\n' % h),
        ("var-home.sh", "DIR=%s/someone/x\n" % var_home),
        ("users.py", 'p = "%s/someone/x"\n' % users),
        ("tempdir.rs", 'tempfile::Builder::new().tempdir_in("%s/x")\n' % h),
    ]


def canary_problems() -> list[str]:
    """Each canary, written as a source file and scanned without an allowlist, must be found; else the scan is not in
    force (the shapes and the canary discipline static.sh's former grep scan had, now in this single guard)."""
    with tempfile.TemporaryDirectory(prefix="hoh-mpath-canary-") as d:
        root = Path(d)
        (root / "scripts").mkdir()
        for name, text in canaries():
            (root / "scripts" / name).write_text(text, encoding="utf-8")
        found = scan(root, None)
    return [
        f"the scan misses its canary {name}: it is not in force"
        for name, _ in canaries()
        if not any(p.startswith(f"scripts/{name}:") for p in found)
    ]


def iter_sources(root: Path, allowlist_path: Path | None) -> list[Path]:
    resolved_allow = allowlist_path.resolve() if allowlist_path is not None else None
    found: list[Path] = []
    # Top-level configuration sources (e.g. Cargo.toml, clippy.toml, deny.toml).
    if root.is_dir():
        for child in sorted(root.iterdir()):
            if child.is_file() and child.suffix in EXTENSIONS:
                if resolved_allow is None or child.resolve() != resolved_allow:
                    found.append(child)
    for rel_dir in SCAN_DIRS:
        base = root / rel_dir
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file() or path.suffix not in EXTENSIONS:
                continue
            if any(part in SKIP_DIRS for part in path.relative_to(root).parts):
                continue
            if resolved_allow is not None and path.resolve() == resolved_allow:
                continue
            found.append(path)
    return found


def load_allowlist(path: Path) -> tuple[dict[str, dict], dict[str, dict], list[str]]:
    problems: list[str] = []
    data = json.loads(path.read_text(encoding="utf-8"))
    files = data.get("files", {})
    directories = data.get("directories", {})
    if not isinstance(files, dict) or not isinstance(directories, dict):
        return {}, {}, [f"{path}: allowlist must have object 'files' and 'directories' fields"]
    for rel, rule in files.items():
        if not isinstance(rule, dict) or not str(rule.get("reason", "")).strip():
            problems.append(f"{rel}: allowlist file entry missing non-empty reason")
        elif not rule.get("allowed_literals") and not rule.get("allowed_users"):
            problems.append(f"{rel}: allowlist file entry must name allowed_literals or allowed_users")
    for rel, rule in directories.items():
        if not rel.endswith("/"):
            problems.append(f"{rel}: allowlist directory entry must end with '/'")
        if not isinstance(rule, dict) or not str(rule.get("reason", "")).strip():
            problems.append(f"{rel}: allowlist directory entry missing non-empty reason")
    return files, directories, problems


def match_allowed(rel: str, match: re.Match[str], files: dict[str, dict], directories: dict[str, dict],
                  used_files: set[str], used_dirs: set[str]) -> bool:
    if match.group(0).startswith("${") or EXPANSION_WORD.search(match.string[:match.start()]):
        return False
    for prefix in directories:
        if rel.startswith(prefix):
            used_dirs.add(prefix)
            return True
    rule = files.get(rel)
    if rule is None:
        return False
    literal = match.group(0)
    user = match.group("user")
    if literal in rule.get("allowed_literals", ()):
        used_files.add(rel)
        return True
    if user is not None and user in rule.get("allowed_users", ()):
        used_files.add(rel)
        return True
    return False


def scan(root: Path, allowlist_path: Path | None) -> list[str]:
    files_allow: dict[str, dict] = {}
    dirs_allow: dict[str, dict] = {}
    problems: list[str] = []
    if allowlist_path is not None:
        files_allow, dirs_allow, allow_problems = load_allowlist(allowlist_path)
        problems.extend(allow_problems)
    used_files: set[str] = set()
    used_dirs: set[str] = set()
    for path in iter_sources(root, allowlist_path):
        rel = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            problems.append(f"{rel}: cannot read source: {exc}")
            continue
        for lineno, line in enumerate(text.splitlines(), 1):
            for match in HOME_PATH.finditer(line):
                if not match_allowed(rel, match, files_allow, dirs_allow, used_files, used_dirs):
                    problems.append(
                        f"{rel}:{lineno}: machine-specific home path {match.group(0)!r}; use tempfile defaults or TMPDIR"
                    )
    for rel in sorted(set(files_allow) - used_files):
        problems.append(f"{rel}: stale allowlist file entry (no matching path found)")
    for prefix in sorted(set(dirs_allow) - used_dirs):
        problems.append(f"{prefix}: stale allowlist directory entry (no matching path found)")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--allowlist", type=Path, default=ALLOWLIST)
    parser.add_argument("--no-allowlist", action="store_true")
    args = parser.parse_args(argv)
    allowlist = None if args.no_allowlist else args.allowlist
    problems = canary_problems()
    if problems:
        for problem in problems:
            print(f"machine-path-scan: {problem}", file=sys.stderr)
        return 1
    problems = scan(args.root, allowlist)
    if problems:
        for problem in problems:
            print(f"machine-path-scan: {problem}", file=sys.stderr)
        return 1
    print("machine-path-scan: clean", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
