//! Embeds the manifest wxWidgets needs (version 6 common controls and
//! per-monitor DPI awareness), and puts the sounds beside the program, where
//! it looks for them.

use std::path::Path;

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("GalacticDeckhand"))
            .expect("embed manifest");
    }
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
