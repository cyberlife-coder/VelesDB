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

/// Print REPL help message
pub fn print_help() {
    println!("\n{}", "VelesQL REPL Commands".bold().underline());
    println!();
    println!("  {}           Show this help", ".help".yellow());
    println!("  {}           Exit the REPL", ".quit".yellow());
    println!("  {}     List all collections", ".collections".yellow());
    println!("  {}     Show collection schema", ".schema <name>".yellow());
    println!(
        "  {}   Detailed collection stats",
        ".describe <name>".yellow()
    );
    println!(
        "  {}      Count records in collection",
        ".count <name>".yellow()
    );
    println!("  {}  Show N sample records", ".sample <name> [n]".yellow());
    println!(
        "  {} Browse with pagination",
        ".browse <name> [page]".yellow()
    );
    println!("  {} Export to JSON file", ".export <name> [file]".yellow());
    println!(
        "  {} Collection health snapshot",
        ".diagnostics <name>".yellow()
    );
    println!(
        "  {}       Toggle timing display",
        ".timing on|off".yellow()
    );
    println!(
        "  {}        Set output format",
        ".format table|json".yellow()
    );
    println!("  {}          Clear screen", ".clear".yellow());
    println!();
    println!("{}", "Data & Index Commands:".bold().underline());
    println!();
    println!(
        "  {}      Show query execution plan",
        ".explain <query>".yellow()
    );
    println!(
        "  {} Scroll with cursor pagination",
        ".scroll <name> [batch_size] [cursor]".yellow()
    );
    println!(
        "  {}    Analyze collection statistics",
        ".analyze <name>".yellow()
    );
    println!(
        "  {}    List indexes on collection",
        ".indexes <name>".yellow()
    );
    println!(
        "  {} Delete points by ID",
        ".delete <name> <id> [id2..]".yellow()
    );
    println!(
        "  {} Upsert a point (vector + payload)",
        ".upsert <col> <id> <vector> [payload]".yellow()
    );
    println!(
        "  {}      Flush collection to disk",
        ".flush <name>".yellow()
    );
    println!(
        "  {} Create index",
        ".create-index <name> <field> [--type secondary|property|range]".yellow()
    );
    println!(
        "  {}  Drop index",
        ".drop-index <name> <label> <prop>".yellow()
    );
    println!();
    println!("{}", "Advanced Search:".bold().underline());
    println!();
    println!(
        "  {} Sparse-only search",
        ".sparse-search <name> <idx> <json> [k]".yellow()
    );
    println!(
        "  {} Dense+sparse hybrid",
        ".hybrid-sparse <name> <dense> <sparse> [k] [--strategy rrf|average|max|weighted|relative_score]"
            .yellow()
    );
    println!("  {}        Show query guard-rails", ".guardrails".yellow());
    println!(
        "  {}   ReAct agent (bounded, whitelisted tools)",
        ".agent <q>".yellow()
    );
    println!(
        "  {} Agent tools / cap / transcript export",
        ".agent tools|max-iterations [N]|save <file>".yellow()
    );
    println!();
    println!("{}", "Graph Commands:".bold().underline());
    println!();
    println!(
        "  {} Add edge",
        ".graph add-edge <col> <id> <src> <tgt> <label>".yellow()
    );
    println!(
        "  {}       List edges",
        ".graph edges <col> [--label X]".yellow()
    );
    println!(
        "  {}         Node degree",
        ".graph degree <col> <node>".yellow()
    );
    println!(
        "  {}   Traverse graph",
        ".graph traverse <col> <src> [--algo bfs|dfs]".yellow()
    );
    println!(
        "  {} Neighbors",
        ".graph neighbors <col> <node> [--direction in|out|both]".yellow()
    );
    println!(
        "  {}  Remove edge",
        ".graph remove-edge <col> <edge_id>".yellow()
    );
    println!("  {}          Graph stats", ".graph count <col>".yellow());
    println!(
        "  {} Embedding search",
        ".graph search <col> <vector> [k]".yellow()
    );
    println!(
        "  {} Store payload",
        ".graph store-payload <col> <node> <json> [--vector <json>]".yellow()
    );
    println!(
        "  {}  Get payload",
        ".graph get-payload <col> <node>".yellow()
    );
    println!(
        "  {}    List nodes",
        ".graph nodes <col> [--page N]".yellow()
    );
    println!("  {}           Full graph help", ".graph help".yellow());
    println!();
    println!("{}", "Session Commands:".bold().underline());
    println!();
    println!(
        "  {}   Set session parameter",
        "\\set <key> <value>".yellow()
    );
    println!("  {}       Show session settings", "\\show [key]".yellow());
    println!("  {}      Reset settings", "\\reset [key]".yellow());
    println!(
        "  {}     Select active collection",
        "\\use <collection>".yellow()
    );
    println!("  {}             Database information", "\\info".yellow());
    println!("  {} Quick benchmark", "\\bench <col> [n] [k]".yellow());
    println!();
    println!("{}", "History & Results:".bold().underline());
    println!();
    println!("  {}           Command history", "\\history".yellow());
    println!("  {}   Save last query to file", "\\save <file>".yellow());
    println!(
        "  {} Save last result as JSON",
        "\\save --result <file>".yellow()
    );
    println!("  {}        Run a script file", "\\load <file>".yellow());
    println!(
        "  {} Re-run last query N times",
        "\\watch [secs] [count]".yellow()
    );
    println!("  {} Edit last query in $EDITOR", "\\edit".yellow());
    println!("  {} Copy result to clipboard", "\\copy [query]".yellow());
    println!();
    println!("{}", "Multiple databases:".bold().underline());
    println!();
    println!(
        "  {} Attach a second database",
        "\\attach <db_path> [alias]".yellow()
    );
    println!("  {}  List attached databases", "\\databases".yellow());
    println!(
        "  {}   Switch active database",
        "\\connect <alias>".yellow()
    );
    println!("  {}   Detach a database", "\\detach <alias>".yellow());
    println!();
    println!(
        "  {}",
        "CLI-style lines work too: `collection list` → `.collections`,".dimmed()
    );
    println!(
        "  {}",
        "`query execute <sql>` runs the SQL; unmappable ones get a hint.".dimmed()
    );
    println!();
    print_session_settings_help();
    println!("{}", "VelesQL (type any SQL directly):".bold().underline());
    println!();
    println!(
        "  {}",
        "SELECT * FROM docs WHERE category = 'tech' LIMIT 10;"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "SELECT * FROM docs WHERE vector NEAR [0.1, 0.2, 0.3] LIMIT 5;"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "SELECT * FROM docs WHERE similarity(vector, [0.1, 0.2]) > 0.8 LIMIT 10;"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "SELECT * FROM docs WHERE content MATCH 'rust' LIMIT 10;"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "CREATE COLLECTION test (dimension = 4, metric = 'cosine');"
            .italic()
            .white()
    );
    println!("  {}", "DROP COLLECTION test;".italic().white());
    println!(
        "  {}",
        "SELECT EDGES FROM kg WHERE label = 'KNOWS';"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "MATCH (a)-[:KNOWS]->(b) RETURN a, b LIMIT 10;  (needs \\use <col>)"
            .italic()
            .white()
    );
    println!(
        "  {}",
        "SELECT category, COUNT(*) FROM docs GROUP BY category;"
            .italic()
            .white()
    );
    println!();
    println!(
        "  {}",
        "Tip: Use '.upsert <col> <id> <vector> [payload]' to insert vectors.".dimmed()
    );
    println!(
        "  {}",
        "Note: $parameter vectors require REST API. Use literal [0.1, ...] in REPL.".dimmed()
    );
    println!();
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
