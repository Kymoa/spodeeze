//! En-tête d'un mod (commentaires `// clé: valeur` en tête de fichier), stockage clé/valeur d'un
//! mod et couleurs. Fonctions pures, testées.

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModMeta {
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Permission `exec` (`// permissions: exec`) : le mod peut lancer les programmes de son dossier.
    pub exec: bool,
}

/// Lit les lignes `// name: …`, `// version: …`, `// author: …`, `// description: …`,
/// `// permissions: exec` (ou nom, auteur, permissions en français) placées avant le premier code.
/// Le nom par défaut est celui du fichier ou du dossier.
pub fn parse_header(src: &str, file: &str) -> ModMeta {
    let mut meta = ModMeta::default();
    for line in src.lines().take(16) {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let Some(rest) = l.strip_prefix("//") else { break };
        if let Some((key, value)) = rest.split_once(':') {
            let value = value.trim().to_string();
            match key.trim().to_lowercase().as_str() {
                "name" | "nom" => meta.name = value,
                "version" => meta.version = value,
                "author" | "auteur" => meta.author = value,
                "description" => meta.description = value,
                "permissions" | "permission" | "autorisations" => {
                    meta.exec = value.split(',').any(|p| p.trim().eq_ignore_ascii_case("exec"));
                }
                _ => {}
            }
        }
    }
    if meta.name.is_empty() {
        meta.name = file.trim_end_matches(".rhai").to_string();
    }
    meta
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Sérialise le stockage d'un mod (une ligne `clé<TAB>valeur` par entrée, triées).
pub fn encode_store(map: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    keys.iter().map(|k| format!("{}\t{}", escape(k), escape(&map[*k]))).collect::<Vec<_>>().join("\n")
}

pub fn decode_store(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(k, v)| (unescape(k), unescape(v)))
        .collect()
}

/// `#f97316`, `f97316` -> (249, 115, 22).
pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((v(0)?, v(2)?, v(4)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_tete_lue_et_nom_par_defaut() {
        let src = "// name: Mon mod\n// version: 1.2\n// Auteur: Moi\n// description: Fait un truc\n\nfn on_start() {}";
        let m = parse_header(src, "x.rhai");
        assert_eq!(m.name, "Mon mod");
        assert_eq!(m.version, "1.2");
        assert_eq!(m.author, "Moi");
        assert_eq!(m.description, "Fait un truc");
        assert_eq!(parse_header("fn a() {}", "sans-entete.rhai").name, "sans-entete");
    }

    #[test]
    fn stockage_aller_retour_avec_caracteres_speciaux() {
        let mut m = HashMap::new();
        m.insert("compteur".to_string(), "42".to_string());
        m.insert("note".to_string(), "ligne1\nligne2\ttab\\fin".to_string());
        assert_eq!(decode_store(&encode_store(&m)), m);
        assert!(decode_store("").is_empty());
    }

    #[test]
    fn couleurs_hexadecimales() {
        assert_eq!(parse_hex_color("#f97316"), Some((249, 115, 22)));
        assert_eq!(parse_hex_color("FFFFFF"), Some((255, 255, 255)));
        assert_eq!(parse_hex_color("#fff"), None);
        assert_eq!(parse_hex_color("zzzzzz"), None);
    }
}
