//! Session configuration for VelesDB REPL.
//!
//! Manages session-level settings that can be modified with `\set` and viewed with `\show`.

use velesdb_core::SearchQuality;

/// `max_results` until the session sets its own.
const DEFAULT_MAX_RESULTS: usize = 100;

/// Session settings for the REPL.
#[derive(Debug, Clone)]
pub struct SessionSettings {
    /// The search mode `\set` this session, if any. A session that set neither
    /// this nor `ef_search` adds no quality, so the configured default applies
    /// wherever the engine honours one (the `[search]` of the `--config` file or
    /// of `./velesdb.toml`, #2400; see #2430), and it must not override that default (#2303).
    mode: Option<SearchQuality>,
    /// Override ef_search (None = use mode default).
    ef_search: Option<usize>,
    /// The time budget `\set` this session, if any, in milliseconds. The
    /// REPL adds it as `WITH (timeout_ms = ...)` to every SELECT that names
    /// none; a session that set none leaves the collection's limit alone.
    timeout_ms: Option<u64>,
    /// Reranking forced on or off by `\set`, if at all. The REPL adds it as
    /// `WITH (rerank = ...)` to every vector search that names none; a
    /// session that set none leaves the choice to the engine.
    rerank: Option<bool>,
    /// Maximum results per query.
    max_results: usize,
    /// Active collection (for \use command).
    active_collection: Option<String>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            mode: None,
            ef_search: None,
            timeout_ms: None,
            rerank: None,
            max_results: DEFAULT_MAX_RESULTS,
            active_collection: None,
        }
    }
}

impl SessionSettings {
    /// Creates new session settings with defaults.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The session's `mode` as the `WITH(mode=...)` string the core parser
    /// understands (`fast`/`balanced`/`accurate`/`perfect`/`autotune`/
    /// `custom:<ef>`/`adaptive:<min>:<max>`), or `None` when it was never
    /// `\set`.
    #[must_use]
    pub fn mode_str(&self) -> Option<String> {
        self.mode.map(format_quality)
    }

    /// Gets the explicitly-set ef_search override, if any.
    ///
    /// The REPL injects one quality setting into a query that names none:
    /// this `ef_search` when set, else the `mode` when set, else nothing.
    #[must_use]
    pub fn ef_search(&self) -> Option<usize> {
        self.ef_search
    }

    /// The quality this session sets for a search, or `None` when it sets
    /// none and the configured default applies: its `ef_search` when set (as
    /// `SearchQuality::Custom`, which is what core's `search_with_ef` runs),
    /// else its `mode` when set. The rule the query path applies when it
    /// injects the session into a `WITH` clause, for the commands that search
    /// directly (`.bench`).
    #[must_use]
    pub fn search_quality(&self) -> Option<SearchQuality> {
        self.ef_search.map(SearchQuality::Custom).or(self.mode)
    }

    /// The time budget this session set, in milliseconds, or `None` when it
    /// set none and the collection's limit applies.
    #[must_use]
    pub fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }

    /// Reranking as this session forced it, or `None` when it set none and
    /// the engine decides.
    #[must_use]
    pub fn rerank(&self) -> Option<bool> {
        self.rerank
    }

    /// Gets max results.
    #[must_use]
    pub fn max_results(&self) -> usize {
        self.max_results
    }

    /// Gets the active collection.
    #[must_use]
    pub fn active_collection(&self) -> Option<&str> {
        self.active_collection.as_deref()
    }

    /// Sets a session parameter.
    ///
    /// # Errors
    ///
    /// The message to print when the value is not one the setting takes, or
    /// when `key` names no setting: a setting nothing reads is not stored.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let name = key.to_lowercase();
        let (_, setter) = SETTERS
            .iter()
            .find(|(setting, _)| *setting == name)
            .ok_or_else(|| unknown_setting(key))?;
        setter(self, value)
    }

    fn set_mode(&mut self, value: &str) -> Result<(), String> {
        self.mode = Some(parse_mode(value)?);
        self.ef_search = None; // Reset ef_search when mode changes
        Ok(())
    }

    fn set_ef_search(&mut self, value: &str) -> Result<(), String> {
        let ef = parse_integer::<usize>(value)?;
        // Same range the config file and every query-time `WITH
        // (ef_search = ...)` enforce (#2274) — one definition,
        // `velesdb_core::api_types::validate_ef_search`.
        velesdb_core::api_types::validate_ef_search(ef)?;
        self.ef_search = Some(ef);
        Ok(())
    }

    fn set_timeout(&mut self, value: &str) -> Result<(), String> {
        let ms = parse_integer::<u64>(value)?;
        if ms < 100 {
            return Err("timeout_ms must be at least 100".to_string());
        }
        self.timeout_ms = Some(ms);
        Ok(())
    }

    fn set_rerank(&mut self, value: &str) -> Result<(), String> {
        self.rerank = Some(parse_bool(value)?);
        Ok(())
    }

    fn set_max_results(&mut self, value: &str) -> Result<(), String> {
        let max = parse_integer::<usize>(value)?;
        if max == 0 || max > 10000 {
            return Err("max_results must be between 1 and 10000".to_string());
        }
        self.max_results = max;
        Ok(())
    }

    /// Sets the active collection.
    pub fn use_collection(&mut self, name: Option<String>) {
        self.active_collection = name;
    }

    /// Resets one setting, or all of them when `key` is `None`.
    ///
    /// # Errors
    ///
    /// The message to print when `key` names no setting.
    pub fn reset(&mut self, key: Option<&str>) -> Result<(), String> {
        let Some(key) = key else {
            *self = Self::default();
            return Ok(());
        };
        match key.to_lowercase().as_str() {
            "mode" => self.mode = None,
            "ef_search" => self.ef_search = None,
            "timeout_ms" | "timeout" => self.timeout_ms = None,
            "rerank" => self.rerank = None,
            "max_results" => self.max_results = DEFAULT_MAX_RESULTS,
            "collection" => self.active_collection = None,
            _ => return Err(unknown_setting(key)),
        }
        Ok(())
    }

    /// Returns all settings as displayable key-value pairs. `configured` is
    /// the database's default search quality, shown for a `mode` this
    /// session never set.
    #[must_use]
    pub fn all_settings(&self, configured: SearchQuality) -> Vec<(String, String)> {
        vec![
            ("mode".to_string(), self.shown_mode(configured)),
            ("ef_search".to_string(), self.shown_ef_search(configured)),
            ("timeout_ms".to_string(), self.shown_timeout()),
            ("rerank".to_string(), self.shown_rerank()),
            ("max_results".to_string(), self.max_results.to_string()),
            (
                "collection".to_string(),
                self.active_collection
                    .clone()
                    .unwrap_or_else(|| "(none)".to_string()),
            ),
        ]
    }

    /// Gets a single setting value, `configured` as in [`Self::all_settings`].
    #[must_use]
    pub fn get(&self, key: &str, configured: SearchQuality) -> Option<String> {
        match key.to_lowercase().as_str() {
            "mode" => Some(self.shown_mode(configured)),
            "ef_search" => Some(self.shown_ef_search(configured)),
            "timeout_ms" | "timeout" => Some(self.shown_timeout()),
            "rerank" => Some(self.shown_rerank()),
            "max_results" => Some(self.max_results.to_string()),
            "collection" => Some(
                self.active_collection
                    .clone()
                    .unwrap_or_else(|| "(none)".to_string()),
            ),
            _ => None,
        }
    }
}

/// Formats a `SearchQuality` for display in session settings.
pub(crate) fn format_quality(q: SearchQuality) -> String {
    match q {
        SearchQuality::Fast => "fast".to_string(),
        SearchQuality::Balanced => "balanced".to_string(),
        SearchQuality::Accurate => "accurate".to_string(),
        SearchQuality::Perfect => "perfect".to_string(),
        SearchQuality::AutoTune => "autotune".to_string(),
        SearchQuality::Custom(ef) => format!("custom:{ef}"),
        SearchQuality::Adaptive { min_ef, max_ef } => {
            format!("adaptive:{min_ef}:{max_ef}")
        }
        _ => format!("{q:?}").to_lowercase(),
    }
}

impl SessionSettings {
    /// The `mode` as `\show` prints it: the session's, or the configured
    /// default it leaves in force, marked as such.
    fn shown_mode(&self, configured: SearchQuality) -> String {
        self.mode_str()
            .unwrap_or_else(|| format!("{} (configured default)", format_quality(configured)))
    }

    /// The `ef_search` as `\show` prints it: the session's override, or the
    /// value the mode in force resolves to at `k = 10`.
    fn shown_ef_search(&self, configured: SearchQuality) -> String {
        self.ef_search.map_or_else(
            || format!("auto ({})", self.mode.unwrap_or(configured).ef_search(10)),
            |v| v.to_string(),
        )
    }

    /// The `timeout_ms` as `\show` prints it: the session's, or what applies
    /// while it sets none.
    fn shown_timeout(&self) -> String {
        self.timeout_ms.map_or_else(
            || "unset (the collection's limit)".to_string(),
            |ms| ms.to_string(),
        )
    }

    /// The `rerank` as `\show` prints it: the session's, or what applies
    /// while it sets none.
    fn shown_rerank(&self) -> String {
        self.rerank.map_or_else(
            || "unset (the engine decides)".to_string(),
            |rerank| rerank.to_string(),
        )
    }
}

/// Stores one setting from the value `\set` was given.
type Setter = fn(&mut SessionSettings, &str) -> Result<(), String>;

/// Every setting `\set` takes, by its lower-case name, with what stores it.
/// Each one is read: `mode`, `ef_search`, `timeout_ms` and `rerank` go into
/// the `WITH` options of the statements that read them, `max_results` caps
/// the `LIMIT`.
const SETTERS: [(&str, Setter); 6] = [
    ("mode", SessionSettings::set_mode),
    ("ef_search", SessionSettings::set_ef_search),
    ("timeout_ms", SessionSettings::set_timeout),
    ("timeout", SessionSettings::set_timeout),
    ("rerank", SessionSettings::set_rerank),
    ("max_results", SessionSettings::set_max_results),
];

/// The refusal of a key that names no setting.
fn unknown_setting(key: &str) -> String {
    format!(
        "Unknown setting '{key}'. Settings: mode, ef_search, timeout_ms (or timeout), rerank, \
         max_results. The active collection is chosen with \\use <collection>"
    )
}

fn parse_integer<T: std::str::FromStr>(value: &str) -> Result<T, String> {
    value
        .parse::<T>()
        .map_err(|_| format!("Invalid integer: {value}"))
}

/// Parses a `\set mode` value with the parser the server and the query
/// engine use, so the REPL refuses at `\set` time what every later query
/// would refuse: a typo, or `adaptive` with `min_ef` above `max_ef` (#2267).
fn parse_mode(value: &str) -> Result<SearchQuality, String> {
    velesdb_core::api_types::parse_search_mode(value)
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value.to_lowercase().as_str() {
        "true" | "on" | "1" | "yes" => Ok(true),
        "false" | "off" | "0" | "no" => Ok(false),
        _ => Err(format!(
            "Invalid boolean '{}'. Use true/false, on/off, 1/0",
            value
        )),
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod session_tests;
