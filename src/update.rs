//! Mise à jour de l'application depuis les versions publiées sur GitHub.
//! Utilise `curl.exe`, fourni avec Windows. Rien n'est envoyé : seuls les fichiers publics sont lus.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const RELEASES: &str = "https://github.com/wofime/spodeeze/releases";

/// Programme à relancer à la fermeture, une fois la mise à jour installée.
static RESTART: OnceLock<PathBuf> = OnceLock::new();

fn curl(args: &[&str]) -> Result<String, String> {
    let system = std::env::var("SystemRoot").map(|r| format!("{r}\\System32\\curl.exe")).unwrap_or_else(|_| "curl".into());
    let mut cmd = Command::new(system);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("curl introuvable : {e}"))?;
    if !out.status.success() {
        return Err("Connexion impossible à GitHub. Vérifiez Internet.".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// « v1.2.3 » ou « 1.2.3 » en nombres comparables.
fn parse(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(r)
}

fn newer(remote: &str, local: &str) -> bool {
    matches!((parse(remote), parse(local)), (Some(r), Some(l)) if r > l)
}

/// Étiquette de la dernière version publiée (l'adresse « latest » redirige vers elle).
fn latest_tag() -> Result<String, String> {
    let url = curl(&["-sSIL", "--max-time", "30", "-o", "NUL", "-w", "%{url_effective}", &format!("{RELEASES}/latest")])?;
    url.rsplit_once("/tag/").map(|(_, t)| t.to_string()).ok_or_else(|| "Aucune version publiée.".into())
}

/// Remplace `exe` par la version `tag`. Windows permet de renommer un programme en cours, pas de l'écraser.
fn install(exe: &Path, tag: &str) -> Result<(), String> {
    let new = exe.with_extension("exe.new");
    let old = exe.with_extension("exe.old");
    let result = (|| {
        let url = format!("{RELEASES}/download/{tag}/Spodeeze.exe");
        curl(&["-fsSL", "--max-time", "600", "-o", &new.to_string_lossy(), &url])
            .map_err(|_| "Téléchargement impossible (connexion, ou dossier protégé en écriture).".to_string())?;
        let data = std::fs::read(&new).map_err(|e| format!("Lecture impossible : {e}"))?;
        if data.len() < 1_000_000 || !data.starts_with(b"MZ") {
            return Err("Le fichier téléchargé est incomplet.".to_string());
        }
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).map_err(|_| "Remplacement impossible : fermez les autres fenêtres de Spodeeze.".to_string())?;
        std::fs::rename(&new, exe).map_err(|e| {
            let _ = std::fs::rename(&old, exe);
            format!("Remplacement impossible : {e}")
        })
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

/// Cherche une version plus récente et l'installe. `Ok(None)` : déjà à jour.
pub fn run() -> Result<Option<String>, String> {
    let tag = latest_tag()?;
    if !newer(&tag, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let exe = std::env::current_exe().map_err(|e| format!("Programme introuvable : {e}"))?;
    install(&exe, &tag)?;
    let _ = RESTART.set(exe);
    Ok(Some(tag))
}

/// Au démarrage : supprime l'ancien programme (il peut mettre un instant à se fermer).
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.exists() {
            std::thread::spawn(move || {
                for _ in 0..10 {
                    if std::fs::remove_file(&old).is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            });
        }
    }
}

/// Après la fermeture de la fenêtre : lance la nouvelle version si une mise à jour vient d'être faite.
pub fn restart_if_updated() {
    if let Some(exe) = RESTART.get() {
        let _ = Command::new(exe).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparaison_des_versions() {
        assert!(newer("v0.16.0", "0.15.0"));
        assert!(newer("v0.100.0", "0.99.9"));
        assert!(!newer("v0.16.0", "0.16.0"));
        assert!(!newer("v0.15.0", "0.16.0"));
        assert!(!newer("latest", "0.16.0"));
    }

    /// Essai réel (réseau) sur un faux programme : `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn telecharge_et_remplace() {
        let d = std::env::temp_dir().join(format!("spodeeze-maj-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("Spodeeze.exe");
        std::fs::write(&exe, b"ancien").unwrap();
        install(&exe, &latest_tag().unwrap()).unwrap();
        assert!(std::fs::read(&exe).unwrap().starts_with(b"MZ"));
        assert_eq!(std::fs::read(exe.with_extension("exe.old")).unwrap(), b"ancien");
        assert!(!exe.with_extension("exe.new").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
