#!/usr/bin/env python3
"""Patchs ciblés de fichiers : remplacer au lieu de réécrire (économise des milliers de tokens).

Usage dans un script :
    import sys; sys.path.insert(0, "tools")          # dossier où ce fichier est copié
    from edit_lib import edit, insert_before, append
    edit("src/app.rs", [("ancien texte unique", "nouveau texte")])

Chaque « ancien texte » doit apparaître EXACTEMENT une fois, sinon une erreur claire est levée
(0 = ancre périmée ; plusieurs = ancre trop courte, ajouter du contexte). Tout ou rien :
rien n'est écrit si une ancre échoue.
"""


def _read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def _write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def edit(path, pairs):
    s = _read(path)
    for old, new in pairs:
        n = s.count(old)
        if n != 1:
            apercu = old.strip().splitlines()[0][:80] if old.strip() else repr(old)
            raise SystemExit(f"[edit] {path}: ancre {'absente' if n == 0 else f'présente {n} fois'} : « {apercu} »")
        s = s.replace(old, new, 1)
    _write(path, s)


def insert_before(path, anchor, text):
    edit(path, [(anchor, text + anchor)])


def append(path, text):
    _write(path, _read(path) + text)


if __name__ == "__main__":
    print(__doc__)
