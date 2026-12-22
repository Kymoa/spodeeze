//! Mods côté interface : chargement, événements envoyés aux mods, application de leurs actions,
//! et réglages (Paramètres > Mods). La logique des scripts est dans `crate::mods`.

use super::*;
use crate::mods::{self, ModAction, ModEvent, ModOutput, TrackInfo};

fn track_info(t: &Track) -> TrackInfo {
    TrackInfo {
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        genre: t.genre.clone(),
        year: t.year.unwrap_or(0) as i64,
        duration: t.duration_secs as i64,
        path: t.path.clone(),
        favorite: t.favorite,
    }
}

impl Ctx {
    /// Premier chargement (au démarrage) : crée le dossier avec les exemples si besoin.
    pub(super) fn mods_load(&self) {
        mods::samples::ensure_dir(&self.mods_dir);
        self.mods_keep_approved();
        self.mods_reload();
    }

    /// Une seule fois, au passage à la version qui demande confirmation : les mods déjà activés
    /// gardent leur autorisation.
    fn mods_keep_approved(&self) {
        if self.db.get_setting("mods_confirm").ok().flatten().is_some() {
            return;
        }
        let mut before = ModManager::new();
        before.load_dir(&self.mods_dir, &|k: &str| match k.starts_with("mod_exec_ok:") {
            true => Some("1".into()),
            false => self.db.get_setting(k).ok().flatten(),
        });
        for r in before.rows().into_iter().filter(|r| r.enabled && r.exec) {
            let _ = self.db.set_setting(&format!("mod_exec_ok:{}", r.file), "1");
        }
        let _ = self.db.set_setting("mods_confirm", "1");
    }

    /// Remet la couleur choisie par l'utilisateur si un mod l'avait remplacée.
    fn mods_restore_accent(&self) {
        if let (true, Some(ui), Some(mini)) = (self.mod_accent.take(), self.ui.upgrade(), self.mini.upgrade()) {
            restore_accent(&ui, &mini, &self.db);
        }
    }

    pub(super) fn mods_reload(&self) {
        self.mods_restore_accent();
        mods::samples::ensure_dir(&self.mods_dir);
        // Paquets .spmod déposés dans le dossier : décompressés, jamais activés tout seuls.
        let (unpacked, refused) = mods::package::unpack_new(&self.mods_dir);
        for e in refused {
            self.toast(&format!("Mod non installé, {e}"));
        }
        // Contenu nouveau ou remplacé : l'ancien accord ne vaut plus.
        for id in &unpacked {
            let _ = self.db.set_setting(&format!("mod_enabled:{id}"), "0");
            let _ = self.db.set_setting(&format!("mod_exec_ok:{id}"), "0");
        }
        {
            let get = |k: &str| self.db.get_setting(k).ok().flatten();
            self.mods.borrow_mut().load_dir(&self.mods_dir, &get);
        }
        for r in self.mods.borrow().rows().iter().filter(|r| !r.enabled && unpacked.contains(&r.file)) {
            self.toast(&format!("Mod installé : {}. Activez-le dans Paramètres > Mods.", r.name));
        }
        self.mods_refresh_ui();
        self.mods_event(ModEvent::Start);
    }

    /// Envoie un événement aux mods puis applique ce qu'ils demandent. La profondeur est limitée :
    /// un mod qui relance la lecture depuis `on_track_start` ne peut pas boucler indéfiniment.
    pub(super) fn mods_event(&self, ev: ModEvent) {
        if self.mods_depth.get() >= 2 {
            return;
        }
        self.mods_depth.set(self.mods_depth.get() + 1);
        let out = self.mods.borrow_mut().dispatch(&ev);
        self.mods_apply(out);
        self.mods_depth.set(self.mods_depth.get() - 1);
    }

    fn mods_with_current(&self, make: impl FnOnce(TrackInfo) -> ModEvent) {
        let info = self.play.borrow().current.as_ref().map(track_info);
        if let Some(info) = info {
            self.mods_event(make(info));
        }
    }

    pub(super) fn mods_on_track_start(&self) {
        self.mods_with_current(ModEvent::TrackStart);
    }

    pub(super) fn mods_on_track_end(&self) {
        self.mods_with_current(ModEvent::TrackEnd);
    }

    pub(super) fn mods_on_pause(&self) {
        self.mods_with_current(ModEvent::Pause);
    }

    pub(super) fn mods_on_resume(&self) {
        self.mods_with_current(ModEvent::Resume);
    }

    pub(super) fn mods_on_favorite(&self, id: i64, favorite: bool) {
        let info = self.state.borrow().all.iter().find(|t| t.id == id).map(track_info);
        if let Some(info) = info {
            self.mods_event(ModEvent::Favorite(info, favorite));
        }
    }

    /// Une fois par seconde pendant la lecture.
    pub(super) fn mods_tick(&self) {
        // Résultats des programmes lancés par les mods (à chaque image, c'est léger).
        let done = self.mods.borrow_mut().poll();
        self.mods_apply(done);
        let now = Instant::now();
        if now.duration_since(self.mods_tick_at.get()) < Duration::from_secs(1) {
            return;
        }
        self.mods_tick_at.set(now);
        let (playing, pos, dur) = {
            let p = self.play.borrow();
            let dur = p.current.as_ref().map(|t| t.duration_secs).unwrap_or(0);
            (p.active && !p.paused, p.position, dur)
        };
        if playing {
            self.mods_event(ModEvent::Tick(pos.as_secs_f64(), dur as f64));
        }
    }

    fn mods_apply(&self, out: ModOutput) {
        for (key, value) in &out.stores {
            let _ = self.db.set_setting(key, value);
        }
        for action in out.actions {
            match action {
                ModAction::Toast(t) => self.toast(&t),
                ModAction::PlayPause => self.toggle_play_pause(),
                ModAction::Next => self.next(),
                ModAction::Previous => self.previous(),
                ModAction::Seek(s) => self.seek(s),
                ModAction::SetVolume(v) => {
                    let v = v.clamp(0.0, 5.0) as f32;
                    if let Some(ui) = self.ui.upgrade() {
                        ui.global::<PlayerState>().set_volume(v);
                    }
                    self.set_volume(v);
                }
                ModAction::ToggleFavorite => self.toggle_favorite_current(),
                ModAction::Accent(r, g, b) => {
                    self.mod_accent.set(true);
                    self.mods_set_accent(r, g, b)
                }
                ModAction::PickImage(index) => self.mods_pick_image(index),
                ModAction::AddTrack { path, title, artist, album, cover } => {
                    self.mods_add_track(&path, &title, &artist, &album, &cover)
                }
            }
        }
        if out.buttons_changed {
            self.mods_refresh_ui();
        } else if out.progress_changed {
            self.mods_refresh_progress();
        }
    }

    /// Rafraîchit seulement la progression (appelé souvent pendant un téléchargement).
    fn mods_refresh_progress(&self) {
        let progress = self.mods.borrow().page_progress();
        let Some(ui) = self.ui.upgrade() else { return };
        let ps = ui.global::<ModPageState>();
        match progress {
            Some(p) => {
                ps.set_progress_visible(true);
                ps.set_progress(p.fraction);
                ps.set_progress_title(p.title.into());
                ps.set_progress_detail(p.detail.into());
            }
            None => ps.set_progress_visible(false),
        }
    }

    /// Choix d'une image (jaquette) pour un champ de la page du mod.
    fn mods_pick_image(&self, index: usize) {
        let Some(path) = rfd::FileDialog::new().add_filter("Image", &["jpg", "jpeg", "png"]).pick_file()
        else {
            return;
        };
        self.mods.borrow_mut().set_page_value_at(index, path.to_string_lossy().into_owned());
        self.mods_refresh_ui();
    }

    /// Range une musique téléchargée (tags, nom, dossier) puis relance l'analyse de la bibliothèque.
    fn mods_add_track(&self, path: &str, title: &str, artist: &str, album: &str, cover: &str) {
        let library = self.db.tracks().unwrap_or_default();
        if crate::library::tags::deja_present(Path::new(path), library.iter().map(|t| t.path.as_str())) {
            self.toast("Refusé : ce fichier est déjà dans votre bibliothèque, un mod ne peut pas le modifier.");
            return;
        }
        let cover_path = (!cover.is_empty()).then(|| PathBuf::from(cover));
        let tags = crate::library::tags::TrackTags { title, artist, album, cover: cover_path.as_deref() };
        match crate::library::tags::importer(&PathBuf::from(path), &tags) {
            Ok(dst) => {
                if let Some(dir) = dst.parent() {
                    let _ = self.db.add_folder(&dir.to_string_lossy());
                }
                self.start_scan();
                let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.toast(&format!("Ajouté à la bibliothèque : {name}"));
            }
            Err(e) => self.toast(&e),
        }
    }

    fn mods_run_page_button(&self, index: usize) {
        let out = self.mods.borrow_mut().run_page_button(index);
        self.mods_apply(out);
        self.mods_refresh_ui();
    }

    /// Couleur d'accent personnalisée (non sauvegardée : le mod la réapplique à chaque démarrage).
    fn mods_set_accent(&self, r: u8, g: u8, b: u8) {
        let color = slint::Color::from_rgb_u8(r, g, b);
        if let Some(ui) = self.ui.upgrade() {
            let t = ui.global::<Theme>();
            t.set_palette_index(-1);
            t.set_custom_active(false);
            t.set_accent(color);
        }
        if let Some(mini) = self.mini.upgrade() {
            mini.global::<Theme>().set_accent(color);
        }
    }

    pub(super) fn mods_refresh_ui(&self) {
        let (rows, buttons, inputs) = {
            let mgr = self.mods.borrow();
            let rows: Vec<ModRow> = mgr
                .rows()
                .into_iter()
                .map(|r| ModRow {
                    name: r.name.into(),
                    version: r.version.into(),
                    author: r.author.into(),
                    description: r.description.into(),
                    enabled: r.enabled,
                    error: r.error.into(),
                })
                .collect();
            let buttons: Vec<ModButton> = mgr
                .buttons()
                .into_iter()
                .map(|b| ModButton { mod_name: b.mod_name.into(), label: b.label.into() })
                .collect();
            let inputs: Vec<ModInput> = mgr
                .inputs()
                .into_iter()
                .map(|i| ModInput { mod_name: i.mod_name.into(), label: i.label.into() })
                .collect();
            (rows, buttons, inputs)
        };
        self.mod_rows.set_vec(rows);
        self.mod_buttons.set_vec(buttons);
        self.mod_inputs.set_vec(inputs);
        // Page du mod (entrée de menu) : visible seulement si un mod actif en déclare une.
        // Dossier de destination : choisi parmi les dossiers de la bibliothèque (le premier par défaut).
        let folders: Vec<String> =
            self.db.folders().unwrap_or_default().into_iter().filter(|f| std::path::Path::new(f).is_dir()).collect();
        let current = self.mods.borrow().page_info();
        if let Some(f) = current.as_ref().and_then(|info| info.fields.iter().find(|f| f.folder)) {
            if !folders.contains(&f.value) {
                // Le dernier dossier choisi, sinon le premier de la bibliothèque.
                let saved = self.db.get_setting("mod_folder").ok().flatten().filter(|s| folders.contains(s));
                let first = saved.or_else(|| folders.first().cloned()).unwrap_or_default();
                if first != f.value {
                    self.mods.borrow_mut().set_page_value_at(f.index, first);
                }
            }
        }
        let page = self.mods.borrow().page_info();
        if let Some(ui) = self.ui.upgrade() {
            let ps = ui.global::<ModPageState>();
            match page {
                Some(p) => {
                    ps.set_visible(true);
                    ps.set_title(p.title.into());
                    ps.set_hint(p.hint.into());
                    ps.set_status(p.status.into());
                    // Le premier champ texte est le champ principal (le lien) ; les images vont à part.
                    let mut main: Option<ModPageField> = None;
                    let mut folder: Option<(i32, String, String)> = None;
                    let (mut texts, mut images) = (Vec::new(), Vec::new());
                    for f in p.fields {
                        if f.folder {
                            folder = Some((f.index as i32, f.label, f.value));
                            continue;
                        }
                        let preview = (f.image && !f.value.is_empty())
                            .then(|| slint::Image::load_from_path(std::path::Path::new(&f.value)).ok())
                            .flatten();
                        let field = ModPageField {
                            index: f.index as i32,
                            label: f.label.into(),
                            value: f.value.into(),
                            has_preview: preview.is_some(),
                            preview: preview.unwrap_or_default(),
                        };
                        if f.image {
                            images.push(field);
                        } else if main.is_none() {
                            main = Some(field);
                        } else {
                            texts.push(field);
                        }
                    }
                    ps.set_has_folder(folder.is_some());
                    if let Some((index, label, value)) = folder {
                        ps.set_folder_index(index);
                        ps.set_folder_label(label.into());
                        ps.set_folder_selected(value.into());
                    }
                    let options: Vec<SharedString> = folders.iter().map(|f| SharedString::from(f.as_str())).collect();
                    ps.set_folder_options(ModelRc::new(VecModel::from(options)));
                    ps.set_has_main(main.is_some());
                    ps.set_main(main.unwrap_or_default());
                    ps.set_texts(ModelRc::new(VecModel::from(texts)));
                    ps.set_images(ModelRc::new(VecModel::from(images)));
                    let (mut primary, mut secondary) = (Vec::new(), Vec::new());
                    for b in p.buttons {
                        let button = ModPageButton { index: b.index as i32, label: b.label.into() };
                        if b.primary {
                            primary.push(button);
                        } else {
                            secondary.push(button);
                        }
                    }
                    ps.set_primary(ModelRc::new(VecModel::from(primary)));
                    ps.set_secondary(ModelRc::new(VecModel::from(secondary)));
                }
                None => ps.set_visible(false),
            }
        }
        self.mods_refresh_progress();
        // Les choix déjà faits sont conservés quand la liste des menus est reconstruite.
        let previous: Vec<(String, String, i32)> = (0..self.mod_player_menus.row_count())
            .filter_map(|i| self.mod_player_menus.row_data(i))
            .map(|m| (m.mod_name.to_string(), m.label.to_string(), m.selected))
            .collect();
        let pm: Vec<ModMenu> = self
            .mods
            .borrow()
            .player_menus()
            .into_iter()
            .map(|m| ModMenu {
                selected: previous
                    .iter()
                    .find(|(n, l, _)| *n == m.mod_name && *l == m.label)
                    .map(|(_, _, s)| *s)
                    .filter(|s| usize::try_from(*s).map(|s| s < m.options.len()).unwrap_or(false))
                    .unwrap_or(0),
                label: m.label.into(),
                options: ModelRc::new(VecModel::from(
                    m.options.iter().map(|o| SharedString::from(o.as_str())).collect::<Vec<_>>(),
                )),
                mod_name: m.mod_name.into(),
            })
            .collect();
        self.mod_player_menus.set_vec(pm);
    }

    fn mods_toggle(&self, index: usize) {
        let Some(row) = self.mods.borrow().rows().into_iter().nth(index) else { return };
        let now_enabled = !row.enabled;
        if now_enabled && row.exec {
            let key = format!("mod_exec_ok:{}", row.file);
            if self.db.get_setting(&key).ok().flatten().as_deref() != Some("1") {
                if !confirm_mod(&row) {
                    self.mods_refresh_ui();
                    return;
                }
                let _ = self.db.set_setting(&key, "1");
            }
        }
        let file = row.file;
        if !now_enabled {
            self.mods_restore_accent();
        }
        let _ = self.db.set_setting(&format!("mod_enabled:{file}"), if now_enabled { "1" } else { "0" });
        let out = self.mods.borrow_mut().set_enabled(index, now_enabled);
        self.mods_apply(out);
        self.mods_refresh_ui();
    }

    fn mods_run_input(&self, index: usize, text: &str) {
        let out = self.mods.borrow_mut().run_input(index, text);
        self.mods_apply(out);
        self.mods_refresh_ui();
    }

    fn mods_run_button(&self, index: usize) {
        let out = self.mods.borrow_mut().run_button(index);
        self.mods_apply(out);
        self.mods_refresh_ui();
    }

    fn mods_run_player_menu(&self, menu: usize, option: usize) {
        let out = self.mods.borrow_mut().run_player_menu(menu, option);
        self.mods_apply(out);
        if let Some(mut row) = self.mod_player_menus.row_data(menu) {
            row.selected = option as i32;
            self.mod_player_menus.set_row_data(menu, row);
        }
        self.mods_refresh_ui();
    }

    fn mods_install(&self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Mod Spodeeze (.spmod, .rhai)", &["spmod", "rhai"]).pick_file()
        else {
            return;
        };
        self.mods_install_path(&path);
    }

    /// Installe un mod (`.spmod` ou `.rhai`) depuis un chemin : bouton Installer ou glisser-déposer.
    fn mods_install_path(&self, path: &std::path::Path) {
        match mods::samples::install(path, &self.mods_dir) {
            Ok(file) => {
                // Le contenu a changé : l'ancien accord ne vaut plus, on redemande.
                let _ = self.db.set_setting(&format!("mod_enabled:{file}"), "0");
                let _ = self.db.set_setting(&format!("mod_exec_ok:{file}"), "0");
                self.mods_reload();
                let row = self.mods.borrow().rows().into_iter().enumerate().find(|(_, r)| r.file == file);
                let Some((index, row)) = row else { return };
                if confirm_mod(&row) {
                    let _ = self.db.set_setting(&format!("mod_exec_ok:{file}"), "1");
                    self.mods_toggle(index);
                    self.toast(&format!("Mod activé : {}", row.name));
                } else {
                    self.toast(&format!("Mod installé mais désactivé : {}", row.name));
                }
            }
            Err(e) => self.toast(&e),
        }
    }

    /// Fichier ou dossier déposé sur la fenêtre : un mod s'installe, un dossier de musique s'ajoute.
    pub(super) fn handle_dropped(&self, path: &std::path::Path) {
        if path.is_dir() {
            match self.db.add_folder(&path.to_string_lossy()) {
                Ok(()) => {
                    self.reload();
                    self.start_scan();
                    self.toast(&format!("Dossier ajouté : {}", path.display()));
                }
                Err(e) => self.toast(&format!("Ajout du dossier impossible : {e}")),
            }
            return;
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "spmod" | "rhai" => {
                // La question est posée après le dépôt, pas pendant.
                let (weak, path) = (self.ui.clone(), path.to_path_buf());
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<SettingsState>().invoke_mods_install_dropped(path.to_string_lossy().as_ref().into());
                    }
                });
            }
            _ => self.toast("Déposez un dossier de musique pour l'ajouter, ou un mod .spmod pour l'installer."),
        }
    }

    /// Mode développeur : exporte un mod installé (dossier ou .rhai) en paquet `.spmod`.
    fn mods_dev_export(&self, index: usize) {
        let Some(row) = self.mods.borrow().rows().into_iter().nth(index) else { return };
        let src = self.mods_dir.join(&row.file);
        let stem = std::path::Path::new(&row.file)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "mod".into());
        self.dev_pack(&src, &stem);
    }

    /// Mode développeur : choisit un dossier de mod quelconque et le transforme en `.spmod`.
    fn mods_dev_pack_folder(&self) {
        let Some(dir) = rfd::FileDialog::new().set_title("Dossier du mod (contenant mod.rhai)").pick_folder() else {
            return;
        };
        let stem = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mod".into());
        self.dev_pack(&dir, &stem);
    }

    fn dev_pack(&self, src: &std::path::Path, stem: &str) {
        let Some(dest) = rfd::FileDialog::new()
            .set_title("Enregistrer le paquet")
            .add_filter("Paquet de mod Spodeeze (.spmod)", &["spmod"])
            .set_file_name(format!("{stem}.spmod"))
            .save_file()
        else {
            return;
        };
        let dest = if mods::package::is_package(&dest) { dest } else { dest.with_extension(mods::package::EXT) };
        match mods::package::pack(src, &dest) {
            Ok(()) => self.toast(&format!("Paquet créé : {}", dest.display())),
            Err(e) => self.toast(&e),
        }
    }

    /// Mode développeur : crée un mod modèle prêt à modifier, puis ouvre son dossier.
    fn mods_dev_new(&self) {
        let _ = std::fs::create_dir_all(&self.mods_dir);
        let mut n = 1;
        let dir = loop {
            let name = if n == 1 { "mon-mod".to_string() } else { format!("mon-mod-{n}") };
            let d = self.mods_dir.join(name);
            if !d.exists() {
                break d;
            }
            n += 1;
        };
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(dir.join("mod.rhai"), mods::samples::TEMPLATE).is_err() {
            self.toast("Création du mod impossible.");
            return;
        }
        self.mods_reload();
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
        self.toast("Mod modèle créé : modifiez mod.rhai, activez-le, puis exportez-le en .spmod");
    }


    fn mods_open_folder(&self) {
        mods::samples::ensure_dir(&self.mods_dir);
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer").arg(&self.mods_dir).spawn();
        }
    }
}

/// Demande l'accord de l'utilisateur, en disant ce que le mod pourra faire.
fn confirm_mod(row: &mods::ModRowInfo) -> bool {
    let power = if row.exec {
        "ATTENTION : ce mod peut LANCER DES PROGRAMMES sur votre ordinateur, sans limite. \
         N'acceptez que si vous faites confiance à la personne qui vous l'a donné."
    } else {
        "Ce mod peut commander la lecture, changer l'apparence et, avec un formulaire, \
         ranger des musiques nouvellement téléchargées."
    };
    let author = if row.author.is_empty() { "inconnu" } else { row.author.as_str() };
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Activer ce mod ?")
        .set_description(format!("{} (auteur : {author})\n\n{power}", row.name))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

/// Branche les modèles et les boutons des Paramètres > Mods.
pub(super) fn wire(ctx: &Rc<Ctx>, ui: &MainWindow) {
    let ss = ui.global::<SettingsState>();
    ss.set_mods(ModelRc::from(ctx.mod_rows.clone()));
    ss.set_mod_buttons(ModelRc::from(ctx.mod_buttons.clone()));
    ss.on_mods_open_folder({
        let ctx = ctx.clone();
        move || ctx.mods_open_folder()
    });
    ss.on_mods_reload({
        let ctx = ctx.clone();
        move || {
            ctx.mods_reload();
            ctx.toast("Mods rechargés");
        }
    });
    ss.on_dev_export({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_dev_export(i);
            }
        }
    });
    ss.on_dev_pack_folder({
        let ctx = ctx.clone();
        move || ctx.mods_dev_pack_folder()
    });
    ss.on_dev_new_mod({
        let ctx = ctx.clone();
        move || ctx.mods_dev_new()
    });
    ss.on_dev_open_doc({
        let ctx = ctx.clone();
        move || {
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("explorer").arg(ctx.mods_dir.join("LISEZMOI.txt")).spawn();
            }
        }
    });
    ss.set_dev_mode(ctx.db.get_setting("dev_mode").ok().flatten().map(|v| v == "1").unwrap_or(false));
    ss.on_dev_mode_toggled({
        let ctx = ctx.clone();
        move |on| {
            let _ = ctx.db.set_setting("dev_mode", if on { "1" } else { "0" });
        }
    });
    ss.on_mods_install_dropped({
        let ctx = ctx.clone();
        move |path| ctx.mods_install_path(std::path::Path::new(path.as_str()))
    });
    ss.on_mods_install({
        let ctx = ctx.clone();
        move || ctx.mods_install()
    });
    ss.on_mod_toggled({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_toggle(i);
            }
        }
    });
    ss.on_mod_button_clicked({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_run_button(i);
            }
        }
    });
    ss.set_mod_inputs(ModelRc::from(ctx.mod_inputs.clone()));
    let ps = ui.global::<ModPageState>();
    ps.on_edited({
        let ctx = ctx.clone();
        move |i, text| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods.borrow_mut().set_page_value_at(i, text.to_string());
            }
        }
    });
    ps.on_button_clicked({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_run_page_button(i);
            }
        }
    });
    ps.on_pick_image({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_pick_image(i);
            }
        }
    });
    ps.on_choose_folder({
        let ctx = ctx.clone();
        move |i, path| {
            // Seuls les dossiers surveillés par la bibliothèque sont acceptés.
            let allowed = ctx.db.folders().unwrap_or_default().iter().any(|f| f.as_str() == path.as_str());
            if let (Ok(i), true) = (usize::try_from(i), allowed) {
                let _ = ctx.db.set_setting("mod_folder", path.as_str());
                ctx.mods.borrow_mut().set_page_value_at(i, path.to_string());
                ctx.mods_refresh_ui();
            }
        }
    });
    ps.on_clear_image({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods.borrow_mut().set_page_value_at(i, String::new());
                ctx.mods_refresh_ui();
            }
        }
    });
    ss.on_mod_input_submitted({
        let ctx = ctx.clone();
        move |i, text| {
            if let Ok(i) = usize::try_from(i) {
                ctx.mods_run_input(i, text.as_str());
            }
        }
    });
}

/// Branche les boutons ajoutés à la barre du lecteur par les mods.
pub(super) fn wire_player(ctx: &Rc<Ctx>, ui: &MainWindow) {
    let ps = ui.global::<PlayerState>();
    ps.set_mod_menus(ModelRc::from(ctx.mod_player_menus.clone()));
    ps.on_mod_menu_selected({
        let ctx = ctx.clone();
        move |menu, option| {
            if let (Ok(menu), Ok(option)) = (usize::try_from(menu), usize::try_from(option)) {
                ctx.mods_run_player_menu(menu, option);
            }
        }
    });
}
