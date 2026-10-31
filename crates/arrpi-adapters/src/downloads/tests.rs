//! Signatures, expiry, permission revocation and path mapping never trust caller paths.
use super::*;
use std::collections::BTreeSet;
fn client(key: &str) -> arrpi_core::config::Client {
    serde_json::from_value(
        serde_json::json!({"name":"operator","key":key,"permissions":["movies:library-download"]}),
    )
    .expect("client")
}

fn issuer() -> Issuer {
    Issuer::new(
        Policy {
            base_url: "https://example.test/downloads/".into(),
            key: "fake-download-key-00000000000000000000000000000000"
                .to_owned()
                .into(),
            ttl_seconds: 60,
            roots: [("/data/media/".into(), "/_files/".into())].into(),
        },
        || 1000,
        &[client("fake-client-key-000000000000000000000000000000")],
    )
    .expect("policy")
}

fn file() -> MediaFile {
    MediaFile {
        id: 9,
        path: "/data/media/movies/Fictional Ä Film/Part & \"movie\".mkv".into(),
        size_bytes: 1_234_567_890,
    }
}

fn target() -> Target {
    Target {
        source: "movies".into(),
        item_id: 7,
        episode_id: None,
        expires_in_seconds: None,
    }
}

fn principal() -> Principal {
    Principal {
        name: "operator".into(),
        permissions: BTreeSet::from(["movies:library-download".into()]),
        binding: None,
        tracking: None,
    }
}

fn token(link: &Link) -> &str {
    link.url
        .strip_prefix("https://example.test/downloads/")
        .expect("prefix")
}

#[test]
fn signed_link_is_file_scoped_without_paths_or_account_credentials() {
    let issuer = issuer();
    let file = file();
    let link = issuer.issue("operator", target(), &file).expect("link");

    assert_eq!(link.size_bytes, file.size_bytes);
    assert_eq!(link.filename, "Part & \"movie\".mkv");
    let grant = issuer.verify(token(&link)).expect("grant");

    assert_eq!(
        issuer
            .delivery(&grant, &principal(), &file)
            .expect("internal"),
        "/_files/movies/Fictional%20%C3%84%20Film/Part%20%26%20%22movie%22%2Emkv"
    );
    let serialized = serde_json::to_string(&link).expect("public link");

    assert!(!serialized.contains("/data/"));
    assert!(!format!("{issuer:?} {link:?} {file:?}").contains("fake-download-key"));
}

#[test]
fn expired_modified_and_rotated_links_are_refused() {
    let issuer = issuer();
    let link = issuer.issue("operator", target(), &file()).expect("link");
    let mut changed = token(&link).as_bytes().to_vec();

    changed[0] = if changed[0] == b'A' { b'B' } else { b'A' };
    issuer
        .verify(std::str::from_utf8(&changed).expect("ASCII"))
        .expect_err("modified signature");
    let mut expired = super::tests::issuer();

    expired.now = || 1060;
    expired.verify(token(&link)).expect_err("unauthorized link");
    let mut rotated = super::tests::issuer();

    rotated.policy.key = "different-key-000000000000000000000000000000000"
        .to_owned()
        .into();
    rotated.verify(token(&link)).expect_err("unauthorized link");
    issuer
        .verify(&"x".repeat(4097))
        .expect_err("unauthorized link");
}

#[test]
fn replacements_and_revoked_clients_cannot_use_old_links() {
    let issuer = issuer();
    let link = issuer.issue("operator", target(), &file()).expect("link");
    let grant = issuer.verify(token(&link)).expect("grant");

    for kind in 0..3 {
        let mut replaced = file();

        match kind {
            0 => replaced.id += 1,
            1 => replaced.size_bytes += 1,
            _ => replaced.path.push('x'),
        }

        issuer
            .delivery(&grant, &principal(), &replaced)
            .expect_err("replacement");
    }

    let mut revoked = principal();

    revoked.permissions.clear();
    issuer
        .delivery(&grant, &revoked, &file())
        .expect_err("unauthorized link");
    let mut other = principal();

    other.name = "other".into();
    issuer
        .delivery(&grant, &other, &file())
        .expect_err("unauthorized link");
}

#[test]
fn traversal_prefix_confusion_and_header_injection_are_refused() {
    let issuer = issuer();

    for path in [
        "/data/media/../secret",
        "/data/media2/file.mkv",
        "/data/media/./file.mkv",
        "/data/media//file.mkv",
        "/data/media/file\r\nX-Evil: yes",
        "/data/media/",
        "/etc/passwd",
        "/data/media/dir\\file.mkv",
    ] {
        assert!(issuer.internal_uri(path).is_err(), "{path:?}");
    }

    assert_eq!(
        issuer
            .internal_uri("/data/media/%2e%2e/%2f.mkv")
            .expect("literal percent filename"),
        "/_files/%252e%252e/%252f%2Emkv"
    );

    for root in ["/", "/data/media", "/data/../", "/data//"] {
        let mut policy = issuer.policy.clone();

        policy.roots = [(root.into(), "/_files/".into())].into();
        assert!(policy.validate().is_err());
    }
}

#[test]
fn link_lifetime_can_only_be_shortened() {
    let issuer = issuer();
    let mut target = target();

    target.expires_in_seconds = Some(1);
    let link = issuer
        .issue("operator", target.clone(), &file())
        .expect("short link");
    let mut expired = super::tests::issuer();

    expired.now = || 1001;
    expired.verify(token(&link)).expect_err("shortened expiry");

    for seconds in [0, 61, 86401] {
        target.expires_in_seconds = Some(seconds);
        issuer
            .issue("operator", target.clone(), &file())
            .expect_err("invalid lifetime");
    }
}

#[test]
fn rotating_or_recreating_a_client_does_not_revive_old_links() {
    let issuer = issuer();
    let link = issuer.issue("operator", target(), &file()).expect("link");
    let recreated = Issuer::new(
        issuer.policy.clone(),
        || 1000,
        &[client("different-client-key-0000000000000000000000")],
    )
    .expect("recreated client");

    recreated
        .verify(token(&link))
        .expect_err("revoked client identity");
}
