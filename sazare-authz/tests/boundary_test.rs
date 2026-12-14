//! The crate stands without the server (design/smart-authorization.md, §4):
//! it depends on no other crate of the workspace.

#[test]
fn the_crate_depends_on_no_other_sazare_crate() {
    let manifest = include_str!("../Cargo.toml");
    let named: Vec<&str> = manifest
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter(|line| line.contains("sazare-") && !line.starts_with("name = "))
        .collect();
    assert!(named.is_empty(), "sazare-authz's Cargo.toml names another crate of the workspace: {named:?}");
    assert!(manifest.contains("name = \"sazare-authz\""), "not this crate's manifest");
}
