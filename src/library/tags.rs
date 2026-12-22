//! Import d'une musique téléchargée : écrit titre, artiste, album et jaquette dans le fichier,
//! puis le renomme en « Artiste - Titre.ext ». Le dossier est ensuite ajouté à la bibliothèque.

use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{Accessor, Tag};
use std::path::{Path, PathBuf};

/// Informations à écrire dans le fichier. Les champs vides ne sont pas modifiés.
pub struct TrackTags<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    /// Image JPEG ou PNG à utiliser comme pochette, si elle est fournie.
    pub cover: Option<&'a Path>,
}

/// Écrit les tags dans le fichier audio (M4A/MP4, MP3, FLAC, Ogg… selon ce que lofty sait écrire).
pub fn write_tags(path: &Path, t: &TrackTags) -> Result<(), String> {
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("Lecture impossible : {e}"))?;
    let tag_type = tagged.primary_tag_type();
    if tagged.primary_tag_mut().is_none() {
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged.primary_tag_mut().ok_or("Tags indisponibles pour ce format.")?;
    if !t.title.is_empty() {
        tag.set_title(t.title.to_string());
    }
    if !t.artist.is_empty() {
        tag.set_artist(t.artist.to_string());
    }
    if !t.album.is_empty() {
        tag.set_album(t.album.to_string());
    }
    if let Some(cover) = t.cover {
        let data = std::fs::read(cover).map_err(|e| format!("Jaquette illisible : {e}"))?;
        let ext = cover.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mime = if ext == "png" { MimeType::Png } else { MimeType::Jpeg };
        tag.remove_picture_type(PictureType::CoverFront);
        tag.push_picture(Picture::unchecked(data).pic_type(PictureType::CoverFront).mime_type(mime).build());
    }
    tagged.save_to_path(path, WriteOptions::default()).map_err(|e| format!("Écriture des tags impossible : {e}"))
}

/// Nom de fichier lisible : « Artiste - Titre » (caractères interdits par Windows remplacés).
/// Sans artiste : le titre seul. Sans titre : `repli`.
pub fn nom_fichier(artist: &str, title: &str, repli: &str) -> String {
    let base = match (artist.trim(), title.trim()) {
        ("", "") => repli.trim().to_string(),
        ("", t) => t.to_string(),
        (a, "") => a.to_string(),
        (a, t) => format!("{a} - {t}"),
    };
    let clean: String = base
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches('.').chars().take(120).collect::<String>();
    if clean.is_empty() { "Sans titre".to_string() } else { clean }
}

/// Chemin libre dans `dir` : `nom.ext`, puis `nom (2).ext`, etc.
pub fn chemin_libre(dir: &Path, nom: &str, ext: &str) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{nom}.{ext}") } else { format!("{nom} ({n}).{ext}") };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

/// Vrai si `src` désigne un fichier déjà dans la bibliothèque (un mod n'a pas le droit d'y toucher).
pub fn deja_present<'a>(src: &Path, bibliotheque: impl Iterator<Item = &'a str>) -> bool {
    let nom = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let Ok(cible) = src.canonicalize() else { return false };
    let attendu = nom(&cible);
    // Seuls les fichiers de même nom sont résolus : rapide même avec une grosse bibliothèque.
    bibliotheque
        .map(Path::new)
        .filter(|p| nom(p) == attendu)
        .any(|p| p.canonicalize().map(|p| p == cible).unwrap_or(false))
}

/// Écrit les tags puis renomme le fichier dans son dossier. Retourne le nouveau chemin.
pub fn importer(src: &Path, t: &TrackTags) -> Result<PathBuf, String> {
    write_tags(src, t)?;
    let dir = src.parent().ok_or("Dossier introuvable.")?;
    let ext = src.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "m4a".into());
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let nom = nom_fichier(t.artist, t.title, &stem);
    // Déjà bien nommé : on le garde tel quel au lieu d'ajouter « (2) ».
    let dst = if dir.join(format!("{nom}.{ext}")) == src { src.to_path_buf() } else { chemin_libre(dir, &nom, &ext) };
    if dst != src {
        std::fs::rename(src, &dst).map_err(|e| format!("Renommage impossible : {e}"))?;
    }
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nom_de_fichier_propre() {
        assert_eq!(nom_fichier("Daft Punk", "One More Time", "x"), "Daft Punk - One More Time");
        assert_eq!(nom_fichier("", "Titre", "x"), "Titre");
        assert_eq!(nom_fichier("", "", "video-brute"), "video-brute");
        assert_eq!(nom_fichier("A/B", "C:D?", "x"), "A_B - C_D_");
        assert_eq!(nom_fichier("", "", ""), "Sans titre");
    }

    #[test]
    fn fichier_de_la_bibliotheque_protege() {
        let d = std::env::temp_dir().join(format!("spodeeze-present-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sous")).unwrap();
        std::fs::write(d.join("a.m4a"), b"").unwrap();
        std::fs::write(d.join("neuf.m4a"), b"").unwrap();
        let connu = d.join("a.m4a").to_string_lossy().into_owned();
        assert!(deja_present(&d.join("sous").join("..").join("a.m4a"), [connu.as_str()].into_iter()));
        assert!(!deja_present(&d.join("neuf.m4a"), [connu.as_str()].into_iter()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn chemin_libre_ajoute_un_numero() {
        let d = std::env::temp_dir().join(format!("spodeeze-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(chemin_libre(&d, "a", "m4a"), d.join("a.m4a"));
        std::fs::write(d.join("a.m4a"), b"").unwrap();
        assert_eq!(chemin_libre(&d, "a", "m4a"), d.join("a (2).m4a"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
