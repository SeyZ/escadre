use std::path::Path;

/// `schema.json` ships with the binary and must match the config shape the validator uses.
/// Rewrite it with `ESCADRE_UPDATE_SCHEMA=1 cargo test -p escadre schema`.
#[test]
fn ships_an_up_to_date_schema() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema.json");
    let expected =
        serde_json::to_string_pretty(&escadre_core::config_json_schema()).unwrap() + "\n";
    if std::env::var_os("ESCADRE_UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, &expected).unwrap();
    }
    let actual = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "crates/escadre/schema.json is out of date: rerun with ESCADRE_UPDATE_SCHEMA=1"
    );
    let schema: serde_json::Value = serde_json::from_str(&actual).unwrap();
    assert!(schema["properties"]["agents"].is_object());
}
