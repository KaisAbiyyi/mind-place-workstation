//! MPW never touches what a provider keeps for a login (`MPW-WP25` P3).

use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if !["target", "node_modules", "dist"]
                .iter()
                .any(|skip| name == *skip)
            {
                sources(&path, found);
            }
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ["rs", "ts", "js", "mjs"].contains(&ext))
        {
            found.push(path);
        }
    }
}

#[test]
fn no_source_reads_a_credential_file_or_the_system_store() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["crates", "ui", "app"] {
        sources(&root.join(dir), &mut files);
    }
    assert!(files.len() > 50);
    // Written in pieces, so this file does not name them itself.
    let forbidden = [
        [".creden", "tials"].concat(),
        ["credentials", ".json"].concat(),
        ["key", "ring"].concat(),
        ["Cred", "Read"].concat(),
        ["find-generic", "-password"].concat(),
    ];
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for word in &forbidden {
            assert!(!text.contains(word.as_str()), "{}: {word}", file.display());
        }
    }
}
