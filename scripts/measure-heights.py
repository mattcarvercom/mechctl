#!/usr/bin/env python3
"""Measure how tall each screen of mechgui is in each language and write crates/mechgui/locales/heights.json.

A translation wraps differently from the English text, so each window height is measured, not guessed: this runs
`mechgui --screenshot` for every screen with plenty of spare room (`--shot-pad 240`) and finds the last row of
content. Needs Pillow (`pip install pillow`, or any python that has it), a built `target/debug/mechgui`
(or pass the binary), and a display (it opens real windows for a few seconds each; run it when you are not using
the screen).

  scripts/measure-heights.py [--bin PATH] [--only update|settings|about] [LANG ...]
      (default: every language that has a locales/<lang>.json; `--only update` measures just the update card, `--only settings` just the Settings page; both much faster)
"""
import json, pathlib, subprocess, sys, tempfile
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
LOC = ROOT / "crates/mechgui/locales"
W = 560.0
MINI_W = 440.0
MINI_SLACK = 16.0  # room under the last row of the mini window

# key -> (extra flags, window width in logical px)
SCREENS = {
    "main_ready": (["--demo-setup", "ready"], W),
    "main_mismatch": (["--demo-setup", "mismatch"], W),
    "main_ready_untested": (["--demo-setup", "ready", "--demo-board", "Foo"], W),
    "main_ready_update": (["--demo-setup", "ready", "--demo-update", "9.9.9"], W),
    "not_installed": (["--demo-setup", "not-installed"], W),
    "starting": (["--demo-setup", "starting"], W),
    "needs_module": (["--demo-setup", "needs-module"], W),
    "failed": (["--demo-setup", "failed"], W),
    "stopped": (["--demo-setup", "stopped"], W),
    "stopped_untested": (["--demo-setup", "stopped", "--demo-board", "Foo"], W),
    "about": (["--page", "about", "--demo-setup", "ready"], W),
    "about_warn": (["--page", "about", "--demo-setup", "stopped"], W),
    "settings_login": (["--page", "settings"], W),
    "mini": (["--mini", "--demo-setup", "ready"], MINI_W),
    "mini_warn": (["--mini", "--demo-setup", "stopped"], MINI_W),
}


def content_bottom(png: pathlib.Path, width: float, border: bool) -> float:
    im = Image.open(png).convert("RGB")
    w, h = im.size
    sc = w / width
    px = im.load()
    bg = px[5, h - 3] if not border else px[w // 2, h - 6]
    x0, x1 = (6, w - 6) if border else (0, w - int(14 * sc))
    y0, y1 = (2, h - 4) if border else (0, h)
    last = 0
    for y in range(y0, y1):
        if any(sum(abs(px[x, y][i] - bg[i]) for i in range(3)) > 12 for x in range(x0, x1, 2)):
            last = y
    return last / sc


def main():
    args = sys.argv[1:]
    binary = ROOT / "target/debug/mechgui"
    if "--bin" in args:
        i = args.index("--bin")
        binary = pathlib.Path(args[i + 1])
        del args[i:i + 2]
    only = None
    if "--only" in args:
        i = args.index("--only")
        only = args[i + 1]
        del args[i:i + 2]
    langs = args or [f.stem for f in sorted(LOC.glob("*.json")) if f.stem not in ("template", "heights")]
    out_path = LOC / "heights.json"
    out = json.loads(out_path.read_text()) if out_path.exists() else {}
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="mechgui-heights-"))
    for lang in langs:
        res = {}
        for key, (flags, width) in SCREENS.items():
            if only == "update" and key not in ("main_ready", "main_ready_update"):
                continue
            if only == "settings" and key != "settings_login":
                continue
            if only == "about" and key not in ("about", "about_warn"):
                continue
            png = tmp / f"{lang}-{key}.png"
            subprocess.run(
                [str(binary), "--screenshot", str(png), "--shot-delay", "3", "--shot-pad", "240", "--lang", lang, *flags],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
            )
            if not png.exists():
                raise SystemExit(f"no screenshot for {lang} {key}")
            mini = key.startswith("mini")
            res[key] = content_bottom(png, width, border=mini)
        r = lambda v: round(v + 0.499)  # round up
        if only == "update":
            out.setdefault(lang, {})["update_card"] = r(res["main_ready_update"] - res["main_ready"])
            print(lang, "update_card", out[lang]["update_card"])
            continue
        if only == "about":
            for k in ("about", "about_warn"):
                out.setdefault(lang, {})[k] = r(res[k])
            print(lang, "about", out[lang]["about"], out[lang]["about_warn"])
            continue
        if only == "settings":
            out.setdefault(lang, {})["settings_login"] = r(res["settings_login"])
            print(lang, "settings_login", out[lang]["settings_login"])
            continue
        h = {
            "main_ready": r(res["main_ready"]),
            "main_mismatch": r(res["main_mismatch"]),
            "untested_main": r(res["main_ready_untested"] - res["main_ready"]),
            "update_card": r(res["main_ready_update"] - res["main_ready"]),
            "not_installed": r(res["not_installed"]),
            "starting": r(res["starting"]),
            "needs_module": r(res["needs_module"]),
            "failed_log": r(res["failed"]),
            "stopped": r(res["stopped"]),
            "untested_setup": r(res["stopped_untested"] - res["stopped"]),
            "about": r(res["about"]),
            "about_warn": r(res["about_warn"]),
            "settings_login": r(res["settings_login"]),
            "mini": r(res["mini"] + MINI_SLACK),
            "mini_warn": r(res["mini_warn"] + MINI_SLACK),
        }
        out[lang] = h
        print(lang, h)
    out_path.write_text(json.dumps(out, indent=2, sort_keys=True) + "\n")


main()
