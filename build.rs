fn main() {
    // Style "fluent-dark" pour les widgets standard (listes déroulantes, interrupteur...).
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config)
        .expect("échec de la compilation de l'interface Slint");

    // Icône et informations de l'exécutable Windows. Non bloquant : si l'outil de
    // ressources (rc.exe) est introuvable, l'application se compile quand même.
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/icons/spodeeze.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icons/spodeeze.ico");
        res.set("ProductName", "Spodeeze");
        res.set("FileDescription", "Spodeeze - lecteur musical");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Icone de l'executable non integree : {e}");
        }
    }
}
