#!/usr/bin/env python3
"""Dessine les icônes SVG (M L C Z) d'un fichier .slint en une planche PNG pour les CONTRÔLER
visuellement avant livraison (la vraie fenêtre n'est pas visible : c'est le seul « œil » disponible).

    python icon_sheet.py ui/components/icons.slint /tmp/icones.png [colonnes]

Détecte les lignes :  out property <string> nom: "M3 3 L10 3 ...";   puis regarder le PNG avec `view`.
"""
import math
import re
import sys

from PIL import Image, ImageDraw


def parse(d):
    toks = re.findall(r"[MLCZ]|-?\d+\.?\d*", d)
    subs, cur, i, cmd, pos = [], [], 0, None, (0, 0)
    while i < len(toks):
        if toks[i] in "MLCZ":
            cmd = toks[i]
            i += 1
        if cmd == "M":
            if cur:
                subs.append(cur)
            pos = (float(toks[i]), float(toks[i + 1]))
            cur, i, cmd = [pos], i + 2, "L"
        elif cmd == "L":
            pos = (float(toks[i]), float(toks[i + 1]))
            cur.append(pos)
            i += 2
        elif cmd == "C":
            p0, v = pos, list(map(float, toks[i:i + 6]))
            i += 6
            for s in range(1, 13):
                t = s / 12
                u = 1 - t
                cur.append((u**3 * p0[0] + 3 * u * u * t * v[0] + 3 * u * t * t * v[2] + t**3 * v[4],
                            u**3 * p0[1] + 3 * u * u * t * v[1] + 3 * u * t * t * v[3] + t**3 * v[5]))
            pos = (v[4], v[5])
        elif cmd == "Z":
            if cur:
                cur.append(cur[0])
                subs.append(cur)
                cur = []
        else:
            i += 1
    if cur:
        subs.append(cur)
    return subs


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    src, out = sys.argv[1], sys.argv[2]
    cols = int(sys.argv[3]) if len(sys.argv) > 3 else 8
    icons = re.findall(r'out property <string> ([a-z0-9-]+):\s*"([^"]+)"', open(src, encoding="utf-8").read())
    cell, S = 130, 4
    rows = math.ceil(len(icons) / cols)
    sheet = Image.new("RGB", (cols * cell, rows * cell), (20, 20, 28))
    dr = ImageDraw.Draw(sheet)
    for k, (name, d) in enumerate(icons):
        ox, oy = (k % cols) * cell + 17, (k // cols) * cell + 6
        for pts in parse(d):
            dr.line([(ox + x * S, oy + y * S) for x, y in pts], fill=(235, 235, 245), width=int(2 * S), joint="curve")
        dr.text((ox - 9, oy + 108), name, fill=(150, 150, 180))
    sheet.save(out)
    print(f"{len(icons)} icônes -> {out}")


main()
