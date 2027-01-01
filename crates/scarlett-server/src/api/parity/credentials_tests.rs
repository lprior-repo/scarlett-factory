use super::*;

fn token() -> String {
    format!("sct_{}_{}", "a".repeat(32), "b".repeat(64))
}

#[test]
fn well_formed_tokens_parse_by_kind() {
    for (prefix, kind) in [
        ("sct", CredentialKind::Token),
        ("scs", CredentialKind::Session),
        ("scw", CredentialKind::Worker),
    ] {
        let text = format!("{prefix}_{}_{}", "0".repeat(32), "f".repeat(64));
        let parsed = parse(&text);
        assert_eq!(parsed.as_ref().map(|p| p.kind), Some(kind));
        assert_eq!(parsed.map(|p| p.id), Some("0".repeat(32)));
    }
}

#[test]
fn malformed_tokens_are_rejected() {
    let good = token();
    let cases = [
        String::new(),
        "sct".to_owned(),
        format!("{good}_extra"),
        good.replacen("sct", "xyz", 1),
        good.replace('a', "A"),
        format!("sct_{}_{}", "a".repeat(31), "b".repeat(64)),
        format!("sct_{}_{}", "a".repeat(32), "b".repeat(63)),
        format!("sct_{}_{}", "g".repeat(32), "b".repeat(64)),
        format!("{good} "),
    ];
    for case in cases {
        assert!(parse(&case).is_none(), "{case:?}");
    }
}

#[test]
fn hashes_are_stable_and_distinct() {
    assert_eq!(secret_hash("a"), secret_hash("a"));
    assert_ne!(secret_hash("a"), secret_hash("b"));
    assert_eq!(secret_hash("a").len(), HASH_LEN);
}

#[test]
fn new_credentials_are_checked() {
    let base = NewCredential {
        kind: CredentialKind::Token,
        org: "o".to_owned(),
        user: "u".to_owned(),
        label: String::new(),
        projects: vec!["p".to_owned()],
        default_project: None,
        scopes: Vec::new(),
        admin: false,
        run: None,
        expires_at: None,
    };
    assert!(check_new(&base).is_ok());
    let bad = [
        NewCredential {
            projects: Vec::new(),
            ..base.clone()
        },
        NewCredential {
            default_project: Some("q".to_owned()),
            ..base.clone()
        },
        NewCredential {
            run: Some("r".to_owned()),
            ..base.clone()
        },
        NewCredential {
            kind: CredentialKind::Worker,
            ..base.clone()
        },
        NewCredential {
            kind: CredentialKind::Worker,
            run: Some("r".to_owned()),
            admin: true,
            ..base.clone()
        },
        NewCredential {
            org: String::new(),
            ..base.clone()
        },
    ];
    for case in bad {
        assert!(check_new(&case).is_err(), "{case:?}");
    }
    let worker = NewCredential {
        kind: CredentialKind::Worker,
        run: Some("r".to_owned()),
        ..base
    };
    assert!(check_new(&worker).is_ok());
}
