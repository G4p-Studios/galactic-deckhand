//! Embeds the manifest wxWidgets needs (version 6 common controls and
//! per-monitor DPI awareness), version details, which Explorer shows and the
//! installer reads, and the key that updates are checked with. Also puts the
//! sounds beside the program, where it looks for them.

use std::path::Path;

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("GalacticDeckhand"))
            .expect("embed manifest");
        let mut details = winresource::WindowsResource::new();
        details
            .set("ProductName", "Galactic Deckhand")
            .set("FileDescription", "Galactic Deckhand")
            .set("CompanyName", "G4p Studios")
            .set("LegalCopyright", "Copyright (c) 2026 Alex Chapman");
        details.compile().expect("version details");
    }
    // The second line of minisign's public key file is the key itself.
    println!("cargo:rerun-if-changed=../../installer/minisign.pub");
    let key = std::fs::read_to_string("../../installer/minisign.pub").unwrap_or_default();
    println!("cargo:rustc-env=DECKHAND_UPDATE_KEY={}", key.lines().nth(1).unwrap_or("").trim());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../sounds");
    let out = std::env::var_os("OUT_DIR").expect("OUT_DIR");
    // The program goes in the folder named after the profile.
    let profile = std::env::var("PROFILE").expect("PROFILE");
    if let Some(folder) = Path::new(&out)
        .ancestors()
        .find(|folder| folder.file_name().is_some_and(|name| name == profile.as_str()))
    {
        copy_folder("../../sounds".as_ref(), &folder.join("sounds")).expect("sounds");
    }
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
