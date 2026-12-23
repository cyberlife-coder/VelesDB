use super::*;

#[test]
fn test_session_defaults() {
    let session = SessionSettings::new();
    // No mode of its own: the configured default applies, and `\show` says so.
    assert_eq!(session.search_quality(), None);
    assert_eq!(session.mode_str(), None);
    assert_eq!(
        session.get("mode", SearchQuality::Fast).as_deref(),
        Some("fast (configured default)")
    );
    assert_eq!(
        session.get("ef_search", SearchQuality::Fast).as_deref(),
        Some("auto (96)")
    );
    // No budget and no rerank of its own: nothing is added to a query, and
    // `\show` says what applies instead.
    assert_eq!(session.timeout_ms(), None);
    assert_eq!(session.rerank(), None);
    assert_eq!(
        session.get("timeout_ms", SearchQuality::Fast).as_deref(),
        Some("unset (the collection's limit)")
    );
    assert_eq!(
        session.get("rerank", SearchQuality::Fast).as_deref(),
        Some("unset (the engine decides)")
    );
    assert_eq!(session.max_results(), 100);
    assert!(session.active_collection().is_none());
}

#[test]
fn test_set_mode() {
    let mut session = SessionSettings::new();
    session.set("mode", "fast").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::Fast));
    // The session's mode, not the configured one, sets the shown ef_search.
    assert_eq!(
        session.get("ef_search", SearchQuality::Accurate).as_deref(),
        Some("auto (96)")
    );
}

#[test]
fn test_set_ef_search() {
    let mut session = SessionSettings::new();
    session.set("ef_search", "512").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::Custom(512)));
    assert_eq!(
        session.get("ef_search", SearchQuality::Balanced).as_deref(),
        Some("512")
    );
}

#[test]
fn test_set_ef_search_invalid_range() {
    let mut session = SessionSettings::new();
    assert!(session.set("ef_search", "10").is_err());
    assert!(session.set("ef_search", "5000").is_err());
}

#[test]
fn test_set_timeout() {
    let mut session = SessionSettings::new();
    session.set("timeout_ms", "5000").unwrap();
    assert_eq!(session.timeout_ms(), Some(5000));
    session.set("timeout", "250").unwrap();
    assert_eq!(session.timeout_ms(), Some(250));
    assert_eq!(
        session.get("timeout", SearchQuality::Fast).as_deref(),
        Some("250")
    );
    assert!(session.set("timeout_ms", "99").is_err());
    session.reset(Some("timeout")).unwrap();
    assert_eq!(session.timeout_ms(), None);
}

#[test]
fn test_set_rerank() {
    let mut session = SessionSettings::new();
    session.set("rerank", "off").unwrap();
    assert_eq!(session.rerank(), Some(false));
    session.set("rerank", "true").unwrap();
    assert_eq!(session.rerank(), Some(true));
    assert!(session.set("rerank", "maybe").is_err());
    session.reset(Some("rerank")).unwrap();
    assert_eq!(session.rerank(), None);
}

#[test]
fn test_use_collection() {
    let mut session = SessionSettings::new();
    session.use_collection(Some("documents".to_string()));
    assert_eq!(session.active_collection(), Some("documents"));
}

#[test]
fn test_reset_single() {
    let mut session = SessionSettings::new();
    session.set("mode", "fast").unwrap();
    session.reset(Some("mode")).unwrap();
    assert_eq!(session.search_quality(), None);
}

#[test]
fn test_reset_all() {
    let mut session = SessionSettings::new();
    session.set("mode", "fast").unwrap();
    session.set("ef_search", "512").unwrap();
    session.reset(None).unwrap();
    assert_eq!(session.search_quality(), None);
}

#[test]
fn test_all_settings() {
    let session = SessionSettings::new();
    let settings = session.all_settings(SearchQuality::Balanced);
    assert!(settings.iter().any(|(k, _)| k == "mode"));
    assert!(settings.iter().any(|(k, _)| k == "ef_search"));
}

#[test]
fn test_get_setting() {
    let session = SessionSettings::new();
    assert_eq!(
        session.get("mode", SearchQuality::Balanced).as_deref(),
        Some("balanced (configured default)")
    );
    assert!(session.get("unknown", SearchQuality::Balanced).is_none());
}

/// A key that names no setting is refused: `\set` used to store it, and
/// `\show` to print it, though nothing read it. `collection` is one of them
/// (the active collection is chosen with `\use`), and the refusal says so.
#[test]
fn test_an_unknown_setting_is_refused() {
    let mut session = SessionSettings::new();
    for key in ["custom_key", "not_an_option", "collection"] {
        let refusal = session
            .set(key, "42")
            .expect_err("a setting nothing reads must not be stored");
        assert!(
            refusal.contains(key) && refusal.contains("ef_search") && refusal.contains("\\use"),
            "the refusal names the key, the settings and \\use; got: {refusal}"
        );
        assert_eq!(
            session.get(key, SearchQuality::Balanced),
            SessionSettings::new().get(key, SearchQuality::Balanced),
            "a refused key leaves what `\\show` prints for it as it was"
        );
    }
    assert_eq!(
        session.all_settings(SearchQuality::Balanced).len(),
        SessionSettings::new()
            .all_settings(SearchQuality::Balanced)
            .len(),
        "a refused key adds no row to \\show"
    );
}

/// `\reset` of a key that names no setting says so instead of printing
/// `Reset <key>` for nothing.
#[test]
fn test_reset_of_an_unknown_setting_is_refused() {
    let mut session = SessionSettings::new();
    let refusal = session
        .reset(Some("not_an_option"))
        .expect_err("no such setting to reset");
    assert!(refusal.contains("not_an_option"), "got: {refusal}");
    session.use_collection(Some("docs".to_string()));
    session.reset(Some("collection")).unwrap();
    assert!(session.active_collection().is_none());
}

#[test]
fn test_set_mode_autotune() {
    let mut session = SessionSettings::new();
    session.set("mode", "autotune").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::AutoTune));
}

#[test]
fn test_set_mode_custom() {
    let mut session = SessionSettings::new();
    session.set("mode", "custom:256").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::Custom(256)));
    assert_eq!(
        session.get("ef_search", SearchQuality::Balanced).as_deref(),
        Some("auto (256)")
    );
}

#[test]
fn test_set_mode_adaptive() {
    let mut session = SessionSettings::new();
    session.set("mode", "adaptive:32:512").unwrap();
    assert_eq!(
        session.search_quality(),
        Some(SearchQuality::Adaptive {
            min_ef: 32,
            max_ef: 512
        })
    );
}

#[test]
fn test_set_mode_invalid() {
    let mut session = SessionSettings::new();
    assert!(session.set("mode", "nonexistent").is_err());
    assert!(session.set("mode", "custom:abc").is_err());
    assert!(session.set("mode", "adaptive:32").is_err());
    // min_ef above max_ef: every query would refuse it, so `\set` does (#2267).
    assert!(session.set("mode", "adaptive:512:32").is_err());
}

#[test]
fn test_set_mode_custom_out_of_range_is_rejected() {
    // An unbounded ef would reach the same uncapped HNSW traversal #2274
    // closes for the dedicated `ef_search` option — `\set mode custom:<ef>`
    // must refuse it the same way (#2275).
    let mut session = SessionSettings::new();
    assert!(session.set("mode", "custom:99999999").is_err());
    assert!(session.set("mode", "adaptive:32:99999999").is_err());
}

#[test]
fn test_search_quality_is_the_ef_search_when_set_else_the_mode_else_none() {
    let mut session = SessionSettings::new();
    assert_eq!(session.search_quality(), None);
    session.set("ef_search", "64").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::Custom(64)));
    // `\set mode` resets the ef_search override.
    session.set("mode", "fast").unwrap();
    assert_eq!(session.search_quality(), Some(SearchQuality::Fast));
}

/// A value `\set` takes for each settable setting.
fn a_value_for(name: &str) -> &'static str {
    match name {
        "mode" => "fast",
        "ef_search" => "128",
        "timeout_ms" => "500",
        "rerank" => "true",
        "max_results" => "7",
        other => panic!("no test value for the settable setting `{other}`"),
    }
}

/// Every row of `SETTINGS` reaches every command that names settings:
/// `\set` stores it (by its name and its alias), `\show` prints it, alone and
/// in the full list, `\reset` puts back its default, and the refusal of an
/// unknown key and the `\set` usage line both name it.
#[test]
fn test_every_setting_reaches_set_show_reset_and_the_messages() {
    let refusal = SessionSettings::new()
        .set("nope", "1")
        .expect_err("an unknown key is refused");
    let listed = settable_names();
    for setting in &SETTINGS {
        let fresh = SessionSettings::new();
        let default = fresh.get(setting.name, SearchQuality::Fast);
        assert!(default.is_some(), "\\show {}", setting.name);
        let names: Vec<(String, String)> = fresh.all_settings(SearchQuality::Fast);
        assert!(names.iter().any(|(name, _)| name == setting.name), "\\show");
        let mut session = SessionSettings::new();
        if setting.settable() {
            assert!(refusal.contains(setting.name), "{refusal}");
            assert!(listed.contains(setting.name), "{listed}");
            for key in std::iter::once(setting.name).chain(setting.alias) {
                session
                    .set(&key.to_uppercase(), a_value_for(setting.name))
                    .unwrap_or_else(|e| panic!("\\set {key}: {e}"));
                assert_ne!(session.get(key, SearchQuality::Fast), default, "{key}");
                session.reset(Some(key)).expect("\\reset");
                assert_eq!(session.get(key, SearchQuality::Fast), default, "{key}");
            }
        } else {
            assert!(session.set(setting.name, "x").is_err(), "{}", setting.name);
            session.reset(Some(setting.name)).expect("\\reset");
        }
    }
    assert_eq!(
        listed,
        "mode, ef_search, timeout_ms (or timeout), rerank, max_results"
    );
}

/// `\help` lists the settings `\set` takes from `SETTINGS`, each with what
/// it takes, so a setting added to the table reaches the help — the list
/// used to be written out in `repl_output.rs` beside the table.
#[test]
fn test_the_help_lists_every_settable_setting_from_the_table() {
    let help: Vec<(String, String)> = settable_help().collect();
    let names: Vec<&str> = help.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "mode",
            "ef_search",
            "timeout_ms (or timeout)",
            "rerank",
            "max_results"
        ]
    );
    assert!(help.iter().all(|(_, text)| !text.is_empty()), "{help:?}");
    let ef_search = help.iter().find(|(name, _)| name == "ef_search");
    assert!(
        ef_search.is_some_and(|(_, text)| text.contains("wins over mode")),
        "{ef_search:?}"
    );
}

/// The `ef_search` help states the range core enforces, read from core's
/// bounds, so the text cannot drift from `validate_ef_search`.
#[test]
fn test_the_ef_search_help_states_cores_range() {
    use velesdb_core::api_types::{MAX_EF_SEARCH, MIN_EF_SEARCH};
    let help: Vec<(String, String)> = settable_help().collect();
    let ef_search = help.iter().find(|(name, _)| name == "ef_search");
    let range = format!("{MIN_EF_SEARCH}-{MAX_EF_SEARCH},");
    assert!(
        ef_search.is_some_and(|(_, text)| text.starts_with(&range)),
        "{ef_search:?}"
    );
}
