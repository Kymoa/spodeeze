//! Logique de playlists indépendante de la base (réorganisation). La persistance est dans
//! `database` ; l'affichage et les actions utilisateur sont dans `app`.

/// Déplace l'élément `from` à la position `to`. Renvoie `false` (sans rien changer) si les
/// indices sont invalides ou identiques.
pub fn move_item<T>(v: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= v.len() || to >= v.len() || from == to {
        return false;
    }
    let item = v.remove(from);
    v.insert(to, item);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deplace_vers_le_haut_et_le_bas() {
        let mut v = vec![1, 2, 3, 4];
        assert!(move_item(&mut v, 2, 0));
        assert_eq!(v, vec![3, 1, 2, 4]);
        assert!(move_item(&mut v, 0, 3));
        assert_eq!(v, vec![1, 2, 4, 3]);
    }

    #[test]
    fn indices_invalides_ne_changent_rien() {
        let mut v = vec![1, 2, 3];
        assert!(!move_item(&mut v, 0, 3));
        assert!(!move_item(&mut v, 5, 0));
        assert!(!move_item(&mut v, 1, 1));
        assert_eq!(v, vec![1, 2, 3]);
    }
}

/// Texte d'une playlist au format M3U étendu : `(durée en secondes, « artiste - titre », chemin)`.
pub fn build_m3u(entries: &[(u32, String, String)]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for (secs, label, path) in entries {
        out.push_str(&format!("#EXTINF:{secs},{label}\n{path}\n"));
    }
    out
}

/// Chemins listés dans un fichier M3U (les commentaires et lignes vides sont ignorés).
/// Les chemins relatifs sont résolus à partir de `base`.
pub fn parse_m3u(text: &str, base: &std::path::Path) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let p = std::path::Path::new(l);
            if p.is_absolute() { l.to_string() } else { base.join(p).to_string_lossy().into_owned() }
        })
        .collect()
}

#[cfg(test)]
mod m3u_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn aller_retour_m3u() {
        let txt = build_m3u(&[(120, "A - B".into(), "C:/m/a.mp3".into()), (60, "X - Y".into(), "C:/m/b.mp3".into())]);
        assert!(txt.starts_with("#EXTM3U\n#EXTINF:120,A - B\n"));
        assert_eq!(parse_m3u(&txt, Path::new("C:/")), vec!["C:/m/a.mp3", "C:/m/b.mp3"]);
    }

    #[test]
    fn chemins_relatifs_resolus() {
        let v = parse_m3u("\u{feff}#EXTM3U\n\nsous/a.mp3\n", Path::new("D:/musique"));
        assert_eq!(v.len(), 1);
        assert!(v[0].replace('\\', "/").ends_with("musique/sous/a.mp3"));
    }
}
