//! Moteur de mods : scripts Rhai exécutés dans un espace isolé.
//!
//! Sécurité : Rhai n'offre par défaut ni fichiers ni réseau ; seules les fonctions enregistrées
//! ci-dessous sont disponibles, et le nombre d'opérations d'un appel est plafonné (une boucle
//! infinie est interrompue). Un mod en erreur est mis de côté jusqu'à sa réactivation.
//! Les mods ne font que DEMANDER des actions : l'application les applique (`ModAction`).

use super::manifest::{decode_store, encode_store, parse_header, parse_hex_color, ModMeta};
use super::process::{self, truncate, ProcMsg};
use rhai::{Dynamic, Engine, FuncArgs, ImmutableString, Map, Scope, AST};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
#[cfg(test)]
use std::time::{Duration, Instant};

const MAX_SCRIPT_BYTES: u64 = 200_000;
const MAX_LOG_LINES: usize = 50;

/// Informations sur un morceau, transmises aux mods.
#[derive(Debug, Clone, Default)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: i64,
    pub duration: i64,
    pub path: String,
    pub favorite: bool,
}

impl TrackInfo {
    fn to_map(&self) -> Map {
        let mut m = Map::new();
        m.insert("title".into(), Dynamic::from(self.title.clone()));
        m.insert("artist".into(), Dynamic::from(self.artist.clone()));
        m.insert("album".into(), Dynamic::from(self.album.clone()));
        m.insert("genre".into(), Dynamic::from(self.genre.clone()));
        m.insert("year".into(), Dynamic::from(self.year));
        m.insert("duration".into(), Dynamic::from(self.duration));
        m.insert("path".into(), Dynamic::from(self.path.clone()));
        m.insert("favorite".into(), Dynamic::from(self.favorite));
        m
    }
}

pub enum ModEvent {
    Start,
    TrackStart(TrackInfo),
    TrackEnd(TrackInfo),
    Pause(TrackInfo),
    Resume(TrackInfo),
    Favorite(TrackInfo, bool),
    /// (position en secondes, durée en secondes), une fois par seconde pendant la lecture.
    Tick(f64, f64),
}

impl ModEvent {
    fn handler(&self) -> &'static str {
        match self {
            ModEvent::Start => "on_start",
            ModEvent::TrackStart(_) => "on_track_start",
            ModEvent::TrackEnd(_) => "on_track_end",
            ModEvent::Pause(_) => "on_pause",
            ModEvent::Resume(_) => "on_resume",
            ModEvent::Favorite(..) => "on_favorite",
            ModEvent::Tick(..) => "on_tick",
        }
    }
}

/// Ce qu'un mod peut demander à l'application.
#[derive(Debug, Clone, PartialEq)]
pub enum ModAction {
    Toast(String),
    PlayPause,
    Next,
    Previous,
    Seek(f64),
    SetVolume(f64),
    ToggleFavorite,
    Accent(u8, u8, u8),
    /// Ouvre le choix d'une image pour le champ d'index donné de la page du mod.
    PickImage(usize),
    /// Range un fichier téléchargé : écrit les tags, le nomme, l'ajoute à la bibliothèque.
    AddTrack { path: String, title: String, artist: String, album: String, cover: String },
}

#[derive(Default)]
pub struct ModOutput {
    pub actions: Vec<ModAction>,
    /// (clé de réglage, valeur) à enregistrer en base.
    pub stores: Vec<(String, String)>,
    pub buttons_changed: bool,
    /// Seule la progression a changé (rafraîchissement léger, sans refaire le formulaire).
    pub progress_changed: bool,
}

pub struct ModRowInfo {
    pub file: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub enabled: bool,
    pub error: String,
    /// Le mod demande la permission de lancer des programmes.
    pub exec: bool,
}

pub struct ButtonInfo {
    pub mod_index: usize,
    pub mod_name: String,
    pub label: String,
    pub function: String,
}

pub struct InputInfo {
    pub mod_index: usize,
    pub mod_name: String,
    pub label: String,
    pub function: String,
}

pub struct MenuInfo {
    pub mod_index: usize,
    pub mod_name: String,
    pub label: String,
    pub options: Vec<String>,
    pub function: String,
}

/// Page d'un mod : déclarée par `add_page`, remplie par `page_field`, `page_button`, `set_status`.
#[derive(Default, Clone)]
pub struct PageState {
    declared: bool,
    title: String,
    /// (identifiant, libellé, type : "texte", "image" ou "dossier") ; les valeurs sont dans `values`.
    fields: Vec<(String, String, String)>,
    values: HashMap<String, String>,
    /// (libellé, fonction appelée avec les valeurs du formulaire, bouton principal).
    buttons: Vec<(String, String, bool)>,
    /// Phrase d'explication affichée sous le titre.
    hint: String,
    status: String,
    /// Vrai quand le contenu change et que l'interface doit être rafraîchie.
    dirty: bool,
    /// Progression affichée : (fraction 0 à 1, ou -1 si inconnue ; titre ; détail).
    progress: Option<(f32, String, String)>,
    progress_dirty: bool,
}

/// Contenu de la page d'un mod, tel qu'affiché dans l'interface.
pub struct PageFieldInfo {
    /// Position du champ dans le formulaire (sert aux rappels de l'interface).
    pub index: usize,
    pub label: String,
    pub image: bool,
    /// Choix d'un dossier de la bibliothèque (rempli par l'interface, pas par le mod).
    pub folder: bool,
    pub value: String,
}

pub struct PageButtonInfo {
    pub index: usize,
    pub label: String,
    /// Bouton mis en avant (`page_button(libellé, fonction, "principal")`).
    pub primary: bool,
}

pub struct ProgressInfo {
    /// 0 à 1 ; négatif = durée inconnue.
    pub fraction: f32,
    pub title: String,
    pub detail: String,
}

pub struct PageInfo {
    pub title: String,
    pub hint: String,
    pub fields: Vec<PageFieldInfo>,
    pub buttons: Vec<PageButtonInfo>,
    pub status: String,
}

/// Vrai si `p` désigne un fichier situé dans `root` (après résolution des `..`).
fn inside_root(root: &Path, p: &str) -> bool {
    match (Path::new(p).canonicalize(), root.canonicalize()) {
        (Ok(f), Ok(r)) => f.starts_with(&r) && f.is_file(),
        _ => false,
    }
}

/// Un mod ne peut ranger que des fichiers de son dossier, ou du dossier de bibliothèque choisi
/// dans son formulaire (champ « dossier », renseigné uniquement par l'interface).
fn import_allowed(sh: &Shared, path: &str) -> bool {
    inside_root(&sh.root, path)
        || sh.page.fields.iter().filter(|f| f.2 == "dossier").any(|f| {
            sh.page.values.get(&f.0).filter(|d| !d.is_empty()).map(|d| inside_root(Path::new(d), path)).unwrap_or(false)
        })
}

#[derive(Default)]
struct Shared {
    actions: Vec<ModAction>,
    buttons: Vec<(String, String)>,
    /// Menus ajoutés à la barre du lecteur : (libellé, options, fonction appelée avec l'index choisi).
    player_menus: Vec<(String, Vec<String>, String)>,
    /// Champs de saisie ajoutés dans Paramètres > Mods : (libellé, fonction appelée avec le texte).
    inputs: Vec<(String, String)>,
    /// Page propre au mod (entrée dans le menu) : formulaire, boutons, message.
    page: PageState,
    store: HashMap<String, String>,
    store_dirty: bool,
    log: Vec<String>,
    /// Identifiant du mod, dossier du mod (pour les fichiers qu'il embarque) et permissions.
    mod_id: String,
    root: PathBuf,
    /// Permission `exec` déclarée dans l'en-tête : lancer les programmes embarqués.
    exec_allowed: bool,
    proc_tx: Option<Sender<ProcMsg>>,
}

impl Shared {
    fn log_line(&mut self, line: &str) {
        self.log.push(line.to_string());
        if self.log.len() > MAX_LOG_LINES {
            self.log.remove(0);
        }
    }
}

fn simple(e: &mut Engine, s: &Rc<RefCell<Shared>>, name: &str, action: ModAction) {
    let s = s.clone();
    e.register_fn(name, move || s.borrow_mut().actions.push(action.clone()));
}

/// Lance un programme embarqué dans le dossier du mod (voir `process`). `line_fn` = Some : mode
/// direct, chaque ligne de sortie est envoyée au mod pendant l'exécution (progression).
/// Refusé (retourne false) sans la permission `exec`, ou si `exe` n'est pas un simple fichier du
/// dossier du mod. Aucun shell : les arguments sont passés tels quels.
fn start_process(sh: &mut Shared, exe: &str, args: Vec<String>, done_fn: String, line_fn: Option<String>) -> bool {
    if !sh.exec_allowed {
        sh.log_line("Lancement refusé : permission « exec » absente de l'en-tête du mod.");
        return false;
    }
    let Some(path) = process::resolve(&sh.root, exe, args.len()) else {
        sh.log_line(&format!("Lancement refusé : « {exe} » n'est pas un programme du dossier du mod."));
        return false;
    };
    let Some(tx) = sh.proc_tx.clone() else { return false };
    let started = process::spawn(path, sh.root.clone(), args, sh.mod_id.clone(), done_fn, line_fn, tx);
    if !started {
        sh.log_line("Lancement refusé : un programme de ce mod est déjà en cours.");
    }
    started
}

fn build_engine(shared: &Rc<RefCell<Shared>>) -> Engine {
    let mut e = Engine::new();
    e.set_max_operations(200_000);
    e.set_max_call_levels(32);
    e.set_max_expr_depths(64, 32);
    e.set_max_string_size(10_000);
    e.set_max_array_size(1_000);
    e.set_max_map_size(1_000);
    {
        let s = shared.clone();
        e.on_print(move |t| s.borrow_mut().log_line(t));
    }
    {
        let s = shared.clone();
        e.register_fn("log", move |t: ImmutableString| s.borrow_mut().log_line(t.as_str()));
    }
    {
        let s = shared.clone();
        e.register_fn("toast", move |t: ImmutableString| {
            s.borrow_mut().actions.push(ModAction::Toast(t.to_string()))
        });
    }
    simple(&mut e, shared, "play_pause", ModAction::PlayPause);
    simple(&mut e, shared, "next_track", ModAction::Next);
    simple(&mut e, shared, "previous_track", ModAction::Previous);
    simple(&mut e, shared, "toggle_favorite", ModAction::ToggleFavorite);
    {
        let s = shared.clone();
        e.register_fn("seek", move |v: f64| s.borrow_mut().actions.push(ModAction::Seek(v)));
        let s = shared.clone();
        e.register_fn("seek", move |v: i64| s.borrow_mut().actions.push(ModAction::Seek(v as f64)));
        let s = shared.clone();
        e.register_fn("set_volume", move |v: f64| s.borrow_mut().actions.push(ModAction::SetVolume(v)));
        let s = shared.clone();
        e.register_fn("set_volume", move |v: i64| {
            s.borrow_mut().actions.push(ModAction::SetVolume(v as f64))
        });
    }
    {
        let s = shared.clone();
        e.register_fn("set_accent", move |r: i64, g: i64, b: i64| {
            let c = |v: i64| v.clamp(0, 255) as u8;
            s.borrow_mut().actions.push(ModAction::Accent(c(r), c(g), c(b)));
        });
        let s = shared.clone();
        e.register_fn("set_accent_hex", move |h: ImmutableString| {
            let action = match parse_hex_color(h.as_str()) {
                Some((r, g, b)) => ModAction::Accent(r, g, b),
                None => ModAction::Toast(format!("Couleur invalide : {h}")),
            };
            s.borrow_mut().actions.push(action);
        });
    }
    {
        let s = shared.clone();
        e.register_fn("add_button", move |label: ImmutableString, function: ImmutableString| {
            let mut sh = s.borrow_mut();
            let entry = (label.to_string(), function.to_string());
            if !sh.buttons.contains(&entry) && sh.buttons.len() < 12 {
                sh.buttons.push(entry);
            }
        });
        let s = shared.clone();
        e.register_fn("add_input", move |label: ImmutableString, function: ImmutableString| {
            let mut sh = s.borrow_mut();
            let entry = (label.to_string(), function.to_string());
            if !sh.inputs.contains(&entry) && sh.inputs.len() < 4 {
                sh.inputs.push(entry);
            }
        });
        let s = shared.clone();
        e.register_fn(
            "add_player_menu",
            move |label: ImmutableString, options: rhai::Array, function: ImmutableString| {
                let options: Vec<String> = options.into_iter().map(|v| v.to_string()).collect();
                let mut sh = s.borrow_mut();
                if sh.player_menus.len() < 4 && !options.is_empty() {
                    sh.player_menus.push((label.to_string(), options, function.to_string()));
                }
            },
        );
        let s = shared.clone();
        e.register_fn("store_set", move |k: ImmutableString, v: Dynamic| {
            let mut sh = s.borrow_mut();
            sh.store.insert(k.to_string(), v.to_string());
            sh.store_dirty = true;
        });
        let s = shared.clone();
        e.register_fn("store_get", move |k: ImmutableString| -> String {
            s.borrow().store.get(k.as_str()).cloned().unwrap_or_default()
        });
        let s = shared.clone();
        e.register_fn(
            "run_bundled",
            move |exe: ImmutableString, args: rhai::Array, callback: ImmutableString| -> bool {
                let args: Vec<String> = args.iter().map(|v| v.to_string()).collect();
                start_process(&mut s.borrow_mut(), exe.as_str(), args, callback.to_string(), None)
            },
        );
        let s = shared.clone();
        e.register_fn(
            "run_bundled_live",
            move |exe: ImmutableString, args: rhai::Array, line_fn: ImmutableString, done_fn: ImmutableString| -> bool {
                let args: Vec<String> = args.iter().map(|v| v.to_string()).collect();
                start_process(&mut s.borrow_mut(), exe.as_str(), args, done_fn.to_string(), Some(line_fn.to_string()))
            },
        );
        let s = shared.clone();
        e.register_fn("mod_dir", move || -> String { s.borrow().root.to_string_lossy().into_owned() });
    }
    {
        // Page du mod (entrée de menu) : formulaire + boutons + message.
        let s = shared.clone();
        e.register_fn("add_page", move |title: ImmutableString| {
            let mut sh = s.borrow_mut();
            if !sh.page.declared {
                sh.page.declared = true;
                sh.page.title = title.to_string();
                sh.page.dirty = true;
            }
        });
        let s = shared.clone();
        e.register_fn("page_field", move |id: ImmutableString, label: ImmutableString, kind: ImmutableString| {
            let mut sh = s.borrow_mut();
            let exists = sh.page.fields.iter().any(|f| f.0 == id.as_str());
            if sh.page.fields.len() < 8 && !exists {
                let kind = match kind.as_str() {
                    "image" | "dossier" => kind.to_string(),
                    _ => "texte".to_string(),
                };
                sh.page.fields.push((id.to_string(), label.to_string(), kind));
                sh.page.dirty = true;
            }
        });
        let s = shared.clone();
        e.register_fn("page_button", move |label: ImmutableString, function: ImmutableString| {
            let mut sh = s.borrow_mut();
            if sh.page.buttons.len() < 4 {
                sh.page.buttons.push((label.to_string(), function.to_string(), false));
                sh.page.dirty = true;
            }
        });
        let s = shared.clone();
        e.register_fn(
            "page_button",
            move |label: ImmutableString, function: ImmutableString, style: ImmutableString| {
                let mut sh = s.borrow_mut();
                if sh.page.buttons.len() < 4 {
                    let primary = style.as_str() == "principal";
                    sh.page.buttons.push((label.to_string(), function.to_string(), primary));
                    sh.page.dirty = true;
                }
            },
        );
        let s = shared.clone();
        e.register_fn("page_hint", move |text: ImmutableString| {
            let mut sh = s.borrow_mut();
            sh.page.hint = truncate(text.as_str(), 300);
            sh.page.dirty = true;
        });
        // Progression : set_progress(fraction 0 à 1 ou -1 si inconnue, "Titre", "Détail").
        let s = shared.clone();
        e.register_fn("set_progress", move |fraction: Dynamic, title: ImmutableString, detail: ImmutableString| {
            let f = fraction.as_float().ok().or_else(|| fraction.as_int().ok().map(|i| i as f64)).unwrap_or(-1.0);
            let f = if f < 0.0 { -1.0 } else { f.min(1.0) };
            let mut sh = s.borrow_mut();
            sh.page.progress = Some((f as f32, truncate(title.as_str(), 80), truncate(detail.as_str(), 120)));
            sh.page.progress_dirty = true;
        });
        let s = shared.clone();
        e.register_fn("hide_progress", move || {
            let mut sh = s.borrow_mut();
            sh.page.progress = None;
            sh.page.progress_dirty = true;
        });
        let s = shared.clone();
        e.register_fn("set_status", move |text: ImmutableString| {
            let mut sh = s.borrow_mut();
            sh.page.status = truncate(text.as_str(), 300);
            sh.page.dirty = true;
        });
        let s = shared.clone();
        e.register_fn("set_field", move |id: ImmutableString, value: ImmutableString| {
            let mut sh = s.borrow_mut();
            // Le champ « dossier » est choisi par l'utilisateur dans l'interface, jamais par le mod.
            if sh.page.fields.iter().any(|f| f.0 == id.as_str() && f.2 != "dossier") {
                sh.page.values.insert(id.to_string(), truncate(value.as_str(), 500));
                sh.page.dirty = true;
            }
        });
        let s = shared.clone();
        e.register_fn("page_value", move |id: ImmutableString| -> String {
            s.borrow().page.values.get(id.as_str()).cloned().unwrap_or_default()
        });
        let s = shared.clone();
        e.register_fn("pick_image", move |id: ImmutableString| {
            let mut sh = s.borrow_mut();
            if let Some(index) = sh.page.fields.iter().position(|f| f.0 == id.as_str() && f.2 == "image") {
                sh.actions.push(ModAction::PickImage(index));
            }
        });
        let s = shared.clone();
        e.register_fn(
            "ajouter_musique",
            move |path: ImmutableString, titre: ImmutableString, artiste: ImmutableString, album: ImmutableString, jaquette: ImmutableString| -> bool {
                let mut sh = s.borrow_mut();
                if !import_allowed(&sh, path.as_str()) {
                    sh.log_line("Ajout refusé : le fichier n'est ni dans le dossier du mod ni dans le dossier choisi.");
                    return false;
                }
                let cover = if jaquette.is_empty() { String::new() } else { jaquette.to_string() };
                sh.actions.push(ModAction::AddTrack {
                    path: path.to_string(),
                    title: titre.to_string(),
                    artist: artiste.to_string(),
                    album: album.to_string(),
                    cover,
                });
                true
            },
        );
    }
    e
}

struct LoadedMod {
    file: String,
    meta: ModMeta,
    enabled: bool,
    faulty: bool,
    error: Option<String>,
    engine: Engine,
    ast: Option<AST>,
    handlers: HashSet<String>,
    shared: Rc<RefCell<Shared>>,
    buttons: Vec<(String, String)>,
    pmenus: Vec<(String, Vec<String>, String)>,
    inputs: Vec<(String, String)>,
}

impl LoadedMod {
    /// `entry` est le fichier `.rhai` du mod. Pour un mod en dossier (`dossier/mod.rhai`), `root`
    /// est le dossier, qui contient aussi les programmes embarqués ; un mod en fichier unique
    /// n'a pas de dossier et ne peut donc lancer aucun programme.
    fn load(entry: &Path, root: Option<&Path>, file: String, enabled: bool, store_text: &str, tx: &Sender<ProcMsg>) -> Self {
        let root = root.map(Path::to_path_buf).unwrap_or_default();
        let shared = Rc::new(RefCell::new(Shared {
            store: decode_store(store_text),
            mod_id: file.clone(),
            root: root.clone(),
            proc_tx: Some(tx.clone()),
            ..Shared::default()
        }));
        let engine = build_engine(&shared);
        let mut m = LoadedMod {
            meta: ModMeta { name: file.trim_end_matches(".rhai").to_string(), ..ModMeta::default() },
            file,
            enabled,
            faulty: false,
            error: None,
            engine,
            ast: None,
            handlers: HashSet::new(),
            shared,
            buttons: Vec::new(),
            pmenus: Vec::new(),
            inputs: Vec::new(),
        };
        let too_big = std::fs::metadata(entry).map(|md| md.len() > MAX_SCRIPT_BYTES).unwrap_or(false);
        if too_big {
            m.error = Some("Fichier trop volumineux (200 Ko maximum).".into());
            return m;
        }
        let src = match std::fs::read_to_string(entry) {
            Ok(s) => s,
            Err(e) => {
                m.error = Some(format!("Lecture impossible : {e}"));
                return m;
            }
        };
        m.meta = parse_header(&src, &m.file);
        m.shared.borrow_mut().exec_allowed = m.meta.exec;
        match m.engine.compile(&src) {
            // Seules les fonctions sont conservées : pas de code exécuté « en vrac » à chaque appel.
            Ok(ast) => {
                let ast = ast.clone_functions_only();
                m.handlers = ast.iter_functions().map(|f| f.name.to_string()).collect();
                m.ast = Some(ast);
            }
            Err(e) => m.error = Some(format!("Erreur de syntaxe : {e}")),
        }
        m
    }

    fn call<A: FuncArgs>(&mut self, name: &str, args: A, out: &mut ModOutput) {
        let result = {
            let Some(ast) = &self.ast else { return };
            let mut scope = Scope::new();
            self.engine.call_fn::<Dynamic>(&mut scope, ast, name, args)
        };
        if let Err(e) = result {
            self.error = Some(format!("{name} : {e}"));
            self.faulty = true;
        }
        let mut sh = self.shared.borrow_mut();
        out.actions.append(&mut sh.actions);
        if self.buttons != sh.buttons {
            self.buttons = sh.buttons.clone();
            out.buttons_changed = true;
        }
        if self.pmenus != sh.player_menus {
            self.pmenus = sh.player_menus.clone();
            out.buttons_changed = true;
        }
        if self.inputs != sh.inputs {
            self.inputs = sh.inputs.clone();
            out.buttons_changed = true;
        }
        if sh.page.dirty {
            sh.page.dirty = false;
            out.buttons_changed = true;
        }
        if sh.page.progress_dirty {
            sh.page.progress_dirty = false;
            out.progress_changed = true;
        }
        if sh.store_dirty {
            sh.store_dirty = false;
            out.stores.push((format!("mod_store:{}", self.file), encode_store(&sh.store)));
        }
    }

    fn active(&self) -> bool {
        self.enabled && !self.faulty && self.ast.is_some()
    }
}

pub struct ModManager {
    mods: Vec<LoadedMod>,
    proc_tx: Sender<ProcMsg>,
    proc_rx: Receiver<ProcMsg>,
}

impl ModManager {
    pub fn new() -> Self {
        let (proc_tx, proc_rx) = channel();
        Self { mods: Vec::new(), proc_tx, proc_rx }
    }

    /// (Re)charge les mods du dossier : fichiers `.rhai` (mod simple) et dossiers contenant un
    /// `mod.rhai` (mod-dossier, qui peut embarquer ses propres programmes). L'identifiant d'un mod
    /// est le nom du fichier ou du dossier. `get` lit un réglage de l'application
    /// (`mod_enabled:<id>` = "1" pour activé, `mod_exec_ok:<id>` = "1" si l'utilisateur a accepté
    /// qu'il lance des programmes, `mod_store:<id>` = stockage du mod).
    pub fn load_dir(&mut self, dir: &Path, get: &dyn Fn(&str) -> Option<String>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
            .unwrap_or_default();
        entries.sort();
        let mut found: Vec<(PathBuf, Option<PathBuf>, String)> = Vec::new();
        for p in entries {
            let name = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            if p.is_dir() {
                let entry = p.join("mod.rhai");
                if entry.is_file() {
                    found.push((entry, Some(p.clone()), name));
                }
            } else if p.extension().map(|x| x.eq_ignore_ascii_case("rhai")).unwrap_or(false) {
                found.push((p.clone(), None, name));
            }
        }
        // Ce qui était saisi dans un formulaire survit au rechargement.
        let typed: HashMap<String, HashMap<String, String>> =
            self.mods.iter().map(|m| (m.file.clone(), m.shared.borrow().page.values.clone())).collect();
        self.mods = found
            .iter()
            .map(|(entry, root, id)| {
                let enabled = get(&format!("mod_enabled:{id}")).map(|v| v == "1").unwrap_or(false);
                let store = get(&format!("mod_store:{id}")).unwrap_or_default();
                let mut m = LoadedMod::load(entry, root.as_deref(), id.clone(), enabled, &store, &self.proc_tx);
                if let Some(values) = typed.get(id) {
                    m.shared.borrow_mut().page.values = values.clone();
                }
                // Un mod qui lance des programmes sans accord (ou qui vient de le demander) reste éteint.
                if m.meta.exec && get(&format!("mod_exec_ok:{id}")).as_deref() != Some("1") {
                    m.enabled = false;
                }
                m
            })
            .collect();
    }

    /// Récupère les résultats des programmes lancés par les mods et appelle leur fonction de retour
    /// (`callback(code, sortie)`), uniquement sur le mod qui a lancé le programme et s'il est actif.
    pub fn poll(&mut self) -> ModOutput {
        let mut out = ModOutput::default();
        // Au plus 300 messages par passage : l'interface reste fluide même si un programme bavarde.
        for _ in 0..300 {
            let Ok(msg) = self.proc_rx.try_recv() else { break };
            let (ProcMsg::Line { mod_id, function, .. } | ProcMsg::Done { mod_id, function, .. }) = &msg;
            let (mod_id, function) = (mod_id.clone(), function.clone());
            let Some(m) = self.mods.iter_mut().find(|m| m.file == mod_id) else { continue };
            if !m.active() || !m.handlers.contains(&function) {
                continue;
            }
            match msg {
                ProcMsg::Line { line, .. } => m.call(&function, (line,), &mut out),
                ProcMsg::Done { code, output, .. } => m.call(&function, (code, output), &mut out),
            }
        }
        out
    }

    pub fn dispatch(&mut self, ev: &ModEvent) -> ModOutput {
        let name = ev.handler();
        let mut out = ModOutput::default();
        for m in self.mods.iter_mut() {
            if !m.active() || !m.handlers.contains(name) {
                continue;
            }
            match ev {
                ModEvent::Start => m.call(name, (), &mut out),
                ModEvent::TrackStart(t) | ModEvent::TrackEnd(t) | ModEvent::Pause(t) | ModEvent::Resume(t) => {
                    m.call(name, (t.to_map(),), &mut out)
                }
                ModEvent::Favorite(t, f) => m.call(name, (t.to_map(), *f), &mut out),
                ModEvent::Tick(p, d) => m.call(name, (*p, *d), &mut out),
            }
        }
        out
    }

    /// Active ou désactive un mod. À l'activation, l'erreur éventuelle est effacée et `on_start` est appelé.
    pub fn set_enabled(&mut self, index: usize, on: bool) -> ModOutput {
        let mut out = ModOutput::default();
        if let Some(m) = self.mods.get_mut(index) {
            m.enabled = on;
            m.faulty = false;
            if m.ast.is_some() {
                m.error = None;
            }
            if on {
                if m.handlers.contains("on_start") {
                    m.call("on_start", (), &mut out);
                }
            } else {
                m.buttons.clear();
                m.pmenus.clear();
                m.inputs.clear();
                m.shared.borrow_mut().inputs.clear();
                m.shared.borrow_mut().buttons.clear();
                m.shared.borrow_mut().player_menus.clear();
                // La page aussi : sinon ses boutons s'ajoutent une deuxième fois à la réactivation.
                m.shared.borrow_mut().page = PageState::default();
                out.buttons_changed = true;
            }
        }
        out
    }

    pub fn rows(&self) -> Vec<ModRowInfo> {
        self.mods
            .iter()
            .map(|m| ModRowInfo {
                file: m.file.clone(),
                name: m.meta.name.clone(),
                version: m.meta.version.clone(),
                author: m.meta.author.clone(),
                description: if m.meta.exec {
                    format!("[Lance des programmes] {}", m.meta.description)
                } else {
                    m.meta.description.clone()
                },
                enabled: m.enabled,
                error: m.error.clone().unwrap_or_default(),
                exec: m.meta.exec,
            })
            .collect()
    }

    /// Boutons d'action déclarés par les mods actifs (affichés dans les Paramètres).
    pub fn buttons(&self) -> Vec<ButtonInfo> {
        let mut v = Vec::new();
        for (i, m) in self.mods.iter().enumerate() {
            if m.active() {
                for (label, function) in &m.buttons {
                    v.push(ButtonInfo {
                        mod_index: i,
                        mod_name: m.meta.name.clone(),
                        label: label.clone(),
                        function: function.clone(),
                    });
                }
            }
        }
        v
    }

    /// Menus ajoutés au lecteur (barre du bas) par les mods actifs.
    pub fn player_menus(&self) -> Vec<MenuInfo> {
        let mut v = Vec::new();
        for (i, m) in self.mods.iter().enumerate() {
            if m.active() {
                for (label, options, function) in &m.pmenus {
                    v.push(MenuInfo {
                        mod_index: i,
                        mod_name: m.meta.name.clone(),
                        label: label.clone(),
                        options: options.clone(),
                        function: function.clone(),
                    });
                }
            }
        }
        v
    }

    /// Appelle la fonction du menu avec l'index choisi (0-based) en argument.
    pub fn run_player_menu(&mut self, menu_index: usize, option_index: usize) -> ModOutput {
        let mut out = ModOutput::default();
        let Some(mi) = self.player_menus().into_iter().nth(menu_index) else { return out };
        if let Some(m) = self.mods.get_mut(mi.mod_index) {
            if m.active() && m.handlers.contains(&mi.function) {
                m.call(&mi.function, (option_index as i64,), &mut out);
            }
        }
        out
    }

    /// Index du premier mod actif qui a déclaré une page (une seule page affichée dans le menu).
    fn page_mod(&self) -> Option<usize> {
        self.mods.iter().position(|m| m.active() && m.shared.borrow().page.declared)
    }

    /// Contenu de la page du mod, pour l'entrée de menu.
    pub fn page_info(&self) -> Option<PageInfo> {
        let m = self.mods.get(self.page_mod()?)?;
        let sh = m.shared.borrow();
        let p = &sh.page;
        Some(PageInfo {
            title: p.title.clone(),
            hint: p.hint.clone(),
            fields: p
                .fields
                .iter()
                .enumerate()
                .map(|(index, (id, label, kind))| PageFieldInfo {
                    index,
                    label: label.clone(),
                    image: kind == "image",
                    folder: kind == "dossier",
                    value: p.values.get(id).cloned().unwrap_or_default(),
                })
                .collect(),
            buttons: p
                .buttons
                .iter()
                .enumerate()
                .map(|(index, (label, _, primary))| PageButtonInfo { index, label: label.clone(), primary: *primary })
                .collect(),
            status: p.status.clone(),
        })
    }

    /// Progression affichée par le mod de la page (rafraîchie souvent pendant un téléchargement).
    pub fn page_progress(&self) -> Option<ProgressInfo> {
        let m = self.mods.get(self.page_mod()?)?;
        let sh = m.shared.borrow();
        let (fraction, title, detail) = sh.page.progress.as_ref()?;
        Some(ProgressInfo { fraction: *fraction, title: title.clone(), detail: detail.clone() })
    }

    /// Met à jour la valeur saisie dans le champ d'index donné (saisie de l'utilisateur).
    pub fn set_page_value_at(&mut self, index: usize, value: String) {
        let Some(mi) = self.page_mod() else { return };
        let mut sh = self.mods[mi].shared.borrow_mut();
        if let Some(id) = sh.page.fields.get(index).map(|f| f.0.clone()) {
            sh.page.values.insert(id, value);
        }
    }

    /// Appelle la fonction d'un bouton de la page, avec les valeurs du formulaire.
    pub fn run_page_button(&mut self, index: usize) -> ModOutput {
        let mut out = ModOutput::default();
        let Some(mi) = self.page_mod() else { return out };
        let (function, values) = {
            let sh = self.mods[mi].shared.borrow();
            let Some((_, function, _)) = sh.page.buttons.get(index).cloned() else { return out };
            let mut values = Map::new();
            for (id, _, _) in &sh.page.fields {
                let v = sh.page.values.get(id).cloned().unwrap_or_default();
                values.insert(id.as_str().into(), Dynamic::from(v));
            }
            (function, values)
        };
        let m = &mut self.mods[mi];
        if m.handlers.contains(&function) {
            // La fonction peut ne rien prendre (`fn verifier()`) ou recevoir le formulaire (`fn f(v)`).
            let takes_values = m
                .ast
                .as_ref()
                .map(|a| a.iter_functions().any(|f| f.name == function.as_str() && f.params.len() == 1))
                .unwrap_or(false);
            if takes_values {
                m.call(&function, (values,), &mut out);
            } else {
                m.call(&function, (), &mut out);
            }
        }
        out
    }

    /// Champs de saisie déclarés par les mods actifs (affichés dans Paramètres > Mods).
    pub fn inputs(&self) -> Vec<InputInfo> {
        let mut v = Vec::new();
        for (i, m) in self.mods.iter().enumerate() {
            if m.active() {
                for (label, function) in &m.inputs {
                    v.push(InputInfo {
                        mod_index: i,
                        mod_name: m.meta.name.clone(),
                        label: label.clone(),
                        function: function.clone(),
                    });
                }
            }
        }
        v
    }

    /// Appelle la fonction du champ avec le texte saisi.
    pub fn run_input(&mut self, input_index: usize, text: &str) -> ModOutput {
        let mut out = ModOutput::default();
        let Some(inp) = self.inputs().into_iter().nth(input_index) else { return out };
        if let Some(m) = self.mods.get_mut(inp.mod_index) {
            if m.active() && m.handlers.contains(&inp.function) {
                let text = truncate(text.trim(), 500);
                m.call(&inp.function, (text,), &mut out);
            }
        }
        out
    }

    pub fn run_button(&mut self, button_index: usize) -> ModOutput {
        let mut out = ModOutput::default();
        let Some(b) = self.buttons().into_iter().nth(button_index) else { return out };
        if let Some(m) = self.mods.get_mut(b.mod_index) {
            if m.active() && m.handlers.contains(&b.function) {
                m.call(&b.function, (), &mut out);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dossier(nom: &str, scripts: &[(&str, &str)]) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("spodeeze-mods-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (f, s) in scripts {
            std::fs::write(d.join(f), s).unwrap();
        }
        d
    }

    fn actifs(k: &str) -> Option<String> {
        (k.starts_with("mod_enabled:") || k.starts_with("mod_exec_ok:")).then(|| "1".to_string())
    }

    fn piste() -> TrackInfo {
        TrackInfo { title: "Titre".into(), artist: "Artiste".into(), ..TrackInfo::default() }
    }

    #[test]
    fn un_mod_recoit_le_morceau_et_demande_une_notification() {
        let d = dossier(
            "notif",
            &[("a.rhai", "// name: Test\nfn on_track_start(t) { toast(t.title + \" / \" + t.artist); }")],
        );
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert_eq!(m.rows()[0].name, "Test");
        let out = m.dispatch(&ModEvent::TrackStart(piste()));
        assert_eq!(out.actions, vec![ModAction::Toast("Titre / Artiste".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mod_desactive_par_defaut_et_boutons_apres_activation() {
        let src = "fn on_start() { add_button(\"Go\", \"lancer\"); } fn lancer() { set_volume(1); next_track(); }";
        let d = dossier("btn", &[("b.rhai", src)]);
        let mut m = ModManager::new();
        m.load_dir(&d, &|_| None); // rien d'activé
        assert!(!m.rows()[0].enabled);
        assert!(m.dispatch(&ModEvent::Start).actions.is_empty());
        let out = m.set_enabled(0, true);
        assert!(out.buttons_changed);
        assert_eq!(m.buttons()[0].label, "Go");
        let out = m.run_button(0);
        assert_eq!(out.actions, vec![ModAction::SetVolume(1.0), ModAction::Next]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn boucle_infinie_interrompue_et_mod_mis_de_cote() {
        let d = dossier("boucle", &[("c.rhai", "fn on_start() { loop { } }")]);
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        assert!(!m.rows()[0].error.is_empty());
        assert!(m.dispatch(&ModEvent::Start).actions.is_empty()); // plus appelé
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stockage_persistant_du_mod() {
        let src = "fn on_start() { store_set(\"n\", 41 + 1); toast(store_get(\"n\")); }";
        let d = dossier("store", &[("d.rhai", src)]);
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        let out = m.dispatch(&ModEvent::Start);
        assert_eq!(out.actions, vec![ModAction::Toast("42".into())]);
        assert_eq!(out.stores.len(), 1);
        assert!(out.stores[0].1.contains("n\t42"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn erreur_de_syntaxe_signalee() {
        let d = dossier("syntaxe", &[("e.rhai", "fn on_start( {")]);
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert!(m.rows()[0].error.contains("syntaxe"));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_dossier {
    use super::*;

    fn actifs(k: &str) -> Option<String> {
        (k.starts_with("mod_enabled:") || k.starts_with("mod_exec_ok:")).then(|| "1".to_string())
    }

    fn racine(nom: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spodeeze-mods-dossier-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Un mod-dossier est chargé par le nom de son dossier, et `mod_dir()` pointe dessus.
    #[test]
    fn mod_dossier_charge_et_mod_dir() {
        let d = racine("charge");
        let mod_d = d.join("yt");
        std::fs::create_dir_all(&mod_d).unwrap();
        std::fs::write(
            mod_d.join("mod.rhai"),
            "// name: YT\n// permissions: exec\nfn on_start() { toast(mod_dir()); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert_eq!(m.rows()[0].file, "yt");
        assert_eq!(m.rows()[0].name, "YT");
        assert!(m.rows()[0].description.starts_with("[Lance des programmes]"));
        let out = m.dispatch(&ModEvent::Start);
        assert_eq!(out.actions, vec![ModAction::Toast(mod_d.to_string_lossy().into_owned())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Sans la permission `exec`, aucun programme n'est lancé.
    #[test]
    fn lancement_refuse_sans_permission() {
        let d = racine("sansperm");
        let mod_d = d.join("p");
        std::fs::create_dir_all(&mod_d).unwrap();
        std::fs::write(
            mod_d.join("mod.rhai"),
            "fn on_start() { toast(if run_bundled(\"x.exe\", [], \"fin\") { \"true\" } else { \"false\" }); }\nfn fin(c, s) {}",
        )
        .unwrap();
        std::fs::write(mod_d.join("x.exe"), b"").unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        let out = m.dispatch(&ModEvent::Start);
        assert_eq!(out.actions, vec![ModAction::Toast("false".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Avec la permission, un chemin qui sort du dossier du mod est refusé.
    #[test]
    fn chemin_hors_du_dossier_refuse() {
        let d = racine("evasion");
        let mod_d = d.join("e");
        std::fs::create_dir_all(&mod_d).unwrap();
        std::fs::write(
            mod_d.join("mod.rhai"),
            "// permissions: exec\nfn on_start() { toast(if run_bundled(\"../x.exe\", [], \"fin\") { \"true\" } else { \"false\" }); toast(if run_bundled(\"C:/Windows/System32/cmd.exe\", [], \"fin\") { \"true\" } else { \"false\" }); }\nfn fin(c, s) {}",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        let out = m.dispatch(&ModEvent::Start);
        assert_eq!(out.actions, vec![ModAction::Toast("false".into()), ModAction::Toast("false".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Lancement réel d'un programme du dossier (copie de `hostname.exe`), résultat renvoyé au mod.
    #[cfg(windows)]
    #[test]
    fn programme_embarque_lance_et_resultat_rendu() {
        let d = racine("lance");
        let mod_d = d.join("h");
        std::fs::create_dir_all(&mod_d).unwrap();
        std::fs::copy(r"C:\Windows\System32\hostname.exe", mod_d.join("tool.exe")).unwrap();
        std::fs::write(
            mod_d.join("mod.rhai"),
            "// permissions: exec\nfn on_start() { run_bundled(\"tool.exe\", [], \"fin\"); }\nfn fin(code, sortie) { toast(\"code \" + code + \" \" + sortie.len()); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        let start = Instant::now();
        let mut actions = Vec::new();
        while actions.is_empty() && start.elapsed() < Duration::from_secs(20) {
            actions = m.poll().actions;
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(actions.iter().any(|a| matches!(a, ModAction::Toast(t) if t.starts_with("code 0 "))), "{actions:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un champ de saisie déclaré par le mod envoie le texte (sans espaces autour) à sa fonction.
    #[test]
    fn saisie_envoyee_a_la_fonction() {
        let d = racine("saisie");
        std::fs::write(
            d.join("s.rhai"),
            "fn on_start() { add_input(\"URL\", \"recevoir\"); }\nfn recevoir(t) { toast(\"recu \" + t); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        assert_eq!(m.inputs()[0].label, "URL");
        assert_eq!(
            m.run_input(0, "  https://x  ").actions,
            vec![ModAction::Toast("recu https://x".into())]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un bouton de page peut appeler une fonction sans paramètre ou une fonction qui reçoit le formulaire.
    #[test]
    fn bouton_de_page_sans_parametre() {
        let d = racine("btnpage");
        std::fs::write(
            d.join("b.rhai"),
            "fn on_start() { add_page(\"T\"); page_button(\"A\", \"sans\"); page_button(\"B\", \"avec\"); }\nfn sans() { set_status(\"sans\"); }\nfn avec(v) { set_status(\"avec\"); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        m.run_page_button(0);
        assert_eq!(m.page_info().unwrap().status, "sans");
        m.run_page_button(1);
        assert_eq!(m.page_info().unwrap().status, "avec");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `trim()` ne renvoie rien en Rhai : le mod passe par une fonction qui renvoie le texte nettoyé.
    #[test]
    fn nettoyage_de_texte_en_rhai() {
        let d = racine("trim");
        std::fs::write(
            d.join("t.rhai"),
            "fn propre(t) { t.trim(); t }\nfn on_start() { let l = \" a\\n b \".split(\"\\n\"); toast(propre(l[0]) + \"|\" + propre(l[1])); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert_eq!(m.dispatch(&ModEvent::Start).actions, vec![ModAction::Toast("a|b".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Le script peut découper la sortie d'un programme ligne par ligne (`split`).
    #[test]
    fn decoupage_des_lignes_en_rhai() {
        let d = racine("split");
        std::fs::write(
            d.join("s.rhai"),
            "fn on_start() { let l = \"titre\\nartiste\".split(\"\\n\"); toast(l[1]); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert!(m.rows()[0].error.is_empty(), "{}", m.rows()[0].error);
        assert_eq!(m.dispatch(&ModEvent::Start).actions, vec![ModAction::Toast("artiste".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Page d'un mod : champs déclarés, saisie retenue, bouton qui reçoit les valeurs.
    #[test]
    fn page_de_mod_avec_formulaire() {
        let d = racine("page");
        std::fs::write(
            d.join("p.rhai"),
            "fn on_start() { add_page(\"Test\"); page_field(\"a\", \"A\", \"texte\"); page_button(\"Go\", \"lancer\"); }\nfn lancer(v) { set_status(\"a=\" + v[\"a\"]); }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        let info = m.page_info().expect("page");
        assert_eq!(info.title, "Test");
        assert_eq!(info.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), vec!["Go"]);
        m.set_page_value_at(0, "bonjour".into());
        let out = m.run_page_button(0);
        assert!(out.buttons_changed);
        assert_eq!(m.page_info().unwrap().status, "a=bonjour");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Mode direct : chaque ligne de sortie arrive au mod pendant l'exécution, puis la fin.
    #[cfg(windows)]
    #[test]
    fn sortie_en_direct_ligne_par_ligne() {
        let d = racine("direct");
        let mod_d = d.join("l");
        std::fs::create_dir_all(&mod_d).unwrap();
        std::fs::copy(r"C:\Windows\System32\hostname.exe", mod_d.join("tool.exe")).unwrap();
        std::fs::write(
            mod_d.join("mod.rhai"),
            r#"// permissions: exec
fn on_start() { run_bundled_live("tool.exe", [], "ligne", "fin"); }
fn ligne(l) { toast("L:" + l); }
fn fin(code, sortie) { toast("F:" + code); }"#,
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        let start = Instant::now();
        let mut toasts: Vec<String> = Vec::new();
        while !toasts.iter().any(|t| t.starts_with("F:")) && start.elapsed() < Duration::from_secs(20) {
            for a in m.poll().actions {
                if let ModAction::Toast(t) = a {
                    toasts.push(t);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(toasts.iter().any(|t| t.starts_with("L:") && t.len() > 2), "{toasts:?}");
        assert_eq!(toasts.last().map(String::as_str), Some("F:0"), "{toasts:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Progression : fraction connue, entière, inconnue (négative), puis masquée.
    #[test]
    fn progression_de_la_page() {
        let d = racine("progres");
        std::fs::write(
            d.join("p.rhai"),
            r#"fn on_start() { add_page("T"); page_button("A", "a"); page_button("B", "b"); page_button("C", "c"); }
fn a() { set_progress(0.5, "Titre", "Détail"); }
fn b() { set_progress(1, "Fin", ""); }
fn c() { set_progress(-1, "Prépa", ""); }"#,
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        assert!(m.page_progress().is_none());
        let out = m.run_page_button(0);
        assert!(out.progress_changed);
        let p = m.page_progress().unwrap();
        assert_eq!((p.fraction, p.title.as_str(), p.detail.as_str()), (0.5, "Titre", "Détail"));
        m.run_page_button(1);
        assert_eq!(m.page_progress().unwrap().fraction, 1.0);
        m.run_page_button(2);
        assert!(m.page_progress().unwrap().fraction < 0.0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Champ « dossier » : le mod ne peut pas le remplir, et ne peut ranger que des fichiers
    /// du dossier choisi par l'utilisateur (ou de son propre dossier).
    #[test]
    fn champ_dossier_choisi_par_l_utilisateur() {
        let d = racine("dossier");
        let lib = d.join("bibliotheque");
        let autre = d.join("autre");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&autre).unwrap();
        std::fs::write(lib.join("x.m4a"), b"").unwrap();
        std::fs::write(autre.join("y.m4a"), b"").unwrap();
        let slash = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
        let script = format!(
            r#"fn on_start() {{ add_page("T"); page_field("dossier", "D", "dossier"); page_button("Go", "lancer"); }}
fn lancer() {{
    set_field("dossier", "{autre}");
    toast(if ajouter_musique("{y}", "t", "a", "b", "") {{ "autre:oui" }} else {{ "autre:non" }});
    toast(if ajouter_musique("{x}", "t", "a", "b", "") {{ "lib:oui" }} else {{ "lib:non" }});
}}"#,
            autre = slash(&autre),
            y = slash(&autre.join("y.m4a")),
            x = slash(&lib.join("x.m4a")),
        );
        std::fs::write(d.join("f.rhai"), script).unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        m.dispatch(&ModEvent::Start);
        // Rien n'est choisi : tout est refusé, et set_field n'a aucun effet sur ce champ.
        let out = m.run_page_button(0);
        let toasts: Vec<_> = out.actions.iter().filter(|a| matches!(a, ModAction::Toast(_))).collect();
        assert_eq!(toasts, vec![&ModAction::Toast("autre:non".into()), &ModAction::Toast("lib:non".into())]);
        // L'utilisateur choisit le dossier : seuls ses fichiers sont acceptés.
        m.set_page_value_at(0, lib.to_string_lossy().into_owned());
        let out = m.run_page_button(0);
        let toasts: Vec<_> = out.actions.iter().filter(|a| matches!(a, ModAction::Toast(_))).collect();
        assert_eq!(toasts, vec![&ModAction::Toast("autre:non".into()), &ModAction::Toast("lib:oui".into())]);
        assert!(out.actions.iter().any(|a| matches!(a, ModAction::AddTrack { .. })));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Le mod Téléchargement fourni lit les lignes de progression de yt-dlp, retrouve le fichier
    /// final et le range dans le dossier choisi ; en cas d'échec il masque la progression.
    #[test]
    fn mod_telechargement_suit_la_progression() {
        let d = racine("ytdlp");
        // Le mod n'est pas dans le dépôt : test ignoré s'il n'est pas présent sur cette machine.
        let Ok(script) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/mods/yt-dlp/mod.rhai")) else {
            return;
        };
        std::fs::create_dir_all(d.join("yt-dlp")).unwrap();
        std::fs::write(d.join("yt-dlp/mod.rhai"), script).unwrap();
        let lib = d.join("ma-biblio");
        std::fs::create_dir_all(&lib).unwrap();
        let fichier = lib.join("Titre.m4a");
        std::fs::write(&fichier, b"").unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &|k: &str| (k.starts_with("mod_enabled:yt-dlp") || k.starts_with("mod_exec_ok:yt-dlp")).then(|| "1".to_string()));
        m.dispatch(&ModEvent::Start);
        let info = m.page_info().expect("page");
        let index_dossier = info.fields.iter().position(|f| f.folder).expect("champ dossier");
        m.set_page_value_at(index_dossier, lib.to_string_lossy().into_owned());
        let envoyer = |m: &mut ModManager, msg: ProcMsg| {
            m.proc_tx.send(msg).unwrap();
            m.poll()
        };
        let ligne = |l: &str| ProcMsg::Line { mod_id: "yt-dlp".into(), function: "ligne_telechargement".into(), line: l.into() };
        // Progression : « 45.3% » devient 0,453, avec vitesse et temps restant.
        envoyer(&mut m, ligne("PROG| 45.3%|1.2MiB/s|00:12"));
        let p = m.page_progress().expect("progression");
        assert!((p.fraction - 0.453).abs() < 1e-3, "{}", p.fraction);
        assert_eq!(p.title, "TÉLÉCHARGEMENT");
        assert!(p.detail.contains("1.2MiB/s") && p.detail.contains("reste 00:12"), "{}", p.detail);
        // Valeurs inconnues : pas de vitesse affichée, pas de plantage.
        envoyer(&mut m, ligne("PROG|N/A|Unknown B/s|Unknown"));
        assert!(m.page_progress().unwrap().fraction < 0.0);
        // Fichier final puis fin réussie : le mod demande l'ajout à la bibliothèque.
        envoyer(&mut m, ligne(&format!("FILE|{}", fichier.display())));
        let out = envoyer(
            &mut m,
            ProcMsg::Done { mod_id: "yt-dlp".into(), function: "fin_telechargement".into(), code: 0, output: String::new() },
        );
        assert!(out.actions.iter().any(|a| matches!(a, ModAction::AddTrack { .. })), "{:?}", out.actions);
        assert_eq!(m.page_progress().unwrap().title, "TERMINÉ");
        // Échec : progression masquée, message d'erreur de yt-dlp affiché.
        envoyer(&mut m, ligne("ERROR: Video unavailable"));
        envoyer(
            &mut m,
            ProcMsg::Done { mod_id: "yt-dlp".into(), function: "fin_telechargement".into(), code: 1, output: String::new() },
        );
        assert!(m.page_progress().is_none());
        assert!(m.page_info().unwrap().status.contains("Video unavailable"));
        let row = m.rows().into_iter().find(|r| r.file == "yt-dlp").unwrap();
        assert!(row.error.is_empty(), "{}", row.error);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un mod en fichier unique n'a pas de dossier : aucun programme ne peut être lancé.
    #[test]
    fn fichier_unique_ne_lance_rien() {
        let d = racine("unique");
        std::fs::write(
            d.join("u.rhai"),
            "// permissions: exec\nfn on_start() { toast(if run_bundled(\"cmd.exe\", [], \"fin\") { \"true\" } else { \"false\" }); }\nfn fin(c, s) {}",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&d, &actifs);
        assert_eq!(m.dispatch(&ModEvent::Start).actions, vec![ModAction::Toast("false".into())]);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod tests_player_menu {
    use super::*;

    #[test]
    fn menu_du_lecteur_puis_choix_x3() {
        let dir = std::env::temp_dir().join(format!("spodeeze-mods-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("v.rhai"),
            "fn on_start() { add_player_menu(\"Boost\", [\"1x\",\"x2\",\"x3\"], \"boost\"); }\n             fn boost(i) { if i == 0 { set_volume(1.0); } else if i == 1 { set_volume(2.0); } else { set_volume(3.0); } }",
        )
        .unwrap();
        let mut m = ModManager::new();
        m.load_dir(&dir, &|k: &str| (k.starts_with("mod_enabled:") || k.starts_with("mod_exec_ok:")).then(|| "1".to_string()));
        m.dispatch(&ModEvent::Start);
        let menus = m.player_menus();
        assert_eq!(menus[0].options, vec!["1x", "x2", "x3"]);
        assert_eq!(m.run_player_menu(0, 2).actions, vec![ModAction::SetVolume(3.0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
