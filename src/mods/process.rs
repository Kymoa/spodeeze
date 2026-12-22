//! Programmes embarqués dans un mod (ex. `yt-dlp.exe`) : lancement en arrière-plan, sans shell,
//! sans fenêtre. Le résultat revient au thread UI par un canal (`ProcMsg`), lu par `ModManager::poll`.
//! Deux modes : « résultat final » (tout le texte à la fin) et « direct » (une ligne à la fois,
//! utile pour suivre une progression).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Durée maximale d'un programme lancé par un mod (téléchargements longs compris).
const PROCESS_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Taille maximale du texte rendu à un mod (la limite Rhai est de 10 000 caractères).
const MAX_OUTPUT_CHARS: usize = 6_000;
const MAX_STDERR_CHARS: usize = 1_500;
const MAX_LINE_CHARS: usize = 600;
pub const MAX_PROCESS_ARGS: usize = 64;

/// Message d'un programme lancé par un mod, envoyé au thread UI.
pub enum ProcMsg {
    /// Une ligne de sortie (stdout ou stderr), en mode direct.
    Line { mod_id: String, function: String, line: String },
    /// Fin du programme : code de sortie et texte (vide en mode direct).
    Done { mod_id: String, function: String, code: i64, output: String },
}

/// Programmes en cours, pour les arrêter à la fermeture de l'application.
static RUNNING: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Mods qui ont un programme « en direct » (ex. un téléchargement) en cours.
static BUSY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Réserve le mod. `false` s'il a déjà un programme en direct.
fn reserve(mod_id: &str) -> bool {
    let Ok(mut busy) = BUSY.lock() else { return true };
    let free = !busy.iter().any(|m| m == mod_id);
    if free {
        busy.push(mod_id.to_string());
    }
    free
}

fn release(mod_id: &str) {
    if let Ok(mut busy) = BUSY.lock() {
        busy.retain(|m| m != mod_id);
    }
}

fn track(pid: u32, on: bool) {
    if let Ok(mut v) = RUNNING.lock() {
        v.retain(|p| *p != pid);
        if on {
            v.push(pid);
        }
    }
}

/// Arrête un programme et ceux qu'il a lancés lui-même (ex. ffmpeg lancé par yt-dlp).
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    let _ = pid;
}

/// Arrête les programmes des mods encore en cours.
pub fn kill_all() {
    let pids = RUNNING.lock().map(|v| v.clone()).unwrap_or_default();
    pids.into_iter().for_each(kill_tree);
}

/// Tronque un texte à `max` caractères (sans couper un caractère UTF-8).
pub fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Chemin du programme `exe` s'il s'agit d'un simple fichier directement dans `root`
/// (pas de `..`, pas de chemin absolu) et que la liste d'arguments n'est pas trop longue.
pub fn resolve(root: &Path, exe: &str, nargs: usize) -> Option<PathBuf> {
    let plain_name = Path::new(exe).components().count() == 1 && !exe.is_empty();
    let path = root.join(exe);
    let inside = match (path.canonicalize(), root.canonicalize()) {
        (Ok(p), Ok(r)) => p.starts_with(&r) && p.is_file(),
        _ => false,
    };
    (plain_name && inside && nargs <= MAX_PROCESS_ARGS).then_some(path)
}

/// Lit un flux en entier (mode « résultat final »).
fn read_all<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut r) = pipe {
            let _ = r.read_to_end(&mut v);
        }
        v
    })
}

/// Lit un flux ligne par ligne et envoie chaque ligne (mode direct). Les retours chariot
/// (`\r`, barres de progression) comptent comme des fins de ligne.
fn read_lines<R: Read + Send + 'static>(
    pipe: Option<R>,
    tx: Sender<ProcMsg>,
    mod_id: String,
    function: String,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        if let Some(r) = pipe {
            let mut reader = BufReader::new(r);
            let mut buf = Vec::new();
            while reader.read_until(b'\n', &mut buf).map(|n| n > 0).unwrap_or(false) {
                for part in buf.split(|b| *b == b'\n' || *b == b'\r') {
                    let line = String::from_utf8_lossy(part).trim().to_string();
                    if !line.is_empty() {
                        let msg = ProcMsg::Line {
                            mod_id: mod_id.clone(),
                            function: function.clone(),
                            line: truncate(&line, MAX_LINE_CHARS),
                        };
                        if tx.send(msg).is_err() {
                            return Vec::new();
                        }
                    }
                }
                buf.clear();
            }
        }
        Vec::new()
    })
}

/// Lance `path` en arrière-plan. `line_fn` = Some : mode direct (chaque ligne est envoyée au mod
/// pendant l'exécution). Dans tous les cas, `ProcMsg::Done` est envoyé à la fin.
pub fn spawn(
    path: PathBuf,
    root: PathBuf,
    args: Vec<String>,
    mod_id: String,
    done_fn: String,
    line_fn: Option<String>,
    tx: Sender<ProcMsg>,
) -> bool {
    let live = line_fn.is_some();
    if live && !reserve(&mod_id) {
        return false;
    }
    std::thread::spawn(move || {
        let mut cmd = Command::new(&path);
        cmd.args(&args).current_dir(&root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW : pas de fenêtre console
        }
        let (code, output) = match cmd.spawn() {
            Err(e) => (-1, format!("Lancement impossible : {e}")),
            Ok(mut child) => {
                let (out_pipe, err_pipe) = (child.stdout.take(), child.stderr.take());
                // Lecture des deux sorties en parallèle, sinon le programme peut se bloquer.
                let (t_out, t_err) = match &line_fn {
                    Some(f) => (
                        read_lines(out_pipe, tx.clone(), mod_id.clone(), f.clone()),
                        read_lines(err_pipe, tx.clone(), mod_id.clone(), f.clone()),
                    ),
                    None => (read_all(out_pipe), read_all(err_pipe)),
                };
                track(child.id(), true);
                let start = Instant::now();
                let mut timed_out = false;
                let code = loop {
                    match child.try_wait() {
                        Ok(Some(st)) => break st.code().unwrap_or(-1) as i64,
                        Ok(None) if start.elapsed() > PROCESS_TIMEOUT => {
                            kill_tree(child.id());
                            let _ = child.kill();
                            let _ = child.wait();
                            timed_out = true;
                            break -2;
                        }
                        Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                        Err(_) => break -1,
                    }
                };
                track(child.id(), false);
                let stdout = t_out.join().unwrap_or_default();
                let stderr = t_err.join().unwrap_or_default();
                if timed_out {
                    (code, "Délai dépassé : programme arrêté.".to_string())
                } else {
                    let mut text = truncate(&String::from_utf8_lossy(&stdout), MAX_OUTPUT_CHARS);
                    let err_text = String::from_utf8_lossy(&stderr);
                    if !err_text.trim().is_empty() {
                        text.push_str("\n--- stderr ---\n");
                        text.push_str(&truncate(err_text.trim(), MAX_STDERR_CHARS));
                    }
                    (code, text)
                }
            }
        };
        if live {
            release(&mod_id);
        }
        let _ = tx.send(ProcMsg::Done { mod_id, function: done_fn, code, output });
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chemin_hors_du_dossier_refuse() {
        let d = std::env::temp_dir().join(format!("spodeeze-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("ok.exe"), b"").unwrap();
        assert!(resolve(&d, "ok.exe", 0).is_some());
        assert!(resolve(&d, "../ok.exe", 0).is_none());
        assert!(resolve(&d, "./ok.exe", 0).is_none());
        assert!(resolve(&d, "absent.exe", 0).is_none());
        assert!(resolve(&d, "ok.exe", MAX_PROCESS_ARGS + 1).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Les fins de ligne (LF, CRLF et CR seul, comme les barres de progression) séparent les lignes.
    #[test]
    fn lecture_en_direct_decoupe_les_lignes() {
        let (tx, rx) = std::sync::mpsc::channel();
        let data = std::io::Cursor::new(b"un\r\ndeux\rtrois\n\nquatre".to_vec());
        read_lines(Some(data), tx, "m".into(), "f".into()).join().unwrap();
        let lignes: Vec<String> = rx
            .try_iter()
            .filter_map(|m| if let ProcMsg::Line { line, .. } = m { Some(line) } else { None })
            .collect();
        assert_eq!(lignes, vec!["un", "deux", "trois", "quatre"]);
    }

    #[test]
    fn troncature_respecte_les_caracteres() {
        assert_eq!(truncate("éàü", 2), "éà");
    }
}
