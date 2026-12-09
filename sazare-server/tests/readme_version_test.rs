//! The README names the version being released: the image tags in its
//! examples and the Docker tags line. A release commit changes them with the
//! version (CLAUDE.md); this fails the commit that doesn't. (The `docker run`
//! example named 0.27 from v0.27.0 through v0.32.5, through five minor
//! releases whose release commits each changed the README.)

fn readme() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../README.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every `ghcr.io/fu-foo/fhir-sazare:<tag>` naming a version names this
/// minor one, `X.Y`: an example names neither a patch (`X.Y.Z`, left behind
/// by the next) nor a major version alone (`X`, which moves on to the next
/// minor release, whose changes in behavior UPGRADING lists, unread).
/// `latest` and `edge` name no version and aren't checked.
#[test]
fn the_readme_s_image_tags_name_this_minor_version() {
    let version = env!("CARGO_PKG_VERSION");
    let minor: String = version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    let readme = readme();
    let marker = "ghcr.io/fu-foo/fhir-sazare:";
    let tags: Vec<&str> = readme
        .match_indices(marker)
        .map(|(i, _)| {
            let rest = &readme[i + marker.len()..];
            &rest[..rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(rest.len())]
        })
        .filter(|tag| tag.starts_with(|c: char| c.is_ascii_digit()))
        .collect();
    assert!(!tags.is_empty(), "the README names no versioned image: has the example moved?");
    for tag in tags {
        assert_eq!(tag, minor, "README names the image ghcr.io/fu-foo/fhir-sazare:{tag}: an example names the minor \
             version, {minor} (this is {version})");
    }
}

/// The Docker tags line names this release: `X.Y` the newest `X.Y.x`,
/// `X.Y.Z` exactly that release.
#[test]
fn the_readme_s_tags_line_names_this_release() {
    let version = env!("CARGO_PKG_VERSION");
    let minor: String = version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    let readme = readme().split_whitespace().collect::<Vec<_>>().join(" ");
    let said = format!("`{minor}` the newest {minor}.x, `{version}` exactly that release");
    assert!(readme.contains(&said), "the README's Docker tags line should say: {said}");
}
