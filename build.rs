//! Met l'icône de l'application dans le .exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut ressources = winresource::WindowsResource::new();
    ressources.set_icon_with_id("assets/icon.ico", "1"); // même numéro que ICONE_DU_EXE (src/ui/mod.rs)
    ressources.compile().expect("icône de l'application");
}
