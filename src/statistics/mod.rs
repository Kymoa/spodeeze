//! Règles des statistiques d'écoute (les requêtes sont dans `database`).

/// Une écoute compte après 30 secondes réellement écoutées (ou la moitié du morceau
/// s'il dure moins d'une minute). Les secondes comptées excluent les sauts dans le morceau.
pub fn counts_as_listen(listened_secs: u64, duration_secs: u64) -> bool {
    let threshold = if duration_secs == 0 { 30 } else { 30.min(duration_secs / 2).max(1) };
    listened_secs >= threshold
}

/// `45 s`, `12 min` ou `3 h 07 min`.
pub fn format_listening_time(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs} s")
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else {
        format!("{} h {:02} min", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seuil_d_ecoute() {
        assert!(!counts_as_listen(29, 200));
        assert!(counts_as_listen(30, 200));
        assert!(counts_as_listen(10, 20)); // morceau court : la moitié suffit
        assert!(!counts_as_listen(5, 20));
        assert!(counts_as_listen(30, 0)); // durée inconnue
    }

    #[test]
    fn formats_de_duree() {
        assert_eq!(format_listening_time(0), "0 s");
        assert_eq!(format_listening_time(59), "59 s");
        assert_eq!(format_listening_time(125), "2 min");
        assert_eq!(format_listening_time(3 * 3600 + 7 * 60 + 5), "3 h 07 min");
        assert_eq!(format_listening_time(-5), "0 s");
    }
}
