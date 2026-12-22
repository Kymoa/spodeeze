//! File d'attente : ordre de lecture, aléatoire, répétition. Logique pure (sans audio),
//! manipulant des identifiants de morceaux.

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

pub struct Queue {
    items: Vec<i64>,
    /// Ordre de lecture : indices dans `items`.
    order: Vec<usize>,
    /// Position courante dans `order`.
    pos: Option<usize>,
    shuffle: bool,
    repeat: RepeatMode,
    rng: u64,
}

/// Générateur xorshift64 (suffisant pour mélanger une liste, sans dépendance).
fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

/// Ordre aléatoire de 0..n ; `first` (s'il existe) est placé en tête.
fn shuffled(n: usize, first: Option<usize>, rng: &mut u64) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).filter(|i| Some(*i) != first).collect();
    for i in (1..v.len()).rev() {
        let j = (next_rand(rng) % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
    if let Some(f) = first {
        v.insert(0, f);
    }
    v
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

impl Queue {
    pub fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self {
            items: Vec::new(),
            order: Vec::new(),
            pos: None,
            shuffle: false,
            repeat: RepeatMode::Off,
            rng: seed | 1,
        }
    }

    /// Remplace la file et se place sur `start` (index dans `items`).
    pub fn set(&mut self, items: Vec<i64>, start: usize) {
        self.items = items;
        if self.items.is_empty() {
            self.order.clear();
            self.pos = None;
            return;
        }
        let start = start.min(self.items.len() - 1);
        if self.shuffle {
            self.order = shuffled(self.items.len(), Some(start), &mut self.rng);
            self.pos = Some(0);
        } else {
            self.order = (0..self.items.len()).collect();
            self.pos = Some(start);
        }
    }

    pub fn current(&self) -> Option<i64> {
        self.pos.map(|p| self.items[self.order[p]])
    }

    /// Morceau suivant. `auto` = fin naturelle d'une piste (la répétition d'un seul
    /// morceau ne s'applique qu'alors). `None` = fin de file.
    pub fn next(&mut self, auto: bool) -> Option<i64> {
        let p = self.pos?;
        if auto && self.repeat == RepeatMode::One {
            return self.current();
        }
        if p + 1 < self.order.len() {
            self.pos = Some(p + 1);
            self.current()
        } else if self.repeat == RepeatMode::All {
            if self.shuffle {
                self.order = shuffled(self.items.len(), None, &mut self.rng);
            }
            self.pos = Some(0);
            self.current()
        } else {
            None
        }
    }

    /// Morceau précédent ; au début de la file, reste sur place (ou boucle si « tout »).
    pub fn previous(&mut self) -> Option<i64> {
        let p = self.pos?;
        if p > 0 {
            self.pos = Some(p - 1);
        } else if self.repeat == RepeatMode::All {
            self.pos = Some(self.order.len() - 1);
        }
        self.current()
    }

    /// Les `n` prochains morceaux dans l'ordre de lecture (sans reboucler).
    pub fn upcoming(&self, n: usize) -> Vec<i64> {
        match self.pos {
            Some(p) => self.order.iter().skip(p + 1).take(n).map(|&i| self.items[i]).collect(),
            None => Vec::new(),
        }
    }

    /// Saute au `n`-ième morceau à suivre (0 = le prochain).
    pub fn jump_ahead(&mut self, n: usize) -> Option<i64> {
        let target = self.pos? + 1 + n;
        if target < self.order.len() {
            self.pos = Some(target);
            self.current()
        } else {
            None
        }
    }

    /// Insère un morceau juste après le morceau en cours.
    pub fn play_next(&mut self, id: i64) {
        match self.pos {
            // Rangé aussi juste après dans la liste d'origine : la place reste si l'aléatoire change.
            Some(p) => {
                let at = self.order[p] + 1;
                self.items.insert(at, id);
                for i in self.order.iter_mut().filter(|i| **i >= at) {
                    *i += 1;
                }
                self.order.insert(p + 1, at);
            }
            None => {
                self.items.push(id);
                self.order.push(self.items.len() - 1);
                self.pos = Some(self.order.len() - 1);
            }
        }
    }

    /// Ajoute un morceau à la fin de la file.
    pub fn enqueue(&mut self, id: i64) {
        self.items.push(id);
        self.order.push(self.items.len() - 1);
        if self.pos.is_none() {
            self.pos = Some(self.order.len() - 1);
        }
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Active/désactive l'aléatoire sans changer le morceau en cours.
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        let current_item = self.pos.map(|p| self.order[p]);
        if on {
            self.order = shuffled(self.items.len(), current_item, &mut self.rng);
            self.pos = current_item.map(|_| 0);
        } else {
            self.order = (0..self.items.len()).collect();
            self.pos = current_item;
        }
    }

    #[allow(dead_code)] // utilisé par les tests ; l'interface passe par `cycle_repeat`
    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    /// Non -> Tout -> Un morceau -> Non.
    pub fn cycle_repeat(&mut self) -> RepeatMode {
        self.repeat = match self.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        self.repeat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: i64, start: usize) -> Queue {
        let mut q = Queue::new();
        q.set((1..=n).collect(), start);
        q
    }

    #[test]
    fn lire_ensuite_garde_sa_place_sans_aleatoire() {
        let mut q = queue(5, 1);
        q.set_shuffle(true);
        q.play_next(9);
        q.set_shuffle(false);
        assert_eq!(q.current(), Some(2));
        assert_eq!(q.next(true), Some(9));
        assert_eq!(q.next(true), Some(3));
    }

    #[test]
    fn lecture_sequentielle_puis_fin() {
        let mut q = queue(3, 0);
        assert_eq!(q.current(), Some(1));
        assert_eq!(q.next(true), Some(2));
        assert_eq!(q.next(true), Some(3));
        assert_eq!(q.next(true), None);
    }

    #[test]
    fn demarrage_au_milieu() {
        let mut q = queue(5, 2);
        assert_eq!(q.current(), Some(3));
        assert_eq!(q.next(false), Some(4));
    }

    #[test]
    fn repetition_tout_reboucle() {
        let mut q = queue(2, 1);
        q.cycle_repeat(); // Tout
        assert_eq!(q.next(true), Some(1));
    }

    #[test]
    fn repetition_un_seulement_en_fin_naturelle() {
        let mut q = queue(3, 1);
        q.cycle_repeat();
        q.cycle_repeat(); // Un
        assert_eq!(q.repeat(), RepeatMode::One);
        assert_eq!(q.next(true), Some(2)); // même morceau
        assert_eq!(q.next(false), Some(3)); // « suivant » manuel avance quand même
    }

    #[test]
    fn precedent_au_debut_reste_sur_place() {
        let mut q = queue(3, 0);
        assert_eq!(q.previous(), Some(1));
        q.cycle_repeat(); // Tout
        assert_eq!(q.previous(), Some(3));
    }

    #[test]
    fn aleatoire_contient_tout_une_fois_et_garde_le_morceau_courant() {
        let mut q = queue(20, 7);
        q.set_shuffle(true);
        assert_eq!(q.current(), Some(8));
        let mut vus = vec![q.current().unwrap()];
        while let Some(id) = q.next(false) {
            vus.push(id);
        }
        vus.sort();
        assert_eq!(vus, (1..=20).collect::<Vec<i64>>());
    }

    #[test]
    fn desactiver_aleatoire_garde_le_morceau_courant() {
        let mut q = queue(10, 3);
        q.set_shuffle(true);
        let courant = q.current();
        q.set_shuffle(false);
        assert_eq!(q.current(), courant);
        assert_eq!(q.next(false), Some(courant.unwrap() + 1));
    }

    #[test]
    fn a_suivre_et_saut() {
        let mut q = queue(5, 1); // courant = 2
        assert_eq!(q.upcoming(2), vec![3, 4]);
        assert_eq!(q.upcoming(10), vec![3, 4, 5]);
        assert_eq!(q.jump_ahead(1), Some(4));
        assert_eq!(q.current(), Some(4));
        assert_eq!(q.upcoming(5), vec![5]);
        assert_eq!(q.jump_ahead(3), None);
        assert_eq!(q.current(), Some(4));
    }

    #[test]
    fn lire_ensuite_et_ajouter_a_la_file() {
        let mut q = queue(3, 0); // 1 2 3, courant = 1
        q.play_next(10);
        assert_eq!(q.upcoming(5), vec![10, 2, 3]);
        q.enqueue(20);
        assert_eq!(q.upcoming(5), vec![10, 2, 3, 20]);
        assert_eq!(q.next(false), Some(10));
        assert_eq!(q.next(false), Some(2));
    }

    #[test]
    fn file_vide() {
        let mut q = Queue::new();
        assert_eq!(q.current(), None);
        assert_eq!(q.next(false), None);
        assert_eq!(q.previous(), None);
    }
}
