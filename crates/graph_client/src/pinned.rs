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

/// The oldest supported release's document, parsed, kept to check that Studio reads what that
/// server still sends (`openapi/floor/`).
pub fn floor_document() -> serde_json::Value {
    let text = std::fs::read_to_string(root().join("openapi/floor/omnigraph-0.14.0.json"))
        .expect("the floor release's document");
    // The file is named for the floor, and says it is: `graph_store::compat::FLOOR` owns the
    // number (the document's own version is checked against it by `script/check-compat-docs.py`).
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(document["info"]["version"], "0.14.0");
    document
}

/// The document of the Omnigraph commit that introduced contract 1 (`openapi/contract-1/`): the
/// tip of omnigraph#1813 on `main`'s #1796, which no release carries yet. Not a pin: the
/// workspace still links `omnigraph-compiler` at the release (spec 065).
pub fn contract_1_document() -> serde_json::Value {
    let text = std::fs::read_to_string(root().join("openapi/contract-1/omnigraph-0ed1c735.json"))
        .expect("the contract 1 document");
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(document["info"]["version"], "0.19.0");
    document
}

#[test]
fn the_document_is_the_pinned_releases_and_the_only_one() {
    let release = release();
    let document: serde_json::Value = serde_json::from_str(&document()).unwrap();
    assert_eq!(document["info"]["version"], release.as_str());
    let files: Vec<_> = std::fs::read_dir(root().join("openapi"))
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_file())
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files, [format!("omnigraph-{release}.json")]);
}
