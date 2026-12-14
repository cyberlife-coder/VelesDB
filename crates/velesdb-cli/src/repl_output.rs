//! REPL output formatting module (EPIC-061/US-004 refactoring).
//!
//! Extracted from repl.rs to reduce file size and improve modularity.

use colored::Colorize;
use comfy_table::presets::UTF8_FULL;
use comfy_table::{Cell, Color, ContentArrangement, Table};
use std::collections::HashMap;

use crate::repl::{QueryKind, QueryResult};

/// Print query results in the specified format
///
/// In `json` format a SELECT always prints a JSON array — `[]` when nothing
/// matched — so a script parsing the output never meets a prose line.
pub fn print_result(result: &QueryResult, format: &str) {
    let machine = crate::output::is_machine(format);
    let json_select = result.kind == QueryKind::Select && machine;
    if result.rows.is_empty() && !json_select {
        let msg = match result.kind {
            QueryKind::Ddl => "DDL statement executed successfully.",
            QueryKind::Dml => "DML statement executed successfully.",
            QueryKind::Train => "TRAIN statement executed successfully.",
            QueryKind::Admin => "Admin statement executed successfully.",
            QueryKind::Introspection => "No collections found.",
            QueryKind::Select => "No results.",
        };
        println!("{}", msg.dimmed());
        return;
    }

    if machine {
        // Machine formats (json, jsonl, csv) always print the rows as a JSON
        // array — `[]` when nothing matched — so scripts never meet prose.
        match crate::output::print_machine(&result.rows, format) {
            Ok(()) => {}
            Err(e) => eprintln!("{}", format!("Failed to serialize output: {e}").red()),
        }
        return;
    }

    print_table(&result.rows);
}

/// Print results as a formatted table
pub fn print_table(rows: &[HashMap<String, serde_json::Value>]) {
    if rows.is_empty() {
        return;
    }

    // Collect all column names
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        for key in row.keys() {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
    }
    columns.sort();

    // Ensure 'id' is first if present
    if let Some(pos) = columns.iter().position(|c| c == "id") {
        columns.remove(pos);
        columns.insert(0, "id".to_string());
    }

    let mut table = Table::new();
    table
        .load_style(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic);

    // Header
    let header: Vec<Cell> = columns
        .iter()
        .map(|c| Cell::new(c).fg(Color::Cyan))
        .collect();
    table.set_header(header);

    // Rows
    for row in rows {
        let cells: Vec<Cell> = columns
            .iter()
            .map(|col| {
                let value = row.get(col).map_or("-".to_string(), |v| match v {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => "-".to_string(),
                    other => other.to_string(),
                });
                Cell::new(value)
            })
            .collect();
        table.add_row(cells);
    }

    println!("{table}");
}

/// One `.help` row: the command, then the padding and description printed
/// after it.
type HelpRow = (&'static str, &'static str);

/// The commands `.help` lists first, under its title.
const GENERAL_COMMANDS: &[HelpRow] = &[
    (".help", "           Show this help"),
    (".quit", "           Exit the REPL"),
    (".collections", "     List all collections"),
    (".schema <name>", "     Show collection schema"),
    (".describe <name>", "   Detailed collection stats"),
    (".count <name>", "      Count records in collection"),
    (".sample <name> [n]", "  Show N sample records"),
    (".browse <name> [page]", " Browse with pagination"),
    (".export <name> [file]", " Export to JSON file"),
    (".diagnostics <name>", " Collection health snapshot"),
    (".timing on|off", "       Toggle timing display"),
    (".format table|json", "        Set output format"),
    (".clear", "          Clear screen"),
];

/// `.help`'s "Data & Index Commands" section.
const DATA_INDEX_COMMANDS: &[HelpRow] = &[
    (".explain <query>", "      Show query execution plan"),
    (
        ".scroll <name> [batch_size] [cursor]",
        " Scroll with cursor pagination",
    ),
    (".analyze <name>", "    Analyze collection statistics"),
    (".indexes <name>", "    List indexes on collection"),
    (".delete <name> <id> [id2..]", " Delete points by ID"),
    (
        ".upsert <col> <id> <vector> [payload]",
        " Upsert a point (vector + payload)",
    ),
    (".flush <name>", "      Flush collection to disk"),
    (
        ".create-index <name> <field> [--type secondary|property|range]",
        " Create index",
    ),
    (".drop-index <name> <label> <prop>", "  Drop index"),
];

/// `.help`'s "Advanced Search" section.
const ADVANCED_SEARCH_COMMANDS: &[HelpRow] = &[
    (".sparse-search <name> <idx> <json> [k]", " Sparse-only search"),
    (".hybrid-sparse <name> <dense> <sparse> [k] [--strategy rrf|average|max|weighted|relative_score]", " Dense+sparse hybrid"),
    (".guardrails", "        Show query guard-rails"),
    (".agent <q>", "   ReAct agent (bounded, whitelisted tools)"),
    (".agent tools|max-iterations [N]|save <file>", " Agent tools / cap / transcript export"),
];

/// `.help`'s "Graph Commands" section.
const GRAPH_COMMANDS: &[HelpRow] = &[
    (
        ".graph add-edge <col> <id> <src> <tgt> <label>",
        " Add edge",
    ),
    (".graph edges <col> [--label X]", "       List edges"),
    (".graph degree <col> <node>", "         Node degree"),
    (
        ".graph traverse <col> <src> [--algo bfs|dfs]",
        "   Traverse graph",
    ),
    (
        ".graph neighbors <col> <node> [--direction in|out|both]",
        " Neighbors",
    ),
    (".graph remove-edge <col> <edge_id>", "  Remove edge"),
    (".graph count <col>", "          Graph stats"),
    (".graph search <col> <vector> [k]", " Embedding search"),
    (
        ".graph store-payload <col> <node> <json> [--vector <json>]",
        " Store payload",
    ),
    (".graph get-payload <col> <node>", "  Get payload"),
    (".graph nodes <col> [--page N]", "    List nodes"),
    (".graph help", "           Full graph help"),
];

/// `.help`'s "Session Commands" section.
const SESSION_COMMANDS: &[HelpRow] = &[
    ("\\set <key> <value>", "   Set session parameter"),
    ("\\show [key]", "       Show session settings"),
    ("\\reset [key]", "      Reset settings"),
    ("\\use <collection>", "     Select active collection"),
    ("\\info", "             Database information"),
    ("\\bench <col> [n] [k]", " Quick benchmark"),
];

/// `.help`'s "History & Results" section.
const HISTORY_RESULTS_COMMANDS: &[HelpRow] = &[
    ("\\history", "           Command history"),
    ("\\save <file>", "   Save last query to file"),
    ("\\save --result <file>", " Save last result as JSON"),
    ("\\load <file>", "        Run a script file"),
    ("\\watch [secs] [count]", " Re-run last query N times"),
    ("\\edit", " Edit last query in $EDITOR"),
    ("\\copy [query]", " Copy result to clipboard"),
];

/// `.help`'s "Multiple databases" section.
const MULTIPLE_DATABASES_COMMANDS: &[HelpRow] = &[
    ("\\attach <db_path> [alias]", " Attach a second database"),
    ("\\databases", "  List attached databases"),
    ("\\connect <alias>", "   Switch active database"),
    ("\\detach <alias>", "   Detach a database"),
];

/// The titled sections `.help` prints after [`GENERAL_COMMANDS`], in order.
const HELP_SECTIONS: &[(&str, &[HelpRow])] = &[
    ("Data & Index Commands:", DATA_INDEX_COMMANDS),
    ("Advanced Search:", ADVANCED_SEARCH_COMMANDS),
    ("Graph Commands:", GRAPH_COMMANDS),
    ("Session Commands:", SESSION_COMMANDS),
    ("History & Results:", HISTORY_RESULTS_COMMANDS),
    ("Multiple databases:", MULTIPLE_DATABASES_COMMANDS),
];

/// What `.help` says about CLI-style lines.
const CLI_STYLE_NOTES: &[&str] = &[
    "CLI-style lines work too: `collection list` → `.collections`,",
    "`query execute <sql>` runs the SQL; unmappable ones get a hint.",
];

/// The VelesQL statements `.help` shows as examples.
const VELESQL_EXAMPLES: &[&str] = &[
    "SELECT * FROM docs WHERE category = 'tech' LIMIT 10;",
    "SELECT * FROM docs WHERE vector NEAR [0.1, 0.2, 0.3] LIMIT 5;",
    "SELECT * FROM docs WHERE similarity(vector, [0.1, 0.2]) > 0.8 LIMIT 10;",
    "SELECT * FROM docs WHERE content MATCH 'rust' LIMIT 10;",
    "CREATE COLLECTION test (dimension = 4, metric = 'cosine');",
    "DROP COLLECTION test;",
    "SELECT EDGES FROM kg WHERE label = 'KNOWS';",
    "MATCH (a)-[:KNOWS]->(b) RETURN a, b LIMIT 10;  (needs \\use <col>)",
    "SELECT category, COUNT(*) FROM docs GROUP BY category;",
];

/// The notes `.help` closes with.
const VELESQL_NOTES: &[&str] = &[
    "Tip: Use '.upsert <col> <id> <vector> [payload]' to insert vectors.",
    "Note: $parameter vectors require REST API. Use literal [0.1, ...] in REPL.",
];

/// Print REPL help message
pub fn print_help() {
    println!("\n{}", "VelesQL REPL Commands".bold().underline());
    println!();
    print_help_rows(GENERAL_COMMANDS);
    for (title, rows) in HELP_SECTIONS {
        println!();
        println!("{}", title.bold().underline());
        println!();
        print_help_rows(rows);
    }
    println!();
    print_dimmed(CLI_STYLE_NOTES);
    println!();
    print_session_settings_help();
    println!("{}", "VelesQL (type any SQL directly):".bold().underline());
    println!();
    for example in VELESQL_EXAMPLES {
        println!("  {}", example.italic().white());
    }
    println!();
    print_dimmed(VELESQL_NOTES);
    println!();
}

/// One line per row: the command in yellow, then its description.
fn print_help_rows(rows: &[HelpRow]) {
    for (command, description) in rows {
        println!("  {}{description}", command.yellow());
    }
}

/// One dimmed, indented line per note.
fn print_dimmed(notes: &[&str]) {
    for note in notes {
        println!("  {}", note.dimmed());
    }
}

/// The `\set` settings, as `.help` lists them.
fn print_session_settings_help() {
    println!("{}", "Session Settings:".bold().underline());
    println!();
    println!(
        "  {} fast, balanced, accurate, perfect (unset: [search] of the --config file)",
        "mode".cyan()
    );
    println!("  {} 16-4096 (or auto from mode)", "ef_search".cyan());
    println!(
        "  {} Time budget in ms for every SELECT that returns rows (unset: the collection's limit)",
        "timeout_ms".cyan()
    );
    println!(
        "  {} Force reranking of a NEAR / similarity() search (true/false; unset: the engine decides)",
        "rerank".cyan()
    );
    println!("  {} Max results per query", "max_results".cyan());
    println!();
}
