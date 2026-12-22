//! Paroles synchronisées : lecture des fichiers `.lrc` locaux.
//! Aucune parole n'est jamais inventée : sans fichier, l'interface le dit simplement.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct LrcLine {
    pub time_ms: i64,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Lyrics {
    lines: Vec<LrcLine>,
}

/// `mm:ss`, `mm:ss.x`, `mm:ss.xx` ou `mm:ss.xxx` -> millisecondes.
fn parse_time(tag: &str) -> Option<i64> {
    let (min, rest) = tag.split_once(':')?;
    let (sec, frac) = match rest.split_once(['.', ',']) {
        Some((s, f)) => (s, f),
        None => (rest, ""),
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(min) || !all_digits(sec) || !(frac.is_empty() || all_digits(frac)) {
        return None;
    }
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        // « 5 » = 500 ms, « 50 » = 500 ms, « 345 » = 345 ms.
        format!("{:0<3}", &frac[..frac.len().min(3)]).parse().ok()?
    };
    Some(min.parse::<i64>().ok()? * 60_000 + sec.parse::<i64>().ok()? * 1000 + ms)
}

pub fn parse(text: &str) -> Lyrics {
    let mut lines = Vec::new();
    let mut offset_ms: i64 = 0;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let tag = &stripped[..end];
            if let Some(t) = parse_time(tag) {
                times.push(t);
            } else if let Some(v) = tag.strip_prefix("offset:") {
                offset_ms = v.trim().parse().unwrap_or(0);
            }
            rest = stripped[end + 1..].trim_start();
        }
        for t in times {
            lines.push(LrcLine { time_ms: t, text: rest.trim().to_string() });
        }
    }
    // Convention LRC : un offset positif fait apparaître les paroles plus tôt.
    for l in &mut lines {
        l.time_ms = (l.time_ms - offset_ms).max(0);
    }
    lines.sort_by_key(|l| l.time_ms); // tri stable
    Lyrics { lines }
}

impl Lyrics {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Index de la ligne en cours à `pos_ms` (`None` avant la première ligne).
    pub fn current_index(&self, pos_ms: i64) -> Option<usize> {
        self.lines.partition_point(|l| l.time_ms <= pos_ms).checked_sub(1)
    }

    /// Fenêtre de `2 * radius + 1` lignes centrée sur la ligne en cours (cases vides hors
    /// limites) ; le booléen indique la ligne en cours.
    pub fn window(&self, idx: Option<usize>, radius: usize) -> Vec<(String, bool)> {
        let center = idx.map(|i| i as i64).unwrap_or(-1);
        (-(radius as i64)..=radius as i64)
            .map(|k| {
                let i = center + k;
                let text = usize::try_from(i)
                    .ok()
                    .and_then(|i| self.lines.get(i))
                    .map(|l| l.text.clone())
                    .unwrap_or_default();
                (text, k == 0 && idx.is_some())
            })
            .collect()
    }
}

/// Fichier `.lrc` portant le même nom que le morceau, dans le même dossier.
pub fn find_sibling(audio: &Path) -> Option<PathBuf> {
    ["lrc", "LRC"]
        .iter()
        .map(|ext| audio.with_extension(ext))
        .find(|p| p.is_file())
}

pub fn load(path: &Path) -> Result<Lyrics, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("Lecture impossible de {} : {e}", path.display()))?;
    Ok(parse(&decode(bytes)))
}

/// UTF-8, sinon l'ancien encodage Windows d'Europe de l'Ouest (les accents restent lisibles).
fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_d_un_fichier_non_utf8() {
        assert_eq!(decode(vec![b'd', 0xE9, b'j', 0xE0]), "déjà");
        assert_eq!(decode("déjà".as_bytes().to_vec()), "déjà");
    }

    #[test]
    fn temps_valides_et_invalides() {
        assert_eq!(parse_time("01:02.50"), Some(62_500));
        assert_eq!(parse_time("00:05.5"), Some(5_500));
        assert_eq!(parse_time("00:05.123"), Some(5_123));
        assert_eq!(parse_time("03:10"), Some(190_000));
        assert_eq!(parse_time("ar:Artiste"), None);
        assert_eq!(parse_time("aa:bb"), None);
    }

    #[test]
    fn lignes_simples_et_metadonnees_ignorees() {
        let l = parse("[ar:Quelqu'un]\n[ti:Titre]\n[00:10.00]Bonjour\n[00:20.00]Au revoir\n");
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0], LrcLine { time_ms: 10_000, text: "Bonjour".into() });
    }

    #[test]
    fn plusieurs_horodatages_sur_une_ligne_et_tri() {
        let l = parse("[00:30.00][00:10.00]Refrain\n[00:20.00]Couplet");
        let temps: Vec<i64> = l.lines.iter().map(|x| x.time_ms).collect();
        assert_eq!(temps, vec![10_000, 20_000, 30_000]);
        assert_eq!(l.lines[2].text, "Refrain");
    }

    #[test]
    fn offset_positif_avance_les_paroles() {
        let l = parse("[offset:500]\n[00:10.00]Ligne");
        assert_eq!(l.lines[0].time_ms, 9_500);
    }

    #[test]
    fn ligne_courante() {
        let l = parse("[00:10.00]A\n[00:20.00]B");
        assert_eq!(l.current_index(5_000), None);
        assert_eq!(l.current_index(10_000), Some(0));
        assert_eq!(l.current_index(19_999), Some(0));
        assert_eq!(l.current_index(60_000), Some(1));
    }

    #[test]
    fn fenetre_centree_avec_cases_vides() {
        let l = parse("[00:01.00]A\n[00:02.00]B\n[00:03.00]C");
        let w = l.window(Some(0), 2);
        assert_eq!(w.len(), 5);
        assert_eq!(w[2], ("A".to_string(), true));
        assert_eq!(w[3].0, "B");
        assert_eq!(w[0].0, "");
        // Avant la première ligne : rien n'est « en cours », la première ligne arrive en dessous.
        let w = l.window(None, 2);
        assert!(w.iter().all(|(_, cur)| !cur));
        assert_eq!(w[3].0, "A");
    }

    #[test]
    fn bom_et_texte_vide() {
        let l = parse("\u{feff}[00:01.00]Premier");
        assert_eq!(l.lines.len(), 1);
        assert!(parse("pas de paroles ici").is_empty());
    }
}
