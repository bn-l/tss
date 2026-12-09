"""Converts dfdu's built-in rules, the copy pinned at research/raw/dfdu-rules/,
into the Rust table crates/tss-smart/src/builtin.rs (PLAN_responsive-interface.md,
8.4). Run it again only to take a newer pinned copy in:

    uv run --python 3.12 scripts/dfdu_rules_to_rust.py
"""

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "research/raw/dfdu-rules/builtin.toml"
OUT = ROOT / "crates/tss-smart/src/builtin.rs"
UNITS = {"B": 1, "KiB": 1 << 10, "MiB": 1 << 20, "GiB": 1 << 30, "TiB": 1 << 40}
OSES = {"macos": "Os::MacOs", "linux": "Os::Linux", "windows": "Os::Windows"}
SAFETY = {"safe": "Safety::Safe", "regenerable": "Safety::Regenerable", "review": "Safety::Review", "manual": "Safety::Manual"}
ACTION = {"delete": "Action::Delete", "trash": "Action::Trash", "native": "Action::Native", "report": "Action::Report"}


def s(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def strs(items):
    return "&[" + ", ".join(s(i) for i in items) + "]"


def size(text):
    number, unit = re.fullmatch(r"\s*([\d.]+)\s*([KMGT]?i?B)\s*", text).groups()
    return str(int(float(number) * UNITS[unit]))


def by_os(value):
    if value is None:
        return "ByOs::NONE"
    if isinstance(value, list):
        return f"ByOs::all({strs(value)})"
    parts = ", ".join(f"{k}: {strs(value.get(k, []))}" for k in ["macos", "linux", "windows"])
    return f"ByOs {{ {parts} }}"


def oses(items):
    return "&[" + ", ".join(OSES[o] for o in items) + "]"


def any_ofs(items):
    return "&[" + ", ".join(strs(i["any_of"]) for i in items) + "]"


def rule(r):
    m = r["match"]
    g = r.get("guard", {})
    lines = [
        "    Rule {",
        f"        id: {s(r['id'])},",
        f"        category: {s(r['category'])},",
        f"        name: {s(r['name'])},",
        f"        safety: {SAFETY[r['safety']]},",
        f"        action: {ACTION[r['action']]},",
        f"        explanation: {s(r['explanation'])},",
        f"        lost: {s(r['lost'])},",
        f"        min_size: {size(r['min_size']) if 'min_size' in r else 0},",
        f"        min_age_days: {r.get('min_age_days', 0)},",
        f"        priority: {r.get('priority', 50)},",
        f"        platforms: {oses(r.get('platforms', ['macos', 'linux', 'windows']))},",
        f"        verified: {oses(r['verified']) if 'verified' in r else 'ANYWHERE'},",
        f"        enabled: {str(r.get('enabled', True)).lower()},",
        "        matcher: Match {",
        f"            kind: {'Kind::Dir' if m['kind'] == 'dir' else 'Kind::File'},",
        f"            names: {strs(m.get('names', []))},",
        f"            paths: {by_os(m.get('paths'))},",
        f"            exclude: {by_os(m.get('exclude'))},",
        f"            stop_descent: {str(m.get('stop_descent', False)).lower()},",
        f"            top_most: {str(m.get('top_most', False)).lower()},",
        f"            siblings: {any_ofs(m.get('sibling', []))},",
        f"            children: {any_ofs(m.get('child', []))},",
        "            markers: &["
        + ", ".join(
            f"Marker {{ file: {s(k['file'])}, prefix: {s(k.get('prefix', ''))}, required: {str(k.get('required', False)).lower()} }}"
            for k in m.get("marker", [])
        )
        + "],",
        f"            larger_than: {size(m['larger_than']) if 'larger_than' in m else 0},",
        f"            not_modified_days: {m.get('not_modified_days', 0)},",
        f"            empty: {str(m.get('empty', False)).lower()},",
        f"            broken_link: {str(m.get('broken_link', False)).lower()},",
        "        },",
        "        guard: Guard {",
        f"            not_vcs_tracked: {str(g.get('not_vcs_tracked', False)).lower()},",
        f"            not_running: {strs(g.get('not_running', []))},",
        f"            not_inside: {strs(g.get('not_inside', []))},",
        "        },",
        "        degrade: &["
        + ", ".join(
            f"Degrade {{ missing_sibling: {strs(w['missing_sibling'])}, safety: {SAFETY[w['safety']]}, reason: {s(w['reason'])} }}"
            for w in r.get("degrade", {}).get("when", [])
        )
        + "],",
    ]
    n = r.get("native")
    if n:
        lines.append(
            "        native: Some(Native { "
            f"command: {strs(n['command'])}, cwd: {s(n['cwd']) if 'cwd' in n else 'None'}"
            .replace(f"cwd: {s(n['cwd'])}" if "cwd" in n else "cwd: None", f"cwd: Some({s(n['cwd'])})" if "cwd" in n else "cwd: None")
            + " }),"
        )
    else:
        lines.append("        native: None,")
    lines.append("    },")
    return "\n".join(lines)


def main():
    data = tomllib.loads(SOURCE.read_text())
    rules = data["rule"]
    head = (
        "//! dfdu's built-in rules, converted from the copy pinned at\n"
        "//! `research/raw/dfdu-rules/builtin.toml` (MIT, see THIRD-PARTY-NOTICES.md)\n"
        "//! by `scripts/dfdu_rules_to_rust.py`: each keeps dfdu's id. Generated; edit\n"
        "//! the script, not this file.\n\n"
        "use crate::{Action, ByOs, Degrade, Guard, Kind, Marker, Match, Native, Os, Rule, Safety, ANYWHERE};\n\n"
        f"/// The rules, {len(rules)} of them.\n"
        "pub static RULES: &[Rule] = &[\n"
    )
    OUT.write_text(head + "\n".join(rule(r) for r in rules) + "\n];\n")
    print(f"wrote {len(rules)} rules to {OUT.relative_to(ROOT)}")


main()
