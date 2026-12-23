//! Palettes d'accent. Source unique de vérité : l'UI les reçoit via le global `Theme`.

pub struct Palette {
    pub name: &'static str,
    pub rgb: (u8, u8, u8),
}

pub const PALETTES: [Palette; 8] = [
    Palette { name: "Violet", rgb: (139, 92, 246) },
    Palette { name: "Émeraude", rgb: (16, 185, 129) },
    Palette { name: "Corail", rgb: (251, 113, 133) },
    Palette { name: "Cyan", rgb: (34, 211, 238) },
    Palette { name: "Ambre", rgb: (245, 158, 11) },
    Palette { name: "Rose", rgb: (236, 72, 153) },
    Palette { name: "Bleu", rgb: (59, 130, 246) },
    Palette { name: "Citron", rgb: (132, 204, 22) },
];

pub const DEFAULT_PALETTE: usize = 0;

/// Convertit un index venant de l'UI en index valide (retombe sur la palette par défaut).
pub fn sanitize_index(index: i32) -> usize {
    usize::try_from(index)
        .ok()
        .filter(|i| *i < PALETTES.len())
        .unwrap_or(DEFAULT_PALETTE)
}

/// Lit « #rrggbb », « rrggbb » ou « #rgb ».
pub fn parse_hex(text: &str) -> Option<(u8, u8, u8)> {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    if !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match t.len() {
        3 => t.chars().flat_map(|c| [c, c]).collect(),
        6 => t.to_string(),
        _ => return None,
    };
    let v = u32::from_str_radix(&full, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn to_hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Garde une couleur libre lisible : ni trop sombre sur le fond noir, ni trop claire sous le
/// texte blanc des boutons principaux. Les couleurs déjà correctes ne changent pas.
pub fn readable((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    const MIN_PEAK: f32 = 115.0;
    const MAX_LUMA: f32 = 190.0;
    let mut c = [f32::from(r), f32::from(g), f32::from(b)];
    let peak = c[0].max(c[1]).max(c[2]);
    if peak < MIN_PEAK {
        if peak <= 0.0 {
            c = [MIN_PEAK; 3];
        } else {
            c = c.map(|x| x * MIN_PEAK / peak);
        }
    }
    let luma = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    if luma > MAX_LUMA {
        c = c.map(|x| x * MAX_LUMA / luma);
    }
    let [r, g, b] = c.map(|x| x.round().clamp(0.0, 255.0) as u8);
    (r, g, b)
}

/// Couleur d'ambiance d'une pochette : la teinte la plus présente, ramenée à une clarté moyenne
/// pour rester discrète derrière du texte blanc. `None` si l'image est presque grise.
pub fn ambient(pixels: impl Iterator<Item = (u8, u8, u8)>) -> Option<(u8, u8, u8)> {
    const HUES: usize = 24;
    let mut sums = [[0f32; 4]; HUES];
    let mut count = 0f32;
    for (r, g, b) in pixels {
        count += 1.0;
        let c = [r, g, b].map(|x| f32::from(x) / 255.0);
        let max = c[0].max(c[1]).max(c[2]);
        let delta = max - c[0].min(c[1]).min(c[2]);
        if delta < 0.08 {
            continue;
        }
        let sector = if max == c[0] {
            ((c[1] - c[2]) / delta).rem_euclid(6.0)
        } else if max == c[1] {
            (c[2] - c[0]) / delta + 2.0
        } else {
            (c[0] - c[1]) / delta + 4.0
        };
        let s = &mut sums[(sector / 6.0 * HUES as f32) as usize % HUES];
        for i in 0..3 {
            s[i] += c[i] * delta;
        }
        s[3] += delta;
    }
    // Une teinte à cheval sur deux cases compte autant qu'une teinte bien rangée.
    let weight = |i: usize| sums[i][3] + 0.5 * (sums[(i + 1) % HUES][3] + sums[(i + HUES - 1) % HUES][3]);
    let best = (0..HUES).max_by(|&a, &b| weight(a).total_cmp(&weight(b)))?;
    let [r, g, b, w] = sums[best];
    if w <= 0.0 || weight(best) / count < 0.015 {
        return None;
    }
    let c = [r / w, g / w, b / w];
    let luma = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    let [r, g, b] = c.map(|x| (x * 0.36 / luma.max(0.05) * 255.0).round().clamp(0.0, 215.0) as u8);
    Some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiance_suit_la_teinte_dominante() {
        let sea = std::iter::repeat_n((20, 60, 140), 90).chain(std::iter::repeat_n((250, 40, 30), 10));
        let (r, g, b) = ambient(sea).unwrap();
        assert!(b > g && g > r, "{r} {g} {b}");
        // Images grises, noires ou vides : pas de teinte inventée.
        assert_eq!(ambient(std::iter::repeat_n((90, 90, 92), 50)), None);
        assert_eq!(ambient(std::iter::repeat_n((0, 0, 0), 50)), None);
        assert_eq!(ambient(std::iter::empty()), None);
    }

    #[test]
    fn index_valide_conserve() {
        assert_eq!(sanitize_index(2), 2);
    }

    #[test]
    fn index_invalide_retombe_sur_defaut() {
        assert_eq!(sanitize_index(-1), DEFAULT_PALETTE);
        assert_eq!(sanitize_index(99), DEFAULT_PALETTE);
    }

    #[test]
    fn code_hex_lu_ou_refuse() {
        assert_eq!(parse_hex(" #Ff8800 "), Some((255, 136, 0)));
        assert_eq!(parse_hex("f80"), Some((255, 136, 0)));
        assert_eq!(to_hex((255, 136, 0)), "#ff8800");
        for bad in ["", "#12", "#12345", "rouge", "#gg0000", "#ééé", "+f0000"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn couleur_libre_reste_lisible() {
        assert_eq!(readable((0, 0, 0)), (115, 115, 115));
        assert_eq!(readable((20, 0, 0)), (115, 0, 0));
        let (r, g, b) = readable((255, 255, 255));
        assert!(r <= 191 && r == g && g == b);
        // Les palettes proposées ne sont pas modifiées.
        for p in &PALETTES {
            assert_eq!(readable(p.rgb), p.rgb, "{}", p.name);
        }
    }

    #[test]
    fn noms_uniques() {
        for (i, a) in PALETTES.iter().enumerate() {
            for b in PALETTES.iter().skip(i + 1) {
                assert_ne!(a.name, b.name);
            }
        }
    }
}
