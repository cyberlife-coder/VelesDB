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
    /// The `LIMIT` of a read written without one.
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

    /// Refuses a `max_results` above `ceiling`, the database's
    /// `search.max_results`: a session default LIMIT the database would
    /// refuse is refused when it is set, not on every query after.
    ///
    /// # Errors
    ///
    /// The refusal, naming `search.max_results`, when `value` is an integer
    /// above `ceiling`; any other `value` is left to [`Self::set`].
    pub fn admit_max_results(value: &str, ceiling: usize) -> Result<(), String> {
        match value.parse::<usize>() {
            Ok(max) if max > ceiling => Err(format!(
                "max_results {max} is above search.max_results ({ceiling}), the most rows \
                 this database returns per request: set at most {ceiling}, or raise \
                 search.max_results in the configuration"
            )),
            _ => Ok(()),
        }
    }

    /// Sets a session parameter.
    ///
    /// # Errors
    ///
    /// The message to print when the value is not one the setting takes, or
    /// when `key` names no setting: a setting nothing reads is not stored.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let setter = Setting::named(key)
            .and_then(|setting| setting.set)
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
        self.max_results = parse_max_results(value)?;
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
        let setting = Setting::named(key).ok_or_else(|| unknown_setting(key))?;
        (setting.reset)(self);
        Ok(())
    }

    /// Returns all settings as displayable key-value pairs. `configured` is
    /// the database's default search quality, shown for a `mode` this
    /// session never set.
    #[must_use]
    pub fn all_settings(&self, configured: SearchQuality) -> Vec<(String, String)> {
        SETTINGS
            .iter()
            .map(|setting| (setting.name.to_string(), (setting.shown)(self, configured)))
            .collect()
    }

    /// Gets a single setting value, `configured` as in [`Self::all_settings`].
    #[must_use]
    pub fn get(&self, key: &str, configured: SearchQuality) -> Option<String> {
        Setting::named(key).map(|setting| (setting.shown)(self, configured))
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

    fn shown_max_results(&self) -> String {
        self.max_results.to_string()
    }

    fn shown_collection(&self) -> String {
        self.active_collection
            .clone()
            .unwrap_or_else(|| "(none)".to_string())
    }
}

/// Stores one setting from the value `\set` was given.
type Setter = fn(&mut SessionSettings, &str) -> Result<(), String>;

/// One setting of the session: every command that names settings — `\set`,
/// `\reset`, `\show`, `\help`, the refusal of an unknown key and the `\set`
/// usage line — reads this table, so a setting is one row and no list
/// elsewhere.
pub(crate) struct Setting {
    /// The name `\show` prints and every command takes, in any letter case.
    pub(crate) name: &'static str,
    /// Another name the commands take for it.
    pub(crate) alias: Option<&'static str>,
    /// What stores a `\set` value; `None` for a setting another command
    /// sets (the collection, by `\use`).
    set: Option<Setter>,
    /// What `\reset` puts back.
    reset: fn(&mut SessionSettings),
    /// The value as `\show` prints it, given the configured search quality.
    shown: fn(&SessionSettings, SearchQuality) -> String,
    /// What `\help` says the setting takes.
    help: Help,
}

/// What `\help` says a setting takes.
#[derive(Clone, Copy)]
enum Help {
    /// A fixed text.
    Says(&'static str),
    /// A text built from core's values, so it cannot drift from them.
    Reads(fn() -> String),
}

impl Help {
    fn text(self) -> String {
        match self {
            Self::Says(text) => text.to_owned(),
            Self::Reads(text) => text(),
        }
    }
}

/// The `ef_search` range, read from the bounds core's
/// `validate_ef_search` enforces.
fn ef_search_help() -> String {
    use velesdb_core::api_types::{MAX_EF_SEARCH, MIN_EF_SEARCH};
    format!("{MIN_EF_SEARCH}-{MAX_EF_SEARCH}, which wins over mode (unset: the mode's)")
}

/// Every setting. Each one is read: `mode`, `ef_search`, `timeout_ms` and
/// `rerank` go into the `WITH` options of the statements that read them,
/// `max_results` is the `LIMIT` of a read written without one, `collection`
/// is the one `\use` chose.
pub(crate) const SETTINGS: [Setting; 6] = [
    Setting {
        name: "mode",
        alias: None,
        set: Some(SessionSettings::set_mode),
        reset: |s| s.mode = None,
        shown: SessionSettings::shown_mode,
        help: Help::Says("fast, balanced, accurate, perfect (unset: [search] of the --config file)"),
    },
    Setting {
        name: "ef_search",
        alias: None,
        set: Some(SessionSettings::set_ef_search),
        reset: |s| s.ef_search = None,
        shown: SessionSettings::shown_ef_search,
        help: Help::Reads(ef_search_help),
    },
    Setting {
        name: "timeout_ms",
        alias: Some("timeout"),
        set: Some(SessionSettings::set_timeout),
        reset: |s| s.timeout_ms = None,
        shown: |s, _| s.shown_timeout(),
        help: Help::Says("Time budget in ms for every SELECT that returns rows (unset: the collection's limit)"),
    },
    Setting {
        name: "rerank",
        alias: None,
        set: Some(SessionSettings::set_rerank),
        reset: |s| s.rerank = None,
        shown: |s, _| s.shown_rerank(),
        help: Help::Says("Force reranking of a NEAR / similarity() search (true/false; unset: the engine decides)"),
    },
    Setting {
        name: "max_results",
        alias: None,
        set: Some(SessionSettings::set_max_results),
        reset: |s| s.max_results = DEFAULT_MAX_RESULTS,
        shown: |s, _| s.shown_max_results(),
        help: Help::Says("Default LIMIT when none is set"),
    },
    Setting {
        name: "collection",
        alias: None,
        set: None,
        reset: |s| s.active_collection = None,
        shown: |s, _| s.shown_collection(),
        help: Help::Says("The collection \\use chose"),
    },
];

impl Setting {
    /// The setting `key` names, by its name or alias in any letter case.
    fn named(key: &str) -> Option<&'static Self> {
        let key = key.to_lowercase();
        SETTINGS
            .iter()
            .find(|setting| setting.name == key || setting.alias == Some(key.as_str()))
    }

    /// Whether `\set` stores it.
    pub(crate) const fn settable(&self) -> bool {
        self.set.is_some()
    }

    /// Its name as the commands list it: `timeout_ms (or timeout)`.
    fn shown_name(&self) -> String {
        match self.alias {
            Some(alias) => format!("{} (or {alias})", self.name),
            None => self.name.to_string(),
        }
    }
}

/// The settings `\set` takes, each with what it takes, as `\help` prints
/// them: `("timeout_ms (or timeout)", "Time budget ...")`.
pub(crate) fn settable_help() -> impl Iterator<Item = (String, String)> {
    SETTINGS
        .iter()
        .filter(|setting| setting.settable())
        .map(|setting| (setting.shown_name(), setting.help.text()))
}

/// The settings `\set` takes, as a list to print: `mode, ef_search,
/// timeout_ms (or timeout), ...`.
pub(crate) fn settable_names() -> String {
    SETTINGS
        .iter()
        .filter(|setting| setting.settable())
        .map(Setting::shown_name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The refusal of a key that names no setting.
fn unknown_setting(key: &str) -> String {
    format!(
        "Unknown setting '{key}'. Settings: {}. The active collection is chosen with \\use \
         <collection>",
        settable_names()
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

/// A session `max_results`: a positive integer no larger than the bound any
/// configuration accepts ([`SearchConfig::MAX_RESULTS_BOUND`]).
///
/// [`SearchConfig::MAX_RESULTS_BOUND`]: velesdb_core::config::SearchConfig::MAX_RESULTS_BOUND
fn parse_max_results(value: &str) -> Result<usize, String> {
    let max = parse_integer::<usize>(value)?;
    let bound = velesdb_core::config::SearchConfig::MAX_RESULTS_BOUND;
    if max == 0 || max > bound {
        return Err(format!("max_results must be between 1 and {bound}"));
    }
    Ok(max)
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod session_tests;
