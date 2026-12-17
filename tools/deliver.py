#!/usr/bin/env python3
"""Livraison économe : zip des SEULS fichiers modifiés depuis la dernière livraison.

    python deliver.py <projet> <dossier-sortie> <version> [--full]

- crée <sortie>/<nom>-patch-<version>.zip (fichiers nouveaux ou modifiés + SUPPRIMER.txt si besoin)
- `--full` : zip complet (jalons, ou si l'utilisateur le demande) ; la 1re livraison est complète
- mémorise l'état dans <projet>/.livraison.json
L'utilisateur décompresse PAR-DESSUS son dossier : un patch est ~10 fois plus petit qu'un zip complet.
"""
import hashlib
import json
import os
import sys
import zipfile

EXCLUS = {"target", "dist", ".git", "__pycache__", ".livraison.json"}


def fichiers(root):
    for d, dirs, fs in os.walk(root):
        dirs[:] = [x for x in dirs if x not in EXCLUS]
        for f in fs:
            if f not in EXCLUS and not f.endswith(".zip"):
                yield os.path.relpath(os.path.join(d, f), root).replace("\\", "/")


def empreinte(p):
    with open(p, "rb") as f:
        return hashlib.sha1(f.read()).hexdigest()


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    full = "--full" in sys.argv
    if len(args) < 3:
        print(__doc__)
        sys.exit(2)
    proj, out, version = args[:3]
    os.makedirs(out, exist_ok=True)
    memo = os.path.join(proj, ".livraison.json")
    ancien = json.load(open(memo)) if os.path.exists(memo) else {}
    actuel = {f: empreinte(os.path.join(proj, f)) for f in fichiers(proj)}
    changes = sorted(f for f, h in actuel.items() if ancien.get(f) != h)
    supprimes = sorted(set(ancien) - set(actuel))
    nom = os.path.basename(os.path.abspath(proj))
    complet = full or not ancien
    cible = os.path.join(out, f"{nom}-{version}.zip" if complet else f"{nom}-patch-{version}.zip")
    liste = sorted(actuel) if complet else changes
    with zipfile.ZipFile(cible, "w", zipfile.ZIP_DEFLATED) as z:
        for f in liste:
            z.write(os.path.join(proj, f), f"{nom}/{f}")
        if supprimes and not complet:
            z.writestr(f"{nom}/SUPPRIMER.txt", "Fichiers à supprimer :\n" + "\n".join(supprimes) + "\n")
    json.dump(actuel, open(memo, "w"))
    print(f"{cible} : {len(liste)} fichier(s), {os.path.getsize(cible) // 1024} Ko ; {len(supprimes)} suppression(s)")


main()
