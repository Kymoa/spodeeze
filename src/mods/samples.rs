//! Documentation des mods (copiée dans le dossier des mods) et installation d'un mod.
//! Aucun mod n'est intégré à l'application : ils se distribuent à part (.spmod).

use std::path::{Path, PathBuf};

const DOC: &str = include_str!("../../assets/LISEZMOI-mods.txt");

/// Modèle de départ d'un nouveau mod (Paramètres > Mods > Mode développeur).
pub const TEMPLATE: &str = r#"// name: Mon mod
// version: 1.0
// author: Moi
// description: Décrivez ici ce que fait votre mod.

// Appelée au démarrage, ou quand le mod est activé.
fn on_start() {
    toast("Mon mod est actif");
}

// Appelée quand un morceau démarre. `track` contient title, artist, album, genre, year, duration, path, favorite.
fn on_track_start(track) {
    // toast(track.title + " - " + track.artist);
}

// Autres idées : add_player_menu("Boost", ["1x", "x2"], "ma_fonction"), set_volume(2.0), add_button(...).
// Toute la liste des actions est dans LISEZMOI.txt (même dossier que les mods).
"#;

/// Anciens exemples retirés de Spodeeze : supprimés du dossier des mods s'ils portent encore
/// l'en-tête d'origine (`author: Spodeeze`), jamais un fichier de l'utilisateur.
const REMOVED_SAMPLES: [&str; 4] = [
    "exemple-notification.rhai",
    "exemple-theme-orange.rhai",
    "exemple-boutons-volume.rhai",
    "exemple-compteur.rhai",
];

/// Crée le dossier des mods et y ajoute la documentation si elle est absente.
pub fn ensure_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    for name in REMOVED_SAMPLES {
        let p = dir.join(name);
        let ours = std::fs::read_to_string(&p).map(|c| c.contains("// author: Spodeeze")).unwrap_or(false);
        if ours {
            let _ = std::fs::remove_file(p);
        }
    }
    let doc = dir.join("LISEZMOI.txt");
    if !doc.exists() {
        let _ = std::fs::write(doc, DOC);
    }
}

/// Installe un mod choisi par l'utilisateur : un paquet `.spmod` (copié puis décompressé) ou un
/// simple fichier `.rhai` (copié dans le dossier des mods). Renvoie l'identifiant du mod.
pub fn install(src: &Path, dir: &Path) -> Result<String, String> {
    if super::package::is_package(src) {
        std::fs::create_dir_all(dir).map_err(|e| format!("Dossier des mods inaccessible : {e}"))?;
        let name = src.file_name().ok_or("Nom de fichier invalide.")?;
        let copy = dir.join(name);
        if src != copy {
            std::fs::copy(src, &copy).map_err(|e| format!("Copie impossible : {e}"))?;
        }
        return super::package::extract(&copy, dir);
    }
    let ok = src.extension().map(|e| e.eq_ignore_ascii_case("rhai")).unwrap_or(false);
    if !ok {
        return Err("Un mod est un paquet .spmod ou un fichier .rhai.".into());
    }
    let name = src.file_name().ok_or("Nom de fichier invalide.")?.to_string_lossy().into_owned();
    let size = std::fs::metadata(src).map_err(|e| format!("Lecture impossible : {e}"))?.len();
    if size > 200_000 {
        return Err("Fichier trop volumineux (200 Ko maximum).".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Dossier des mods inaccessible : {e}"))?;
    let target: PathBuf = dir.join(&name);
    std::fs::copy(src, &target).map_err(|e| format!("Copie impossible : {e}"))?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::{ModEvent, ModManager};

    /// Le mod yt-dlp fourni se charge sans erreur, déclare sa saisie et s'active avec `exec`.
    #[test]
    fn mod_yt_dlp_fourni_se_charge() {
        let d = std::env::temp_dir().join(format!("spodeeze-samples-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        ensure_dir(&d);
        // Le mod n'est pas dans le dépôt : test ignoré s'il n'est pas présent sur cette machine.
        let Ok(script) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/mods/yt-dlp/mod.rhai")) else {
            return;
        };
        std::fs::create_dir_all(d.join("yt-dlp")).unwrap();
        std::fs::write(d.join("yt-dlp/mod.rhai"), script).unwrap();
        let mut m = ModManager::new();
        // Sans accord explicite, un mod « exec » reste éteint.
        m.load_dir(&d, &|k: &str| k.starts_with("mod_enabled:yt-dlp").then(|| "1".to_string()));
        assert!(!m.rows().iter().any(|r| r.enabled));
        m.load_dir(&d, &|k: &str| k.contains(":yt-dlp").then(|| "1".to_string()).filter(|_| !k.starts_with("mod_store")));
        let row = m.rows().into_iter().find(|r| r.file == "yt-dlp").expect("mod yt-dlp présent");
        assert!(row.error.is_empty(), "{}", row.error);
        assert!(row.description.starts_with("[Lance des programmes]"));
        m.dispatch(&ModEvent::Start);
        let page = m.page_info().expect("page du mod");
        assert_eq!(page.title, "Téléchargement");
        assert_eq!(page.fields.len(), 6);
        assert!(page.fields[4].image);
        assert!(page.fields[5].folder);
        let labels: Vec<&str> = page.buttons.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, vec!["Remplir depuis le lien", "Mettre à jour yt-dlp", "Télécharger"]);
        assert!(page.buttons[2].primary && !page.buttons[0].primary && !page.buttons[1].primary);
        assert!(!page.hint.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
