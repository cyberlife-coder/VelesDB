//! The command-line options of the server, for both binaries that start one:
//! `velesdb-server` and `velesdb serve`.

use std::path::PathBuf;

use crate::config::{normalize_list_arg, parse_api_keys_env, CliOverrides};

// No doc comment: clap would show it as the description of the command that
// takes these options.
#[allow(missing_docs)]
#[derive(clap::Args, Debug, Default)]
pub struct TransportArgs {
    /// Data directory for persistent storage
    #[arg(short, long, env = "VELESDB_DATA_DIR")]
    data_dir: Option<String>,

    /// Host address to bind to
    #[arg(long, env = "VELESDB_HOST")]
    host: Option<String>,

    /// Port to listen on
    #[arg(short, long, env = "VELESDB_PORT")]
    port: Option<u16>,

    /// TLS certificate file (PEM)
    #[arg(long, env = "VELESDB_TLS_CERT")]
    tls_cert: Option<String>,

    /// TLS private key file (PEM)
    #[arg(long, env = "VELESDB_TLS_KEY")]
    tls_key: Option<String>,

    /// Rate limit: max requests per second per IP (0 = disabled)
    #[arg(long, env = "VELESDB_RATE_LIMIT")]
    rate_limit: Option<u32>,

    /// Host names to answer to besides localhost, 127.0.0.0/8, [::1] and the
    /// bind host (comma-separated; "*" disables the Host check)
    #[arg(long, env = "VELESDB_ALLOWED_HOSTS", value_delimiter = ',')]
    allowed_hosts: Option<Vec<String>>,

    /// Addresses or networks of the reverse proxies whose X-Forwarded-For
    /// names the client the rate limit counts (comma-separated; none by
    /// default, and the header is then ignored)
    #[arg(long, env = "VELESDB_TRUSTED_PROXIES", value_delimiter = ',')]
    trusted_proxies: Option<Vec<String>>,
}

impl TransportArgs {
    /// What was given on the command line or in the environment, the API keys
    /// and the log level included, over the file `config_path` names.
    #[must_use]
    pub fn over(self, config_path: Option<PathBuf>) -> CliOverrides {
        CliOverrides {
            config_path,
            host: self.host,
            port: self.port,
            data_dir: self.data_dir,
            api_keys: parse_api_keys_env(),
            tls_cert: self.tls_cert,
            tls_key: self.tls_key,
            rate_limit: self.rate_limit,
            log_level: crate::logging::level_from_env(),
            allowed_hosts: normalize_list_arg(self.allowed_hosts),
            trusted_proxies: normalize_list_arg(self.trusted_proxies),
        }
    }
}
