#!/usr/bin/env python3
"""Rebuild the shop's pictures and UI dumps from shop.html. Usage: build.py CHROME"""
import json, pathlib, re, subprocess, sys, tempfile
from xml.sax.saxutils import quoteattr

here = pathlib.Path(__file__).resolve().parent
FLAGS = ["--headless=new", "--hide-scrollbars", "--force-device-scale-factor=2", "--window-size=360,800"]
BASE = dict(text="", cls="FrameLayout", desc="", click="false", pwd="false")


def node(b, id="", end=" />", **kw):
    v = {**BASE, **kw}
    rid = f"com.example.shop:id/{id}" if id else ""
    return (
        f'<node index="0" text={quoteattr(v["text"])} resource-id="{rid}" class="android.widget.{v["cls"]}" '
        f'package="com.example.shop" content-desc={quoteattr(v["desc"])} checkable="false" checked="false" '
        f'clickable="{v["click"]}" enabled="true" focusable="{v["click"]}" focused="false" scrollable="false" '
        f'long-clickable="false" password="{v["pwd"]}" selected="false" bounds="[{b[0]},{b[1]}][{b[2]},{b[3]}]"{end}'
    )


PLAIN = {"title", "name", "price", "total", "quantity", "order", "paid", "cart_count"}
for screen in ["login", "home", "home_1", "lamp", "cart", "cart_2", "done"]:
    url = f"{(here / 'shop.html').as_uri()}#{screen}"
    with tempfile.TemporaryDirectory() as profile:
        chrome = [sys.argv[1], *FLAGS, f"--user-data-dir={profile}"]
        subprocess.run([*chrome, f"--screenshot={here.parent / (screen + '.png')}", url], check=True, capture_output=True, timeout=60)
        dom = subprocess.run([*chrome, "--dump-dom", url], check=True, capture_output=True, text=True, timeout=60).stdout
    tree = json.loads(re.search(r'id="tree">(.*?)</script>', dom, re.S).group(1))
    rows = []
    for e in tree:
        click = bool(e["id"]) and e["id"] not in PLAIN
        cls = "EditText" if e["edit"] is not None else "Button" if click else "TextView"
        rows.append(node(e["b"], e["id"], text=e["text"], desc=e["desc"], cls=cls,
                         click=str(click).lower(), pwd=str(e["edit"] == "password").lower()))
    xml = '<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hierarchy rotation="0">'
    (here.parent / f"{screen}.xml").write_text(xml + node([0, 0, 1080, 2400], end=">") + "\n" + "\n".join(rows) + "\n</node></hierarchy>\n")
