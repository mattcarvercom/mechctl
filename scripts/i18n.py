#!/usr/bin/env python3
"""Translation helper for mechgui.

  scripts/i18n.py extract   write crates/mechgui/locales/template.json (every English text the program can show)
  scripts/i18n.py check     compare each locales/<lang>.json with the template: unknown keys, missing texts,
                            placeholders that differ

Texts are the English strings written as t!("...") in crates/mechgui/src/*.rs, plus the ones that reach the
screen indirectly (listed in locales/extra-keys.txt: battery states, fan profiles, ...).
"""
import json, re, sys, pathlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "crates/mechgui/src"
LOC = ROOT / "crates/mechgui/locales"
SKIP_FILES = {"i18n.rs"}


def unescape(raw: str) -> str:
    out, i = [], 0
    while i < len(raw):
        c = raw[i]
        if c != "\\":
            out.append(c); i += 1; continue
        n = raw[i + 1]
        if n == "\n":  # line continuation: drop the newline and the next line's indentation
            i += 2
            while i < len(raw) and raw[i] in " \t\n":
                i += 1
            continue
        simple = {"n": "\n", "t": "\t", '"': '"', "\\": "\\", "'": "'", "r": "\r", "0": "\0"}
        if n in simple:
            out.append(simple[n]); i += 2; continue
        if n == "u":
            j = raw.index("}", i)
            out.append(chr(int(raw[i + 3:j], 16))); i = j + 1; continue
        raise SystemExit(f"unsupported escape \\{n}")
    return "".join(out)


def keys_in(text: str):
    cut = text.find("#[cfg(test)]")
    if cut >= 0:
        text = text[:cut]
    for m in re.finditer(r'(?<![A-Za-z_0-9])t!\(\s*"((?:[^"\\]|\\.)*)"', text, re.S):
        yield unescape(m.group(1))


def extract():
    keys = {}
    for f in sorted(SRC.glob("*.rs")):
        if f.name in SKIP_FILES:
            continue
        for k in keys_in(f.read_text()):
            keys.setdefault(k, f.name)
    extra = LOC / "extra-keys.txt"
    if extra.exists():
        for line in extra.read_text().splitlines():
            line = line.strip()
            if line and not line.startswith("#"):
                keys.setdefault(line, "extra-keys.txt")
    return keys


def placeholders(s: str):
    return sorted(re.findall(r"\{([a-z_]+)\}", s))


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "check"
    keys = extract()
    if cmd == "extract":
        (LOC / "template.json").write_text(json.dumps({k: k for k in keys}, ensure_ascii=False, indent=2) + "\n")
        print(f"{len(keys)} texts -> locales/template.json")
        return
    bad = 0
    for f in sorted(LOC.glob("*.json")):
        if f.stem in ("template", "heights"):
            continue
        t = json.loads(f.read_text())
        unknown = [k for k in t if k not in keys]
        missing = [k for k in keys if k not in t]
        wrong = [k for k in t if k in keys and placeholders(k) != placeholders(t[k])]
        print(f"{f.stem:6} {len(t) - len(unknown):4}/{len(keys)} translated, {len(missing)} missing, {len(unknown)} unknown, {len(wrong)} with wrong placeholders")
        for k in unknown:
            print("   unknown:", k[:80])
        for k in wrong:
            print("   placeholders:", k[:80])
        bad += len(unknown) + len(wrong)
    sys.exit(1 if bad else 0)


main()
