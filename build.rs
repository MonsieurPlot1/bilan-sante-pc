//! Met l'icône de l'application dans le .exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut ressources = winresource::WindowsResource::new();
    ressources.set_icon("assets/icon.ico");
    ressources.compile().expect("icône de l'application");
}
