#!/usr/bin/env python3
"""Check the rules folder: TOML syntax, required fields, unique ids, safe places.

Standard library only. Usage: python tools/check_rules.py [rules-folder]
Exit code 1 on any problem.
"""

import getpass
import os
import re
import sys
import tomllib
from pathlib import Path

AREAS = {"programs", "system", "developer", "traces"}
RISKS = {"safe", "costs", "touchy"}
ADVICE = {"keep", "optional", "off"}
KINDS = {"service", "task", "autostart", "timer"}
OSES = {"windows", "linux"}

# table name -> (required fields, at least one of these places or fields)
SPEC = {
    "rule": (["id", "title", "area", "risk", "what", "after", "source"],
             ["windows", "linux", "env", "registry", "command"]),
    "generic": (["id", "title", "area", "risk", "what", "after", "source"],
                ["windows", "linux"]),
    "tool": (["id", "title", "source"], ["windows", "linux", "env"]),
    "project": (["title", "marker", "folders", "risk", "after"], ["folders"]),
    "entry": (["match", "os", "kind", "advice", "what", "source"], ["match"]),
    "class": (["match", "area", "risk", "what", "after"], ["match"]),
}
TWO_TEXT = {"rule": ["what", "after"], "generic": ["what", "after"],
            "class": ["what", "after"], "entry": ["what"]}
PLACE_KEYS = ["windows", "linux", "env"]
DASHES = ("\u2014", "\u2013")  # em dash, en dash
ROOTS = {
    "%systemdrive%", "%userprofile%", "%appdata%", "%localappdata%",
    "%programdata%", "%programfiles%", "%programfiles(x86)%", "%windir%",
    "~", "~/", "$home", "/", "/home", "/usr", "/etc", "/var",
    "$xdg_cache_home", "$xdg_config_home", "~/.cache", "~/.config",
    "~/.local", "~/.local/share",
}
USER_LIBRARIES = re.compile(
    r"^(%userprofile%|~)/(documents|desktop|pictures|music|videos|downloads|"
    r"onedrive|dokumente|bilder|musik)(/|$)")
PROGRAM_TREES = ("%programfiles", "%windir%/system32", "%windir%/syswow64",
                 "%windir%/winsxs")
TEMP_ROOTS = {"%temp%", "%temp%/*", "%tmp%", "%tmp%/*",
              "%windir%/temp", "%windir%/temp/*"}
PRIVATE = re.compile(r"[A-Za-z]:[\\/]+Users[\\/](?!%|Public|Default|All Users)")
DRIVE = re.compile(r"^[A-Za-z]:[\\/]")

errors = []
counts = {}


def err(path, msg):
    errors.append(f"{path}: {msg}")


def norm(p):
    return p.replace("\\", "/").rstrip("/").lower()


def check_place(path, table, entry, place, value):
    if not isinstance(value, str) or not value.strip():
        return err(path, f"{table} {entry.get('id', '?')}: {place} must be a non-empty string")
    if DRIVE.match(value):
        err(path, f"{table} {entry.get('id', '?')}: literal drive in {place} ({value}), use a %VARIABLE%")
    n = norm(value)
    base = n[:-2] if n.endswith("/*") else n
    where = f"{table} {entry.get('id', '?')}: {place} '{value}'"
    if re.match(r"^[a-z]:$", base) or base in ROOTS:
        if table != "generic" or base not in ROOTS or n != base + "/*":
            err(path, where + " is a drive or profile root, not a cache")
    if USER_LIBRARIES.match(base):
        err(path, where + " is a user library (documents, pictures, ...)")
    if base.startswith(PROGRAM_TREES):
        err(path, where + " points into program or system folders")
    if base in TEMP_ROOTS and table != "generic":
        if not isinstance(entry.get("min_age_days"), int) or entry["min_age_days"] < 1:
            err(path, where + " is a whole temp folder and needs min_age_days >= 1")
    if table in ("rule", "tool") and n.endswith("/*") and base.count("/") <= 1 \
            and base.startswith(("%appdata%", "%localappdata%", "%userprofile%")):
        err(path, where + " takes every folder one level below a profile root")


def check_table(path, table, entry, seen_ids):
    req, places = SPEC[table]
    eid = entry.get("id", entry.get("match", ["?"])[0] if isinstance(entry.get("match"), list) else "?")
    for field in req:
        if field not in entry or entry[field] in ("", []):
            err(path, f"{table} {eid}: missing required field '{field}'")
    if not any(entry.get(p) for p in places):
        err(path, f"{table} {eid}: no place ({' or '.join(places)})")
    if table in ("rule", "generic", "tool", "project", "entry", "class"):
        if "id" in entry and table != "project":
            if not re.fullmatch(r"[a-z0-9-]+", str(entry["id"])):
                err(path, f"{table} {eid}: id must be a-z 0-9 -")
            if table != "entry" and table != "class":
                if entry["id"] in seen_ids:
                    err(path, f"duplicate id '{entry['id']}' (also in {seen_ids[entry['id']]})")
                seen_ids[entry["id"]] = path
    if "area" in entry and entry["area"] not in AREAS:
        err(path, f"{table} {eid}: area '{entry['area']}' unknown")
    if "risk" in entry and entry["risk"] not in RISKS:
        err(path, f"{table} {eid}: risk '{entry['risk']}' unknown")
    if table == "entry":
        if entry.get("advice") not in ADVICE:
            err(path, f"entry {eid}: advice unknown")
        if entry.get("kind") not in KINDS:
            err(path, f"entry {eid}: kind unknown")
        if entry.get("os") not in OSES:
            err(path, f"entry {eid}: os unknown")
        if entry.get("advice") in ("optional", "off") and not entry.get("why"):
            err(path, f"entry {eid}: why is required for advice {entry.get('advice')}")
    for field in TWO_TEXT.get(table, []):
        value = entry.get(field)
        if value is not None and (not isinstance(value, list) or len(value) != 2
                                  or any(not str(t).strip() or str(t).strip() == "\u2026" for t in value)):
            err(path, f"{table} {eid}: {field} must be [deutsch, englisch] with two real texts")
    if table in ("rule", "generic", "tool", "project"):
        src = entry.get("source")
        if table != "project" and (not isinstance(src, str) or not src.strip()):
            err(path, f"{table} {eid}: source is required")
        if isinstance(src, str) and src.startswith("http://"):
            err(path, f"{table} {eid}: source must use https")
    for key in PLACE_KEYS:
        for value in entry.get(key, []) if isinstance(entry.get(key), list) else []:
            check_place(path, table, entry, key, value)
    for value in entry.get("registry", []) if isinstance(entry.get("registry"), list) else []:
        if not str(value).upper().startswith(("HKCU", "HKEY_CURRENT_USER")):
            err(path, f"{table} {eid}: registry '{value}' is outside HKCU")
    if table == "rule" and "min_age_days" in entry and not isinstance(entry["min_age_days"], int):
        err(path, f"rule {eid}: min_age_days must be a whole number")


def check_file(path, rel, seen_ids):
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as exc:
        return err(rel, f"invalid TOML: {exc}")
    for table in SPEC:
        for entry in data.get(table, []) if isinstance(data.get(table), list) else []:
            check_table(rel, table, entry, seen_ids)
            counts[rel] = counts.get(rel, 0) + 1
    for key, value in data.get("rule", {}).items() if isinstance(data.get("rule"), dict) else []:
        if "risk" in value and value["risk"] not in RISKS:
            err(rel, f"override '{key}': risk unknown")
        counts[rel] = counts.get(rel, 0) + 1


def check_text(path, rel):
    text = path.read_text(encoding="utf-8", errors="replace")
    for mark in DASHES:
        if mark in text:
            err(rel, "contains a dash (— or –), write it without")
            break
    if PRIVATE.search(text):
        err(rel, "contains a literal user folder path (Users/<name>)")
    for name in {getpass.getuser(), os.environ.get("COMPUTERNAME", "")}:
        if len(name) >= 4 and name.lower() not in ("runner", "runneradmin") \
                and re.search(re.escape(name), text, re.I):
            err(rel, f"contains the name of this machine or user ('{name}')")
    if re.search(r"dcbexter|f:[\\/]|rust projekte|scratchpad", text, re.I):
        err(rel, "contains a private path or project name")


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "rules"
    if not root.is_dir():
        print(f"no rules folder: {root}")
        return 1
    seen_ids = {}
    files = sorted(p for p in root.rglob("*") if p.is_file())
    for path in files:
        rel = path.relative_to(root).as_posix()
        if path.suffix == ".toml":
            check_file(path, rel, seen_ids)
        if path.name not in ("winapp2.ini", "LICENSE"):
            check_text(path, rel)
    for rel in sorted(counts):
        print(f"{counts[rel]:6d}  {rel}")
    print(f"{len(files)} files, {len(seen_ids)} ids, {len(errors)} problems")
    for line in errors:
        print("ERROR", line)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
