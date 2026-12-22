"""Render the Scarlett catalog YAML as the TLA+ definitions embedded in ScarlettFactory.tla.

Mapping: mapping -> record, list -> sequence, int -> integer, bool -> TRUE/FALSE,
str -> string with ASCII-folded punctuation (TLC string portability).
Requirements become a sequence of records with an `id` field, in catalog order.
"""
import sys

import yaml

FOLD = {
    "\u00b7": "/", "\u2014": "--", "\u2013": "-", "\u2019": "'", "\u2018": "'", "\u201c": '"', "\u201d": '"',
    "\u2026": "...", "\u00d7": "x", "\u2192": "->", "\u2190": "<-", "\u2194": "<->", "\u2193": "v", "\u2191": "^",
    "\u2195": "<->", "\u2264": "<=", "\u2265": ">=", "\u2212": "-", "\u00b5": "u", "\u03bc": "u", "\u00a0": " ",
    "\u2248": "~", "\u2260": "!=", "\u2022": "-", "\u00e9": "e", "\u00a7": "S", "\u2009": " ", "\u202f": " ",
}

SECTION_NAMES = {
    "overview": "DocOverview", "baseline": "DocBaseline", "architecture": "DocArchitecture",
    "execution": "DocExecution", "scheduler": "DocScheduler", "fleet": "DocFleet",
    "transport": "DocTransport", "inference": "DocInference", "verification": "DocVerification",
    "formal": "DocFormal", "benchmarks": "DocBenchmarks", "metrics": "DocMetrics",
    "rollout": "DocRollout", "self_review": "DocSelfReview", "runbook": "DocRunbook",
    "acceptance": "DocAcceptance", "endpoints": "DocEndpoints", "provenance": "DocProvenance",
}


def fold(s):
    out = "".join(FOLD.get(ch, ch) for ch in s)
    bad = sorted({ch for ch in out if ord(ch) > 126})
    if bad:
        raise SystemExit(f"non-ASCII characters without a folding rule: {bad!r} in {s[:80]!r}")
    return out.replace("\\", "\\\\").replace('"', '\\"')


def field_name(k):
    k = str(k)
    if not k.replace("_", "").isalnum() or k[0].isdigit():
        raise SystemExit(f"key {k!r} is not a TLA+ record field")
    return k


def render(v, ind):
    pad = " " * ind
    if isinstance(v, bool):
        return "TRUE" if v else "FALSE"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        raise SystemExit(f"float {v} must be a decimal string in the catalog")
    if isinstance(v, str):
        return f'"{fold(v)}"'
    if v is None:
        raise SystemExit("null is not allowed in the catalog")
    if isinstance(v, list):
        if not v:
            return "<<>>"
        items = [render(x, ind + 2) for x in v]
        return "<<" + (",\n" + pad + "  ").join(items) + ">>"
    if isinstance(v, dict):
        if not v:
            raise SystemExit("empty mapping is not allowed in the catalog")
        items = [f"{field_name(k)} |-> {render(x, ind + 2)}" for k, x in v.items()]
        return "[" + (",\n" + pad + "  ").join(items) + "]"
    raise SystemExit(f"unsupported value {v!r}")


def catalog_definitions(cat, revision):
    reqs = [{"id": k, **v} for k, v in cat["requirements"].items()]
    parts = [f'Revision == "{revision}"',
             "RequirementIndex ==\n  " + render(reqs, 2),
             "Acceptance ==\n  " + render(cat["acceptance_cases"], 2),
             "Roadmap ==\n  " + render(cat["milestones"], 2),
             "Targets ==\n  " + render(cat["targets"], 2)]
    for key, name in SECTION_NAMES.items():
        parts.append(f"{name} ==\n  " + render(cat["sections"][key], 2))
    return "\n".join(parts) + "\n"


class CatalogLoader(yaml.SafeLoader):
    """Keep decimal scalars as their exact source text (e.g. 1.450)."""


CatalogLoader.add_constructor("tag:yaml.org,2002:float", lambda loader, node: str(node.value))


def load_catalog(path):
    with open(path) as fh:
        return yaml.load(fh, Loader=CatalogLoader)


if __name__ == "__main__":
    cat = load_catalog(sys.argv[1])
    sys.stdout.write(catalog_definitions(cat, sys.argv[2]))
