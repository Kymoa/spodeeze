#!/usr/bin/env python3
"""Contrôles statiques d'un projet Rust + Slint, SANS compiler (quelques secondes).

Détecte les erreurs qui coûtent le plus cher en allers-retours :
  - accolades / parenthèses déséquilibrées après un patch
  - callbacks Slint sans gestionnaire Rust (`on_xxx`) => boutons « morts »
  - x:/y: placés directement dans un layout (ignorés par Slint)
  - width/height combinés avec min-/max- sur le même élément (erreur Slint)
  - pièges connus : viewport-width déprécié, `image-fit: cover` nu, Math.sin sans angle,
    affectation de popup.x/y, glyphes absents de Segoe UI
  - fichiers trop longs (coûteux à relire et à patcher)

Usage : python check_project.py <dossier-du-projet>
"""
import collections
import glob
import os
import re
import sys

root = sys.argv[1] if len(sys.argv) > 1 else "."
issues = []


def read(p):
    with open(p, encoding="utf-8") as f:
        return f.read()


def strip(s, rust=False):
    s = re.sub(r'"(\\.|[^"\\])*"', '""', s)
    s = re.sub(r"//[^\n]*", "", s)
    if rust:
        s = re.sub(r"'(\\.|[^'\\])'", "''", s)
    return s


slints = sorted(glob.glob(os.path.join(root, "ui", "**", "*.slint"), recursive=True)) or sorted(
    glob.glob(os.path.join(root, "**", "*.slint"), recursive=True))
rusts = sorted(glob.glob(os.path.join(root, "src", "**", "*.rs"), recursive=True))
rel = lambda p: os.path.relpath(p, root)

# 1 -- équilibre des délimiteurs
for p in slints + rusts:
    t = strip(read(p), p.endswith(".rs"))
    for a, b in ("{}", "()", "[]"):
        if t.count(a) != t.count(b):
            issues.append(f"[délimiteurs] {rel(p)} : {t.count(a)} '{a}' pour {t.count(b)} '{b}'")

# 2 -- callbacks Slint <-> gestionnaires Rust
handlers = collections.Counter()
for p in rusts:
    handlers.update(re.findall(r"\.on_([a-z0-9_]+)\s*\(", read(p)))
declared, where = collections.Counter(), collections.defaultdict(list)
for p in slints:
    s = read(p)
    for m in re.finditer(r"export (global|component) (\w+)(?: inherits (\w+))? \{", s):
        kind, name, base = m.groups()
        if kind == "component" and base != "Window":
            continue
        i, depth = m.end(), 1
        while depth and i < len(s):
            depth += (s[i] == "{") - (s[i] == "}")
            i += 1
        for cb in re.findall(r"^\s{4}callback ([a-z0-9-]+)\s*\(", s[m.end():i], re.M):
            fn = cb.replace("-", "_")
            declared[fn] += 1
            where[fn].append(name)
for fn, n in declared.items():
    if handlers[fn] < n:
        issues.append(f"[callback sans gestionnaire] {fn} ({', '.join(where[fn])}) : {handlers[fn]}/{n} on_{fn}()")

# 3 + 4 -- structure des éléments Slint
LAYOUTS = {"HorizontalLayout", "VerticalLayout", "GridLayout"}
for p in slints:
    types, props = [], []
    for n, line in enumerate(read(p).split("\n"), 1):
        st = line.strip()
        if not st or st.startswith("//"):
            continue
        if props and re.match(r"[a-z-]+\s*:", st):
            props[-1].add(re.match(r"([a-z-]+)", st).group(1))
            if re.match(r"(x|y)\s*:", st) and len(types) >= 2 and types[-2] in LAYOUTS and types[-1] not in LAYOUTS:
                issues.append(f"[x/y dans un layout] {rel(p)}:{n} <{types[-1]}> dans <{types[-2]}> : « {st[:50]} »")
        o, c = st.count("{"), st.count("}")
        m = re.search(r"([A-Z]\w*)\s*\{\s*$", st)
        if o > c:
            types.append(m.group(1) if m else "?")
            props.append(set())
        elif c > o:
            for _ in range(c - o):
                if props:
                    ps = props.pop()
                    types.pop()
                    for d in ("width", "height"):
                        if d in ps and ({"min-" + d, "max-" + d} & ps):
                            issues.append(f"[{d} + min/max] {rel(p)}:{n} : utiliser preferred-{d}")

# 5 -- pièges connus
PIEGES = [
    (r"viewport-(width|height)\s*:", "déprécié : content-width / content-height (ScrollView)"),
    (r"image-fit\s*:\s*cover\s*;", "écrire ImageFit.cover (une propriété nommée `cover` masque la valeur)"),
    (r"Math\.(sin|cos|tan)\((?![^)]*(rad|deg))", "Math.sin/cos/tan attend un angle : 1rad * (x)"),
    (r"\bpopup\.(x|y)\s*=", "un PopupWindow ne se modifie pas de l'extérieur : propriétés locales menu-x / menu-y"),
    (r'text\s*:\s*"[^"]*[✕✓✔♡★☆⌕][^"]*"', "glyphe absent de Segoe UI (case vide) : dessiner une icône Path"),
]
for p in slints:
    for n, line in enumerate(read(p).split("\n"), 1):
        for pat, msg in PIEGES:
            if re.search(pat, line):
                issues.append(f"[piège Slint] {rel(p)}:{n} : {msg}")

# 6 -- fichiers trop longs
for p in slints + rusts:
    n = read(p).count("\n")
    if n > 600:
        issues.append(f"[taille] {rel(p)} : {n} lignes -> découper en modules (chaque relecture coûte des tokens)")

print(f"{len(slints)} fichiers .slint, {len(rusts)} fichiers .rs, {sum(declared.values())} callbacks vérifiés")
if issues:
    print(f"{len(issues)} point(s) à regarder :")
    for i in issues[:40]:
        print("  -", i)
    if len(issues) > 40:
        print(f"  ... et {len(issues) - 40} autres")
    sys.exit(1)
print("Aucun problème détecté.")
