//! The Omnigraph release Studio is pinned to, for tests: one source, the tag the workspace
//! links `omnigraph-compiler` at (`Cargo.toml`). The contract document (`openapi/omnigraph-X.json`)
//! is the one for that release; a bump of the tag without the document, or the reverse, fails
//! here, and `script/check-pins.py` checks the prose that names it.

use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The release in `omnigraph-compiler`'s tag, without the `v`.
pub fn release() -> String {
    let manifest = std::fs::read_to_string(root().join("../../Cargo.toml")).expect("Cargo.toml");
    let line = manifest
        .lines()
        .find(|line| line.starts_with("omnigraph-compiler"))
        .expect("the workspace links omnigraph-compiler");
    let tag = line
        .split("tag = \"v")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("omnigraph-compiler is pinned by a tag");
    tag.to_owned()
}

/// The pinned release's OpenAPI document.
pub fn document() -> String {
    let release = release();
    std::fs::read_to_string(root().join(format!("openapi/omnigraph-{release}.json")))
        .unwrap_or_else(|e| panic!("openapi/omnigraph-{release}.json for the pinned tag: {e}"))
}

#[test]
fn the_document_is_the_pinned_releases_and_the_only_one() {
    let release = release();
    let document: serde_json::Value = serde_json::from_str(&document()).unwrap();
    assert_eq!(document["info"]["version"], release.as_str());
    let files: Vec<_> = std::fs::read_dir(root().join("openapi"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files, [format!("omnigraph-{release}.json")]);
}
