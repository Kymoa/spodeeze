//! Paquets de mods `.spmod` : un seul fichier (une archive ZIP) qui contient `mod.rhai` et, si
//! besoin, les programmes du mod (ex. `yt-dlp.exe`). Déposé dans le dossier des mods ou choisi
//! dans « Installer un mod… », il est décompressé tout seul dans un dossier du même nom.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Extension des paquets.
pub const EXT: &str = "spmod";
const MARKER: &str = ".spmod-installe";
const MAX_ENTRIES: usize = 2000;
const MAX_TOTAL: u64 = 600 * 1024 * 1024;

pub fn is_package(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case(EXT)).unwrap_or(false)
}

/// Décompresse un paquet dans `<dossier des mods>/<nom du paquet>/` et renvoie l'identifiant du mod
/// (le nom du dossier). Refuse les chemins qui sortent du dossier et les archives démesurées.
pub fn extract(pkg: &Path, mods_dir: &Path) -> Result<String, String> {
    let id = pkg
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty() && !s.starts_with('.'))
        .ok_or("Nom de paquet invalide.")?;
    let file = File::open(pkg).map_err(|e| format!("Lecture impossible : {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "Paquet invalide (ce n'est pas une archive).".to_string())?;
    if zip.len() > MAX_ENTRIES {
        return Err("Paquet trop volumineux (trop de fichiers).".into());
    }
    // Liste des fichiers avec un chemin relatif sûr.
    let mut entries: Vec<(usize, PathBuf)> = Vec::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|e| format!("Paquet illisible : {e}"))?;
        if f.is_dir() {
            continue;
        }
        let rel = f.enclosed_name().ok_or("Paquet refusé : chemin de fichier dangereux.")?;
        total = total.saturating_add(f.size());
        entries.push((i, rel));
    }
    if total > MAX_TOTAL {
        return Err("Paquet trop volumineux (600 Mo maximum).".into());
    }
    // `mod.rhai` à la racine, ou dans l'unique dossier qui contient tout.
    let at_root = entries.iter().any(|(_, p)| p == Path::new("mod.rhai"));
    let strip: Option<PathBuf> = if at_root {
        None
    } else {
        let first = entries.iter().find(|(_, p)| p.ends_with("mod.rhai")).and_then(|(_, p)| p.components().next());
        match first {
            Some(c) if entries.iter().all(|(_, p)| p.components().next() == Some(c)) => {
                Some(PathBuf::from(c.as_os_str()))
            }
            _ => return Err("Ce paquet ne contient pas de mod.rhai.".into()),
        }
    };
    let target = mods_dir.join(&id);
    std::fs::create_dir_all(&target).map_err(|e| format!("Dossier des mods inaccessible : {e}"))?;
    let mut left = MAX_TOTAL;
    for (i, rel) in entries {
        let rel = match &strip {
            Some(s) => rel.strip_prefix(s).map(Path::to_path_buf).unwrap_or(rel),
            None => rel,
        };
        let dest = target.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Écriture impossible : {e}"))?;
        }
        let f = zip.by_index(i).map_err(|e| format!("Paquet illisible : {e}"))?;
        let mut out = File::create(&dest).map_err(|e| format!("Écriture impossible : {e}"))?;
        // Limite aussi la taille réellement décompressée (une archive peut mentir sur sa taille).
        let written =
            io::copy(&mut f.take(left + 1), &mut out).map_err(|e| format!("Décompression impossible : {e}"))?;
        left = left.checked_sub(written).ok_or("Paquet trop volumineux (600 Mo maximum).")?;
    }
    // Le marqueur est recréé (et pas seulement réécrit) pour que sa date soit bien celle de cette
    // installation : sinon un fichier vide déjà présent garde sa date et le paquet serait
    // décompressé de nouveau à chaque lancement, écrasant les mises à jour du mod.
    let marker = target.join(MARKER);
    let _ = std::fs::remove_file(&marker);
    let _ = std::fs::write(&marker, b"");
    Ok(id)
}

/// Fabrique un paquet `.spmod` à partir d'un dossier de mod (qui contient `mod.rhai`) ou d'un
/// simple fichier `.rhai` (qui devient le `mod.rhai` du paquet).
pub fn pack(src: &Path, dest: &Path) -> Result<(), String> {
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    if src.is_file() {
        let ok = src.extension().map(|e| e.eq_ignore_ascii_case("rhai")).unwrap_or(false);
        if !ok {
            return Err("Choisissez un dossier de mod ou un fichier .rhai.".into());
        }
        files.push((src.to_path_buf(), "mod.rhai".to_string()));
    } else {
        if !src.join("mod.rhai").is_file() {
            return Err("Ce dossier ne contient pas de mod.rhai.".into());
        }
        collect(src, src, &mut files)?;
    }
    if files.len() > MAX_ENTRIES {
        return Err("Trop de fichiers dans ce mod.".into());
    }
    let out = File::create(dest).map_err(|e| format!("Création du paquet impossible : {e}"))?;
    let mut zip = zip::ZipWriter::new(out);
    let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (path, name) in files {
        zip.start_file(name, opt).map_err(|e| format!("Écriture du paquet impossible : {e}"))?;
        let mut f = File::open(&path).map_err(|e| format!("Lecture impossible : {e}"))?;
        io::copy(&mut f, &mut zip).map_err(|e| format!("Écriture du paquet impossible : {e}"))?;
    }
    zip.finish().map_err(|e| format!("Écriture du paquet impossible : {e}"))?;
    Ok(())
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("Lecture impossible : {e}"))?;
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out)?;
        } else if path.file_name().map(|n| n != MARKER).unwrap_or(false) && !is_package(&path) {
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            out.push((path.clone(), rel.to_string_lossy().replace('\\', "/")));
        }
    }
    Ok(())
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Décompresse les paquets du dossier des mods qui ne le sont pas encore (ou qui ont été remplacés
/// par une version plus récente). Renvoie les identifiants des mods fraîchement installés et les
/// messages des paquets refusés.
pub fn unpack_new(mods_dir: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(rd) = std::fs::read_dir(mods_dir) else { return Default::default() };
    let (mut done, mut errors) = (Vec::new(), Vec::new());
    for p in rd.filter_map(|e| e.ok()).map(|e| e.path()) {
        if !p.is_file() || !is_package(&p) {
            continue;
        }
        let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let marker = mods_dir.join(&stem).join(MARKER);
        let up_to_date = match (modified(&marker), modified(&p)) {
            (Some(m), Some(z)) => m >= z,
            _ => false,
        };
        if !up_to_date {
            match extract(&p, mods_dir) {
                Ok(id) => done.push(id),
                Err(e) => errors.push(format!("{stem}.{EXT} : {e}")),
            }
        }
    }
    (done, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        for (n, c) in files {
            w.start_file(*n, opt).unwrap();
            w.write_all(c).unwrap();
        }
        w.finish().unwrap();
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spodeeze-pkg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn paquet_decompresse_dans_un_dossier_et_se_charge() {
        let d = tmp("ok");
        make_zip(&d.join("telechargeur.spmod"), &[("mod.rhai", b"// name: T\nfn on_start() {}"), ("bin/outil.exe", b"MZ")]);
        assert_eq!(unpack_new(&d).0, vec!["telechargeur".to_string()]);
        assert!(d.join("telechargeur/mod.rhai").is_file());
        assert!(d.join("telechargeur/bin/outil.exe").is_file());
        // Déjà installé : rien à refaire.
        assert!(unpack_new(&d).0.is_empty());
        std::fs::write(d.join("casse.spmod"), b"rien").unwrap();
        assert_eq!(unpack_new(&d).1.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn paquet_deja_installe_n_est_pas_redecompresse_apres_remplacement() {
        let d = tmp("remplace");
        make_zip(&d.join("m.spmod"), &[("mod.rhai", b"v1")]);
        assert_eq!(unpack_new(&d).0, vec!["m".to_string()]);
        // Le paquet est remplacé par une version plus récente : une seule nouvelle installation.
        std::thread::sleep(std::time::Duration::from_millis(50));
        make_zip(&d.join("m.spmod"), &[("mod.rhai", b"v2")]);
        assert_eq!(unpack_new(&d).0, vec!["m".to_string()]);
        assert_eq!(std::fs::read_to_string(d.join("m/mod.rhai")).unwrap(), "v2");
        // Le mod mis à jour sur place n'est plus écrasé aux lancements suivants.
        std::fs::write(d.join("m/mod.rhai"), "v3").unwrap();
        assert!(unpack_new(&d).0.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("m/mod.rhai")).unwrap(), "v3");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empaqueter_puis_reinstaller_donne_le_meme_mod() {
        let d = tmp("pack");
        let src = d.join("source");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(src.join("mod.rhai"), "fn on_start() {}").unwrap();
        std::fs::write(src.join("bin").join("outil.exe"), b"MZ").unwrap();
        std::fs::write(src.join(MARKER), b"").unwrap();
        let pkg = d.join("mon-mod.spmod");
        pack(&src, &pkg).unwrap();
        let dest = d.join("mods");
        std::fs::create_dir_all(&dest).unwrap();
        assert_eq!(extract(&pkg, &dest).unwrap(), "mon-mod");
        assert!(dest.join("mon-mod/bin/outil.exe").is_file());
        assert_eq!(std::fs::read_to_string(dest.join("mon-mod/mod.rhai")).unwrap(), "fn on_start() {}");
        // Un fichier .rhai seul devient le mod.rhai du paquet.
        std::fs::write(d.join("seul.rhai"), "fn on_start() {}").unwrap();
        pack(&d.join("seul.rhai"), &d.join("seul.spmod")).unwrap();
        assert_eq!(extract(&d.join("seul.spmod"), &dest).unwrap(), "seul");
        assert!(pack(&d, &d.join("x.spmod")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dossier_unique_dans_le_paquet_est_accepte() {
        let d = tmp("dossier");
        make_zip(&d.join("x.spmod"), &[("mon-mod/mod.rhai", b"fn on_start() {}"), ("mon-mod/a.txt", b"a")]);
        assert_eq!(extract(&d.join("x.spmod"), &d).unwrap(), "x");
        assert!(d.join("x/mod.rhai").is_file() && d.join("x/a.txt").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn paquet_sans_mod_ou_dangereux_refuse() {
        let d = tmp("ko");
        make_zip(&d.join("vide.spmod"), &[("lisez.txt", b"x")]);
        assert!(extract(&d.join("vide.spmod"), &d).is_err());
        make_zip(&d.join("evil.spmod"), &[("../evil.txt", b"x"), ("mod.rhai", b"")]);
        assert!(extract(&d.join("evil.spmod"), &d).is_err());
        assert!(!d.parent().unwrap().join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
