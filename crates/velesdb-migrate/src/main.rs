//! VelesDB Migration CLI
//!
//! CLI tool for migrating vectors from other databases to VelesDB.
//! Pedantic lints relaxed for CLI ergonomics.

// CLI tool - relax pedantic/nursery lints for ergonomics
#![allow(clippy::pedantic)]
#![allow(clippy::nursery)]

mod templates;

use clap::{CommandFactory, Parser, Subcommand};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use tracing::{error, info, Level};
use tracing_subscriber::FmtSubscriber;

use velesdb_migrate::{MigrationConfig, Pipeline, RunOverrides, Wizard};

#[derive(Parser)]
#[command(name = "velesdb-migrate")]
#[command(author = "Wiscale France <contact@wiscale.fr>")]
#[command(version)]
#[command(about = "Migrate vectors from other databases to VelesDB", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Configuration file of the form without a subcommand, which runs it; a
    /// subcommand takes its own `--config` after its name
    #[arg(short, long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Dry run mode (don't write to destination); read by `run`, `wizard`
    /// and the bare `--config` form
    #[arg(long, global = true)]
    dry_run: bool,

    /// Verbose output
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Batch size override, 1 or more; read by `run`, `wizard` and the bare
    /// `--config` form
    #[arg(long, global = true)]
    batch_size: Option<NonZeroUsize>,
}

impl Cli {
    /// What the command line asks of the migration this invocation runs.
    fn overrides(&self) -> RunOverrides {
        RunOverrides {
            dry_run: self.dry_run,
            batch_size: self.batch_size.map(NonZeroUsize::get),
        }
    }

    /// Refuses a flag the command does not read: a root `--config` beside a
    /// subcommand, which reads its own or none, and `--dry-run` /
    /// `--batch-size` on a command that runs no migration. A flag is honoured
    /// or refused, never accepted and ignored (`init --dry-run` used to write
    /// its file all the same).
    fn refuse_unread_flags(&self) -> Result<(), String> {
        let Some(command) = self.command.as_ref() else {
            return Ok(());
        };
        if self.config.is_some() {
            return Err(format!(
                "the `--config` before the subcommand belongs to the form without one; \
                 `{}` does not read it (give `run`, `validate` or `schema` their own \
                 `--config` after the name)",
                command.name()
            ));
        }
        let Some(command) = command.name_if_no_migration() else {
            return Ok(());
        };
        let flag = if self.dry_run {
            "--dry-run"
        } else if self.batch_size.is_some() {
            "--batch-size"
        } else {
            return Ok(());
        };
        Err(format!(
            "`{flag}` applies to a migration run; `{command}` runs none and does not read it \
             (use it with `run`, `wizard`, or `--config <FILE>` alone)"
        ))
    }
}

impl Commands {
    /// The command's name, as typed.
    fn name(&self) -> &'static str {
        match self {
            Self::Wizard => "wizard",
            Self::Run { .. } => "run",
            Self::Validate { .. } => "validate",
            Self::Schema { .. } => "schema",
            Self::Init { .. } => "init",
            Self::Detect { .. } => "detect",
        }
    }

    /// The command's name when it runs no migration, hence reads neither
    /// `--dry-run` nor `--batch-size`.
    fn name_if_no_migration(&self) -> Option<&'static str> {
        match self {
            Self::Wizard | Self::Run { .. } => None,
            other => Some(other.name()),
        }
    }
}

/// The two `run` invocations `detect` prints as next steps, as argument
/// lists: the dry run first, then the real one. They are printed from here so
/// that what the tool tells a user to type is what its own parser accepts.
fn next_step_commands(output: &Path) -> [Vec<String>; 2] {
    let run = |dry_run: bool| {
        let mut args = vec![
            "velesdb-migrate".to_string(),
            "run".to_string(),
            "--config".to_string(),
            output.display().to_string(),
        ];
        if dry_run {
            args.push("--dry-run".to_string());
        }
        args
    };
    [run(true), run(false)]
}

/// One of [`next_step_commands`] as a line to copy: the path is quoted, the
/// way the tool has always shown it.
fn printable(args: &[String]) -> String {
    let mut line = args[..3].join(" ");
    line.push_str(&format!(" {:?}", args[3]));
    for flag in &args[4..] {
        line.push(' ');
        line.push_str(flag);
    }
    line
}

#[derive(Subcommand)]
enum Commands {
    /// Interactive migration wizard (recommended)
    Wizard,

    /// Run migration from config file
    Run {
        /// Configuration file path
        #[arg(short, long, value_name = "FILE")]
        config: PathBuf,
    },

    /// Validate configuration file
    Validate {
        /// Configuration file path
        #[arg(short, long, value_name = "FILE")]
        config: PathBuf,
    },

    /// Show schema from source
    Schema {
        /// Configuration file path
        #[arg(short, long, value_name = "FILE")]
        config: PathBuf,
    },

    /// Generate example configuration
    Init {
        /// Source type (qdrant, pinecone, weaviate, milvus, chromadb, supabase, elasticsearch, redis, json_file, csv_file)
        #[arg(short, long)]
        source: String,

        /// Output file path
        #[arg(short, long, default_value = "migration.yaml")]
        output: PathBuf,
    },

    /// Auto-detect schema from source and generate config
    Detect {
        /// Source type (supabase, qdrant, chromadb, pinecone, weaviate, milvus)
        #[arg(short, long)]
        source: String,

        /// Source URL
        #[arg(short, long)]
        url: String,

        /// Collection/table/index name
        #[arg(short = 'n', long)]
        collection: String,

        /// API key (if required)
        #[arg(short, long)]
        api_key: Option<String>,

        /// Output config file path
        #[arg(short, long, default_value = "migration.yaml")]
        output: PathBuf,

        /// Destination path for VelesDB
        #[arg(long, default_value = "./velesdb_data")]
        dest_path: PathBuf,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Err(message) = cli.refuse_unread_flags() {
        Cli::command()
            .error(clap::error::ErrorKind::ArgumentConflict, message)
            .exit();
    }
    init_logging(cli.verbose)?;

    let overrides = cli.overrides();
    match cli.command {
        Some(command) => run_command(command, overrides).await,
        None => run_bare_config(cli.config, overrides).await,
    }
}

/// Installs the global log subscriber: `DEBUG` under `--verbose`, else `INFO`.
fn init_logging(verbose: bool) -> anyhow::Result<()> {
    let level = if verbose { Level::DEBUG } else { Level::INFO };
    let subscriber = FmtSubscriber::builder()
        .with_max_level(level)
        .with_target(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;
    Ok(())
}

/// Runs one subcommand.
async fn run_command(command: Commands, overrides: RunOverrides) -> anyhow::Result<()> {
    match command {
        Commands::Wizard => run_wizard(overrides).await,
        Commands::Run { config } => run_migration(&config, overrides).await,
        Commands::Validate { config } => validate_config(&config),
        Commands::Schema { config } => show_schema(&config).await,
        Commands::Init { source, output } => generate_config(&source, &output),
        Commands::Detect {
            source,
            url,
            collection,
            api_key,
            output,
            dest_path,
        } => {
            auto_detect_and_generate(
                &source,
                &url,
                &collection,
                api_key.as_deref(),
                &output,
                &dest_path,
            )
            .await
        }
    }
}

/// The form without a subcommand: `--config <FILE>` runs that migration.
async fn run_bare_config(config: Option<PathBuf>, overrides: RunOverrides) -> anyhow::Result<()> {
    let Some(config) = config else {
        eprintln!("Usage: velesdb-migrate --config <FILE> or velesdb-migrate <COMMAND>");
        eprintln!("Try 'velesdb-migrate --help' for more information.");
        std::process::exit(1);
    };
    run_migration(&config, overrides).await
}

async fn run_wizard(overrides: RunOverrides) -> anyhow::Result<()> {
    let wizard = Wizard::new().with_overrides(overrides);
    wizard.run().await.map_err(|e| anyhow::anyhow!("{}", e))
}

async fn run_migration(config_path: &PathBuf, overrides: RunOverrides) -> anyhow::Result<()> {
    info!("Loading configuration from {:?}", config_path);

    let mut config = MigrationConfig::from_file(config_path)?;
    overrides.apply(&mut config.options);

    config.validate()?;

    info!("Starting migration...");

    let mut pipeline = Pipeline::new(config)?;
    let stats = pipeline.run().await?;

    println!("\n✅ Migration Complete!");
    println!("   Extracted: {}", stats.extracted);
    println!("   Loaded:    {}", stats.loaded);
    println!("   Failed:    {}", stats.failed);
    println!("   Duration:  {:.2}s", stats.duration_secs);
    println!("   Throughput: {:.0} vectors/sec", stats.throughput());

    Ok(())
}

fn validate_config(config_path: &PathBuf) -> anyhow::Result<()> {
    info!("Validating configuration from {:?}", config_path);

    let config = MigrationConfig::from_file(config_path)?;
    config.validate()?;

    println!("✅ Configuration is valid!");
    println!("   Source: {:?}", std::mem::discriminant(&config.source));
    println!("   Destination: {:?}", config.destination.path);
    println!("   Collection: {}", config.destination.collection);
    println!("   Dimension: {}", config.destination.dimension);

    Ok(())
}

async fn show_schema(config_path: &PathBuf) -> anyhow::Result<()> {
    info!("Loading configuration from {:?}", config_path);

    let config = MigrationConfig::from_file(config_path)?;
    let mut connector = velesdb_migrate::connectors::create_connector(&config.source)?;

    connector.connect().await?;
    let schema = connector.get_schema().await?;
    connector.close().await?;

    println!("\n📊 Source Schema:");
    println!("   Type:       {}", schema.source_type);
    println!("   Collection: {}", schema.collection);
    println!("   Dimension:  {}", schema.dimension);
    println!(
        "   Count:      {}",
        schema
            .total_count
            .map_or("unknown".to_string(), |c| c.to_string())
    );

    if !schema.fields.is_empty() {
        println!("   Fields:");
        for field in &schema.fields {
            println!("     - {} ({})", field.name, field.field_type);
        }
    }

    Ok(())
}

fn generate_config(source: &str, output: &PathBuf) -> anyhow::Result<()> {
    let template = match templates::get_template(source) {
        Some(t) => t,
        None => {
            error!("Unknown source type: {}", source);
            eprintln!(
                "Supported sources: qdrant, pinecone, weaviate, milvus, chromadb, supabase, elasticsearch, redis, json_file, csv_file"
            );
            std::process::exit(1);
        }
    };

    std::fs::write(output, template)?;
    println!("✅ Generated configuration: {:?}", output);
    println!(
        "   Edit the file and run: velesdb-migrate run --config {:?}",
        output
    );

    Ok(())
}

async fn auto_detect_and_generate(
    source_type: &str,
    url: &str,
    collection: &str,
    api_key: Option<&str>,
    output: &std::path::Path,
    dest_path: &std::path::Path,
) -> anyhow::Result<()> {
    use velesdb_migrate::connectors::create_connector;

    println!("🔍 Auto-detecting schema from {} source...", source_type);
    println!("   URL: {}", velesdb_migrate::redact::redact_url(url));
    println!("   Collection: {}", collection);

    let source_config = build_source_config(source_type, url, collection, api_key)?;

    let mut connector = create_connector(&source_config)?;

    println!("\n🔌 Connecting to source...");
    connector.connect().await?;

    println!("📊 Fetching schema...");
    let schema = connector.get_schema().await?;
    connector.close().await?;

    templates::print_schema_summary(&schema);

    let params = templates::AutoConfigParams {
        source_type,
        url,
        collection,
        api_key,
        dest_path,
        schema: &schema,
    };
    let config_yaml = templates::generate_auto_config(&params);

    std::fs::write(output, &config_yaml)?;

    println!("\n📝 Configuration generated: {:?}", output);
    println!("\n💡 Next steps:");
    println!("   1. Review and edit the config file");
    println!("   2. Verify column names (vector_column, id_column, payload_columns)");
    let [dry_run, real_run] = next_step_commands(output);
    println!("   3. Run: {}", printable(&dry_run));
    println!("   4. Run: {}", printable(&real_run));

    Ok(())
}

/// Builds a `SourceConfig` from CLI arguments for the detect command.
///
/// Delegates to [`velesdb_migrate::source_config_builder`] to avoid
/// duplicating the per-source match block.
fn build_source_config(
    source_type: &str,
    url: &str,
    collection: &str,
    api_key: Option<&str>,
) -> anyhow::Result<velesdb_migrate::config::SourceConfig> {
    use velesdb_migrate::source_config_builder::{self, SourceParams};

    let parsed_type = source_config_builder::parse_source_type(source_type)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let params = SourceParams {
        source_type: parsed_type,
        url,
        api_key,
        collection,
    };

    source_config_builder::build_source_config(&params).map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
