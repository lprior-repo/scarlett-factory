"""Relocate source references from the v3 baseline (f84e2533) to the v4 baseline (42db5275).

A reference is `path`, `path:line` or `path:start-end`. The file is mapped through
Path-map data (rename detection), then the referenced block is found again in the new
file by its text. Every result carries a status so nothing is silently guessed:

  exact      same path or renamed file, same line numbers, same text
  shifted    same text found at a different line
  approx     closest match is similar but not identical (ratio >= 0.6)
  file_only  file exists at HEAD but the block was not found
  missing    the file has no counterpart at HEAD
"""
import difflib
import functools
import json
import re
import subprocess
import os
from pathlib import Path

BUNDLE = Path(__file__).resolve().parent.parent
REPO = os.environ.get("SCARLETT_SOURCE_ARCHIVE", str(BUNDLE / "source-archive"))
OLD = "f84e253306344290bd6ded8bdc91952cbe202a9a"
NEW = "42db5275b5b7662dad856f82d5b56b9e70ce7832"
PATHMAP = json.load(open(os.environ.get("SCARLETT_PATHMAP_JSON", str(BUNDLE / "pathmap.json"))))
REF = re.compile(r"^(?P<path>[^:#\s]+?)(?::(?P<a>\d+)(?:-(?P<b>\d+))?)?$")


@functools.lru_cache(maxsize=None)
def lines_at(commit, path):
    out = subprocess.run(["git", "-C", REPO, "show", f"{commit}:{path}"],
                         capture_output=True, text=True)
    return out.stdout.split("\n") if out.returncode == 0 else None


@functools.lru_cache(maxsize=None)
def new_path_for(old):
    if old in PATHMAP:
        return PATHMAP[old]
    if lines_at(NEW, old) is not None:
        return old
    return None


def _anchor_index(block):
    """Pick the most distinctive line of the block as the search anchor."""
    best, best_len = 0, -1
    for i, line in enumerate(block):
        s = line.strip()
        if len(s) > best_len and s not in ("}", "{", "};", ")", "),", "]"):
            best, best_len = i, len(s)
    return best


def relocate_lines(old_path, a, b):
    new_path = new_path_for(old_path)
    if new_path is None:
        return None, None, None, "missing"
    if a is None:
        return new_path, None, None, "exact" if new_path == old_path else "renamed"
    old = lines_at(OLD, old_path)
    new = lines_at(NEW, new_path)
    if old is None or new is None or a > len(old):
        return new_path, None, None, "file_only"
    b = b or a
    block = old[a - 1:b]
    k = _anchor_index(block)
    anchor = block[k].strip()
    hits = [i for i, line in enumerate(new) if line.strip() == anchor] if anchor else []
    if len(hits) > 1:
        # Disambiguate by comparing the whole block around each hit.
        def score(i):
            start = i - k
            cand = [x.strip() for x in new[max(start, 0):max(start, 0) + len(block)]]
            return difflib.SequenceMatcher(None, [x.strip() for x in block], cand).ratio()
        hits.sort(key=lambda i: (-score(i), abs((i - k + 1) - a)))
        hits = hits[:1]
    if not hits:
        close = difflib.get_close_matches(anchor, [x.strip() for x in new], n=1, cutoff=0.85)
        if not close:
            return new_path, None, None, "file_only"
        hits = [[x.strip() for x in new].index(close[0])]
    start = hits[0] - k + 1
    end = start + (b - a)
    cand = [x.strip() for x in new[start - 1:end]]
    ratio = difflib.SequenceMatcher(None, [x.strip() for x in block], cand).ratio()
    if ratio >= 0.999:
        status = "exact" if (start == a and new_path == old_path) else "shifted"
    elif ratio >= 0.6:
        status = "approx"
    else:
        return new_path, None, None, "file_only"
    return new_path, start, end, status


def relocate_route_mount(old_ref, template):
    """Find a router mount by its path template when the line text changed.

    The router moved from `:param` to `{param}` syntax with snake_case names, so
    compare templates with every parameter replaced by a wildcard."""
    m = REF.match(old_ref.strip())
    if not m:
        return "", "unparsed"
    new_path = new_path_for(m["path"])
    new = lines_at(NEW, new_path) if new_path else None
    if not new:
        return "", "missing"
    shape = re.escape(re.sub(r"\{[^}]+\}|:[A-Za-z_]+", "\x00", template))
    pattern = re.compile('"' + shape.replace("\x00", r"(?:\{[^}]+\}|:[A-Za-z_]+)") + '"')
    hits = [i + 1 for i, line in enumerate(new) if pattern.search(line)]
    if not hits:
        # The template may be on the line after `.route(`.
        return new_path, "file_only"
    return f"{new_path}:{hits[0]}", "template_match"


def relocate_ref(ref):
    """`path[:a[-b][,c-d...]]` at the old baseline -> (same at HEAD or '', status)."""
    ref = ref.strip()
    if not ref:
        return "", ""
    if "," in ref and ":" in ref:
        path, ranges = ref.split(":", 1)
        parts = [relocate_ref(f"{path}:{r}") for r in ranges.split(",")]
        if not all(p[0] for p in parts):
            return new_path_for(path) or "", "file_only"
        new_file = parts[0][0].split(":")[0]
        joined = ",".join(p[0].split(":", 1)[1] if ":" in p[0] else "" for p in parts)
        worst = max((p[1] for p in parts), key=["exact", "shifted", "approx"].index)
        return f"{new_file}:{joined}", worst
    m = REF.match(ref)
    if not m:
        return "", "unparsed"
    a = int(m["a"]) if m["a"] else None
    b = int(m["b"]) if m["b"] else None
    path, s, e, status = relocate_lines(m["path"], a, b)
    if path is None:
        return "", status
    if s is None:
        return path, status
    return (f"{path}:{s}" if s == e else f"{path}:{s}-{e}"), status


def url_for(ref):
    m = REF.match(ref)
    if not m:
        return ""
    url = f"historical-source://external-archive/blob/{NEW}/{m['path']}"
    if m["a"]:
        url += f"#L{m['a']}" + (f"-L{m['b']}" if m["b"] else "")
    return url
