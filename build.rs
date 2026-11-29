//! Recursos do executável Windows: ícone, versão (FileVersion/ProductVersion =
//! versão do Cargo.toml) e manifesto (DPI por monitor v2, Common Controls 6,
//! Windows 10/11, sem elevação).

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/ytmusic-rs.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set_manifest_file("assets/ytmusic-rs.manifest")
        .set("ProductName", "ytmusic-rs")
        .set("FileDescription", "ytmusic-rs - cliente desktop do YouTube Music")
        .set("InternalName", "ytmusic-rs")
        .set("OriginalFilename", "ytmusic-rs.exe")
        .set("LegalCopyright", "Apache License 2.0")
        .set("Comments", "Independent project, not affiliated with Google or YouTube.")
        .set("FileVersion", version)
        .set("ProductVersion", version)
        // Strings em ASCII: o rc.exe lê o .rc gerado na página de código ANSI.
        .set_language(0x0416); // pt-BR
    if let Err(e) = res.compile() {
        // Sem o rc.exe (Windows SDK) o app compila e funciona, só sem ícone/metadados.
        println!("cargo:warning=recursos do Windows não embutidos: {e}");
    }
}
