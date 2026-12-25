#!/usr/bin/env python3
"""Check the rules folder: TOML syntax, required fields, unique ids, safe places.

Standard library only. Usage: python tools/check_rules.py [rules-folder]
Exit code 1 on any problem.

Winapp2 helpers:
  --classes            classify every FileKey and RegKey part, print JSON (last line)
  --batches <folder>   write stapel-NN.json, 150 entries each, for review
  --merge <folder>     read urteil-NN.json and write rules/winapp2/overrides.toml
  --stamp <name> ...   somebody looked at every key of these entries: write their fingerprints
  --digest             the class of every part as one SHA-256, for the test in rules/winapp2.rs
"""

import getpass
import hashlib
import json
import os
import re
import sys
import tomllib
from collections import Counter
from pathlib import Path

AREAS = {"programs", "system", "developer", "traces"}
RISKS = {"safe", "costs", "touchy"}
ADVICE = {"keep", "optional", "off"}
KINDS = {"service", "task", "autostart", "timer", "process"}
OSES = {"windows", "linux"}
PROGRAM_KINDS = {"store", "setup", "package", "snap"}

# table name -> (required fields, at least one of these places or fields)
SPEC = {
    "rule": (["id", "title", "area", "risk", "what", "after", "source"],
             ["windows", "linux", "env", "registry", "command"]),
    "generic": (["id", "title", "area", "risk", "what", "after", "source"],
                ["windows", "linux"]),
    "tool": (["id", "title", "source"], ["windows", "linux", "env"]),
    "project": (["title", "marker", "folders", "risk", "after"], ["folders"]),
    "entry": (["match", "os", "kind", "advice", "what", "source"], ["match"]),
    "class": (["id", "match", "area", "risk", "what", "after"], ["match"]),
    "app": (["match", "kind", "without"], ["match"]),
    "needed": (["match", "kind", "why"], ["match"]),
}
TWO_TEXT = {"rule": ["what", "after"], "generic": ["what", "after"],
            "class": ["what", "after"], "entry": ["what"],
            "app": ["without"], "needed": ["why"]}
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
# Exceptions, each with its reason. Only these exact folders may pass.
# Unreal writes only logs and crash reports into a project's Saved folder; the
# project lives in Documents, so this is the one library path we accept.
UNREAL_LOG_FOLDERS = re.compile(
    r"^%userprofile%/documents/unreal projects/\*/saved/(logs|crashes)$")
# Steam keeps these two caches inside its install folder by design (winapp2 lists
# them there). Only these two folders pass, never the install folder itself.
STEAM_CACHE_FOLDERS = {
    "%programfiles(x86)%/steam/steamapps/shadercache",
    "%programfiles(x86)%/steam/appcache/httpcache",
}
TEMP_ROOTS = {"%temp%", "%temp%/*", "%tmp%", "%tmp%/*",
              "%windir%/temp", "%windir%/temp/*"}
PRIVATE = re.compile(r"[A-Za-z]:[\\/]+Users[\\/](?!%|Public|Default|All Users)")
DRIVE = re.compile(r"^[A-Za-z]:[\\/]")

errors = []
counts = {}
NAMES = set()


def err(path, msg):
    errors.append(f"{path}: {msg}")


def winapp_names():
    if not NAMES:
        NAMES.update(e["name"] for e in read_ini())
    return NAMES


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
    if USER_LIBRARIES.match(base) and not UNREAL_LOG_FOLDERS.match(base):
        err(path, where + " is a user library (documents, pictures, ...)")
    # A version with an uninstaller of its own is never deleted by us, only measured.
    if base.startswith(PROGRAM_TREES) and base not in STEAM_CACHE_FOLDERS and not (entry.get("uninstaller") or entry.get("setup")):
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
    if table in ("app", "needed") and entry.get("kind") not in PROGRAM_KINDS:
        err(path, f"{table} {eid}: kind unknown")
    for field in TWO_TEXT.get(table, []):
        value = entry.get(field)
        if value is not None and (not isinstance(value, list) or len(value) != 2
                                  or any(not str(t).strip() or str(t).strip() == "\u2026" for t in value)):
            err(path, f"{table} {eid}: {field} must be [deutsch, englisch] with two real texts")
    if table in ("rule", "generic", "tool", "project"):
        src = entry.get("source")
        if table != "project" and (not isinstance(src, str) or not src.strip()):
            err(path, f"{table} {eid}: source is required")
        if table != "project" and isinstance(src, str) and not src.startswith("https://") \
                and not (src.startswith("Winapp2: ") and src[9:] in winapp_names()):
            err(path, f"{table} {eid}: source must be an https address or 'Winapp2: <entry>' ({src})")
    title = entry.get("title")
    if table in ("rule", "generic") and not (isinstance(title, str) or (
            isinstance(title, list) and len(title) == 2 and all(isinstance(t, str) and t.strip() for t in title))):
        err(path, f"{table} {eid}: title must be a name or [deutsch, englisch]")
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
        if "touchy" in value and "reviewed" not in value:
            err(rel, f"override '{key}': the numbers in touchy need a stamp (--stamp)")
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


WINAPP = Path(__file__).resolve().parent.parent / "rules" / "winapp2"
BATCH = 150
KEY_LINE = re.compile(r"(FileKey|RegKey)(\d+)$")


def read_ini(path=None):
    """Return the winapp2 entries: name, comment-free lines, keys, detect lines."""
    entries = []
    cur = None
    text = (path or WINAPP / "winapp2.ini").read_text(encoding="utf-8", errors="replace")
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(";"):
            continue
        if line.startswith("[") and line.endswith("]"):
            cur = {"name": line[1:-1], "lines": [], "keys": [], "detect": []}
            entries.append(cur)
            continue
        key, sep, value = line.partition("=")
        if cur is None or not sep:
            continue
        cur["lines"].append(line)
        match = KEY_LINE.match(key)
        if match:
            cur["keys"].append((match.group(1), int(match.group(2)), value))
        elif key.startswith("Detect"):
            cur["detect"].append(value)
    return entries


def fingerprint(entry):
    """First 16 hex digits of SHA-256 over the name and the entry's lines (see bauplan.md)."""
    text = "\n".join([entry["name"], *entry["lines"]])
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def parts(entry):
    """Split each key into parts: FileKey per pattern, RegKey per value name."""
    for art, nr, value in entry["keys"]:
        if art == "FileKey":
            fields = value.split("|")
            path = fields[0]
            patterns = fields[1].split(";") if len(fields) > 1 and fields[1] else ["*"]
            for pattern in patterns:
                yield art, nr, path, pattern
        else:
            path, _, names = value.partition("|")
            for name in names.split(";") if names else [""]:
                yield art, nr, path, name


def glob_alternatives(globs):
    """Compile '*' globs against lower-case 'path|pattern' text, slash-normalised."""
    if not globs:
        return None
    alternatives = []
    for glob in globs:
        pieces = glob.lower().replace("\\", "/").split("*")
        alternatives.append("(?:" + ".*".join(re.escape(p) for p in pieces) + ")")
    return re.compile("|".join(alternatives), re.S)


def load_classes():
    data = tomllib.loads((WINAPP / "classes.toml").read_text(encoding="utf-8"))
    classes = []
    for index, cls in enumerate(data.get("class", []), 1):
        classes.append({
            "id": f"{index:02d} {cls['what'][0]}",
            "raw": cls["match"],
            "match": glob_alternatives(cls["match"]),
            "not": glob_alternatives(cls.get("not", [])),
            "risk": cls["risk"],
        })
    return classes


def compared(path, pattern):
    """What a part is compared as. LocalCache is where a Store app keeps its data, not a cache."""
    return f"{path}|{pattern}".lower().replace("\\", "/").replace("localcache", "localdata")


def classify(text, classes):
    """First class that matches and is not excluded by 'not' wins."""
    for cls in classes:
        if cls["match"].fullmatch(text) and not (cls["not"] and cls["not"].fullmatch(text)):
            return cls
    return None


def classified(entries, classes):
    """Yield (entry, art, nr, path, pattern, class) for every part."""
    for entry in entries:
        for art, nr, path, pattern in parts(entry):
            yield entry, art, nr, path, pattern, classify(compared(path, pattern), classes)


def classes_report():
    classes = load_classes()
    total = 0
    sonst = 0
    counts = Counter()
    for _, _, _, _, _, cls in classified(read_ini(), classes):
        total += 1
        # "Sonstiges" is the catch-all class (match "*") or a part no class matched.
        if cls is None or cls["raw"] == ["*"]:
            sonst += 1
        if cls is not None:
            counts[cls["id"]] += 1
    share = round(100 * sonst / total, 1) if total else 0.0
    print(json.dumps({"schluessel": total, "sonstiges": sonst, "anteil": share,
                      "je_klasse": dict(counts)}))
    return 0


def write_batches(folder):
    classes = load_classes()
    entries = [e for e in read_ini() if e["keys"]]
    folder.mkdir(parents=True, exist_ok=True)
    rows = {}
    for entry, art, nr, path, pattern, cls in classified(entries, classes):
        rows.setdefault(entry["name"], []).append({
            "nr": nr, "art": art, "pfad": path, "muster": pattern,
            "klasse": cls["id"] if cls else "(nicht eingestuft)",
            "risiko": cls["risk"] if cls else "touchy",
        })
    batches = [entries[i:i + BATCH] for i in range(0, len(entries), BATCH)]
    width = max(2, len(str(len(batches))))
    for number, chunk in enumerate(batches, 1):
        out = [{"name": e["name"], "app": e["detect"], "schluessel": rows[e["name"]]}
               for e in chunk]
        target = folder / f"stapel-{number:0{width}d}.json"
        target.write_text(json.dumps(out, ensure_ascii=False, indent=1), encoding="utf-8")
    print(f"{len(entries)} entries in {len(batches)} batches")
    return 0


def plain(text):
    """One line, no dashes, so the rules check passes."""
    return " ".join(str(text).split()).replace("\u2014", ",").replace("\u2013", ",")


def add_skips(lines, skips, old):
    known = set(old.get("skip", []))
    fresh = [(n, g) for n, g in skips.items() if n not in known]
    if not fresh:
        return lines
    start = next(i for i, line in enumerate(lines) if re.match(r"skip\s*=\s*\[", line))
    end = next(i for i in range(start, len(lines)) if lines[i].strip() == "]")
    added = [f"  {json.dumps(n, ensure_ascii=False)},  # {plain(g)}" for n, g in fresh]
    return lines[:end] + added + lines[end:]


def set_values(lines, name, values, grund=None):
    """Set key = value in the [rule."name"] section, creating the section if needed."""
    header = f"[rule.{json.dumps(name, ensure_ascii=False)}]"
    note = f"  # {plain(grund)}" if grund else ""
    start = next((i for i, line in enumerate(lines) if line.strip() == header), None)
    if start is None:
        return lines + ["", header] + [f"{k} = {v}{note}" for k, v in values.items()]
    end = next((j for j in range(start + 1, len(lines)) if lines[j].startswith("[")), len(lines))
    for key, literal in values.items():
        at = next((j for j in range(start + 1, end)
                   if lines[j].partition("=")[0].strip() == key), None)
        if at is not None:
            lines[at] = f"{key} = {literal}{note}"
        else:
            lines.insert(start + 1, f"{key} = {literal}{note}")
            end += 1
    return lines


def merge(folder):
    entries = {e["name"]: e for e in read_ini()}
    overrides = WINAPP / "overrides.toml"
    text = overrides.read_text(encoding="utf-8") if overrides.exists() else ""
    old = tomllib.loads(text)
    stamps, risks, skips = {}, {}, {}
    for urteil in sorted(folder.glob("urteil-*.json")):
        number = urteil.stem.split("-", 1)[1]
        batch = json.loads((folder / f"stapel-{number}.json").read_text(encoding="utf-8"))
        names = {b["name"] for b in batch}
        verdict = json.loads(urteil.read_text(encoding="utf-8"))
        weg = {w["name"]: w["grund"] for w in verdict.get("weglassen", [])}
        heikel = {h["name"]: h for h in verdict.get("heikel", [])}
        for name in set(weg) | set(heikel):
            if name not in names:
                print(f"ERROR {urteil.name}: '{name}' is not in stapel-{number}.json")
                return 1
        for name in names:
            if name in weg:
                skips[name] = weg[name]
            elif name in heikel:
                risks[name] = heikel[name]
                if heikel[name].get("schluessel"):
                    stamps[name] = fingerprint(entries[name])
            elif name in entries:
                stamps[name] = fingerprint(entries[name])
            else:
                print(f"ERROR {urteil.name}: '{name}' is not in winapp2.ini")
                return 1
    lines = text.splitlines()
    lines = add_skips(lines, skips, old)
    for name, grund in risks.items():
        nrs = sorted(set(grund.get("schluessel", [])))
        lines = set_values(lines, name, {"touchy": nrs} if nrs else {"risk": '"touchy"'}, grund["grund"])
    for name, fp in stamps.items():
        lines = set_values(lines, name, {"reviewed": f'"{fp}"'})
    new = "\n".join(lines) + "\n"
    tomllib.loads(new)  # refuse to write broken TOML
    overrides.write_text(new, encoding="utf-8")
    print(f"skip {len(skips)}, touchy {len(risks)}, reviewed {len(stamps)}")
    return 0


def stamp(names):
    entries = {e["name"]: e for e in read_ini()}
    missing = [n for n in names if n not in entries]
    if missing:
        print(f"ERROR not in winapp2.ini: {', '.join(missing)}")
        return 1
    overrides = WINAPP / "overrides.toml"
    lines = overrides.read_text(encoding="utf-8").splitlines()
    for name in names:
        lines = set_values(lines, name, {"reviewed": f'"{fingerprint(entries[name])}"'})
    new = "\n".join(lines) + "\n"
    tomllib.loads(new)  # refuse to write broken TOML
    overrides.write_text(new, encoding="utf-8", newline="\n")
    print(f"reviewed {len(names)}")
    return 0


def digest():
    total = hashlib.sha256()
    for entry, art, nr, path, pattern, cls in classified(read_ini(), load_classes()):
        number = int(cls["id"].split()[0]) if cls else 0
        total.update(f"{entry['name']}\t{art}{nr}\t{path}|{pattern}\t{number}\n".encode())
    print(total.hexdigest())
    return 0


def main():
    if sys.argv[1:2] == ["--stamp"] and len(sys.argv) > 2:
        return stamp(sys.argv[2:])
    if sys.argv[1:2] == ["--digest"]:
        return digest()
    if sys.argv[1:2] == ["--classes"]:
        return classes_report()
    if sys.argv[1:2] == ["--batches"] and len(sys.argv) == 3:
        return write_batches(Path(sys.argv[2]))
    if sys.argv[1:2] == ["--merge"] and len(sys.argv) == 3:
        return merge(Path(sys.argv[2]))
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
