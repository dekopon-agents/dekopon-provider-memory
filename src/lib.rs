use std::io::{Read as _, Write as _};
use std::sync::Arc;

use dekopon_core::MemoryName;
use dekopon_provider_sdk as sdk;
use dekopon_turso_sql_io::{
    read_only_message,
    turso_core::{Connection, LimboError, Numeric, Value},
    with_database, with_database_read_only,
};
use schemars::JsonSchema;
use sdk::provider::{
    Capability, Code, DurableFiles, Failure, Proposal, Provider, Stdout, Storage, Usage,
};
use sdk::{EffectKind, RiskLevel};
use serde::{Deserialize, Serialize};
use serde_json::json;
use turso_parser::{
    ast::{Cmd, Stmt},
    parser::Parser,
};

#[cfg(target_arch = "wasm32")]
mod entropy;

sdk::skills!("memory/SKILL.md");

const MAX_STDIN_BYTES: u64 = 1024 * 1024;
const EMPTY_PIPE: &str = "No SQL was piped in. Pipe one statement to `memory NAME -`.";

#[derive(clap::Parser)]
#[command(
    name = "memory",
    override_usage = "memory [NAME SQL]",
    about = "Read or save a note for the next conversation",
    after_help = r#"Run memory alone for the names open here. The broker lists them in a refusal and marks read-only memories. Choose by description. A lookup costs about a second.

Replace garden with an open name. Quote one SQL statement or pipe it in. Double any single quote inside a SQL value.

  memory garden "SELECT key, value, source, updated FROM agent_fact WHERE key LIKE '%seed%'"
  memory garden "INSERT OR REPLACE INTO agent_fact(key, value, source, updated) VALUES ('seed-data', 'Staging resets every Monday, so seed it again.', 'observed the reset', CURRENT_TIMESTAMP)"
  memory garden "DELETE FROM agent_fact WHERE key = 'seed-data'"
  printf 'SELECT 1' | memory garden -  # Up to 1 MiB. Requires memory.write even for queries.

The first write creates agent_fact. A new memory reads as empty. Read results[0].rows for the rows in column order.

What would you do differently next time? Keep a correction and why, a local meaning, where to look or a dead end worth avoiding. Skip conversation summaries, copies of code or docs, work in progress, secrets and private details. Notes can be stale and grant no permission.

The next conversation sees the key first. Name the subject as someone would ask about it. Give the fact, what to do and how you know. Look first, replace the same key to correct it, and delete notes you would no longer save."#
)]
struct Args {
    /// An open memory
    #[arg(requires = "sql")]
    name: Option<MemoryName>,
    /// One quoted statement or - for stdin (requires memory.write)
    #[arg(allow_hyphen_values = true)]
    sql: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input<S = String> {
    sql: S,
}

// Only memory.write accepts an explicit null in place of the SQL string.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum WriteSql {
    Argument(String),
    Stdin,
}

struct Memory;
struct Read;
struct Write;

impl Provider for Memory {
    const ID: &'static str = "memory";
    const COMMAND_WORDS: &'static [&'static str] = &["memory"];
    const DESCRIPTION: &'static str = "Read and write notes in a named memory";
    type Args = Args;
    type Capabilities = (Read, Write);

    fn propose(args: Args, stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        let Some(sql) = args.sql else {
            // The broker answers an unnamed read with the memories open here.
            return Ok(Proposal::to::<Read>(Input {
                sql: "SELECT 1".into(),
            }));
        };
        let sql = if sql == "-" {
            if !stdin_piped {
                return Err(Usage::new(EMPTY_PIPE));
            }
            WriteSql::Stdin
        } else if is_query(&sql).map_err(|error| Usage::new(error.to_string()))? {
            return Ok(Proposal::to::<Read>(Input { sql }));
        } else {
            WriteSql::Argument(sql)
        };
        Ok(Proposal::to::<Write>(Input { sql }))
    }
}

fn is_query(sql: &str) -> Result<bool, Error> {
    let mut parser = Parser::new(sql.as_bytes());
    let parse_error = |error| Error::Usage(format!("{error}. Check the SQL with memory --help."));
    let (Some(command), None) = (
        parser.next_cmd().map_err(parse_error)?,
        parser.next_cmd().map_err(parse_error)?,
    ) else {
        return Err(Error::Usage(
            "Pass one SQL statement. See memory --help.".into(),
        ));
    };
    Ok(match &command {
        Cmd::Explain(_) | Cmd::ExplainQueryPlan { .. } | Cmd::Stmt(Stmt::Select(_)) => true,
        Cmd::Stmt(Stmt::Pragma { name, body }) => {
            match name.name.as_str().to_ascii_lowercase().as_str() {
                "wal_checkpoint" => false,
                "table_info" | "table_xinfo" | "table_list" | "index_info" | "index_xinfo"
                | "index_list" | "foreign_key_list" | "integrity_check" | "quick_check" => true,
                _ => body.is_none(),
            }
        }
        Cmd::Stmt(_) => false,
    })
}

impl sdk::export_bindings::Guest for Memory {
    fn describe() -> String {
        sdk::__typed_describe::<Self>()
    }

    fn invoke(capability: String, input: String) -> Result<(), u8> {
        sdk::__typed_invoke::<Self>(&capability, &input)
    }

    fn run_command(argv: Vec<String>, stdin_piped: bool) -> String {
        // The adapter pins SDK 0.133. Replace this with Proposal::with_memory on 0.134.
        // Clap has validated the first positional as a MemoryName on every named proposal.
        let mut result = json!(sdk::command::<Self>(&argv, stdin_piped));
        if result["outcome"] == "proposed"
            && let Some(name) = argv.iter().find(|word| *word != "--")
        {
            result["memory"] = json!(name);
        }
        result.to_string()
    }
}
sdk::export_bindings::export!(Memory with_types_in sdk::export_bindings);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    Usage(String),
    #[error("Cannot read piped SQL: {0}. Check the input stream.")]
    Stdin(#[source] std::io::Error),
    #[error("Piped SQL must be UTF-8: {0}. Check the input encoding.")]
    Encoding(#[from] std::string::FromUtf8Error),
    #[error("Piped SQL exceeds 1 MiB. Send a shorter statement.")]
    TooLong,
    #[error("{0}: {1}. Check the memory storage before retrying.")]
    Storage(&'static str, String),
    #[error(
        "the statement ran and its changes are saved, but closing the database failed ({0}); sending it again would do it twice"
    )]
    Saved(String),
    #[error(
        "Each memory command is one statement on its own, so a transaction can't span commands. Nothing was saved. Send each change without BEGIN."
    )]
    OpenTransaction,
    #[error("{}. Check the statement and memory --help.", read_only_message(.0))]
    Sql(#[from] LimboError),
    #[error("Cannot write results: {0}. Check the output stream.")]
    Output(#[from] std::io::Error),
    #[error("Cannot encode a row: {0}. Try selecting fewer columns.")]
    Row(#[from] serde_json::Error),
}

impl Failure for Error {
    fn code(&self) -> Code {
        match self {
            Self::Usage(_) => Code::USAGE,
            Self::Stdin(_) | Self::Encoding(_) | Self::TooLong => Code::INVALID_INPUT,
            Self::Storage(..) | Self::Saved(_) | Self::OpenTransaction => Code::new("storage"),
            Self::Sql(_) => Code::new("sql"),
            Self::Output(_) | Self::Row(_) => Code::new("output"),
        }
    }
}

impl Capability for Read {
    type Provider = Memory;
    const NAME: &'static str = "read";
    const DESCRIPTION: &'static str = "Query a memory without creating or changing it";
    const EFFECT: EffectKind = EffectKind::ReadOnly;
    const RISK: RiskLevel = RiskLevel::Low;
    type Input = Input;
    type Needs = Storage<DurableFiles>;
    type Error = Error;

    fn run(input: Input, storage: Self::Needs, out: &mut Stdout) -> Result<(), Error> {
        match with_database_read_only(storage, Error::Storage, |db, _| query(db, &input.sql, out))?
        {
            Some(()) => out.write_all(b"}")?,
            None => out.write_all(br#"{"results":[{"rows":[]}]}"#)?,
        }
        Ok(())
    }
}

fn piped_sql(stdin: impl std::io::Read) -> Result<String, Error> {
    let mut bytes = Vec::new();
    stdin
        .take(MAX_STDIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(Error::Stdin)?;
    if bytes.len() as u64 > MAX_STDIN_BYTES {
        return Err(Error::TooLong);
    }
    let sql = String::from_utf8(bytes)?;
    if sql.trim().is_empty() {
        return Err(Error::Usage(EMPTY_PIPE.into()));
    }
    Ok(sql)
}

impl Capability for Write {
    type Provider = Memory;
    const NAME: &'static str = "write";
    const DESCRIPTION: &'static str = "Run a statement that can change a memory";
    const EFFECT: EffectKind = EffectKind::LocalWrite;
    const RISK: RiskLevel = RiskLevel::Medium;
    type Input = Input<WriteSql>;
    type Needs = Storage<DurableFiles>;
    type Error = Error;

    fn run(input: Self::Input, storage: Self::Needs, out: &mut Stdout) -> Result<(), Error> {
        let sql = match input.sql {
            WriteSql::Argument(sql) => sql,
            WriteSql::Stdin => {
                let stdin =
                    sdk::provider::stdin().ok_or_else(|| Error::Usage(EMPTY_PIPE.into()))?;
                let sql = piped_sql(stdin)?;
                if is_query(&sql)? {
                    return Read::run(Input { sql }, storage, out);
                }
                sql
            }
        };
        let mut state = WriteState::Pending;
        let result = with_database(storage, Error::Storage, |db, _| {
            db.execute("CREATE TABLE IF NOT EXISTS agent_fact(key TEXT PRIMARY KEY, value TEXT, source TEXT, updated TEXT)")?;
            query(db, &sql, out)?;
            // The adapter rolls back an open transaction before it tries to checkpoint.
            state = if db.get_auto_commit() {
                WriteState::Committed
            } else {
                WriteState::Open
            };
            Ok(())
        });
        state.finish(result, out)
    }
}

enum WriteState {
    Pending,
    Open,
    Committed,
}

impl WriteState {
    fn finish(self, result: Result<(), Error>, out: &mut impl std::io::Write) -> Result<(), Error> {
        let result = match (self, result) {
            (Self::Pending, result) => return result,
            (Self::Committed, Err(Error::Storage("checkpoint", detail))) => {
                // The adapter wraps the cause in advice for a batch of statements.
                let cause = detail
                    .strip_prefix("every statement ran and its changes are saved, but closing the database failed (")
                    .and_then(|cause| cause.strip_suffix("); sending them again would do them twice"))
                    .unwrap_or(&detail);
                Err(Error::Saved(cause.to_owned()))
            }
            (Self::Open, Err(Error::Storage("open-transaction", _))) => Err(Error::OpenTransaction),
            (_, result) => result,
        };
        if matches!(result, Err(Error::Saved(_))) {
            out.write_all(br#","saved":"The statement ran and its changes are saved. Sending it again would do it twice.""#)?;
        }
        out.write_all(b"}")?;
        result
    }
}

// Leave the outer object open so a write can report a failed checkpoint after the rows.
fn query(db: &Arc<Connection>, sql: &str, out: &mut Stdout) -> Result<(), Error> {
    let mut statement = db.prepare(sql)?;
    let mut row = statement.run_one_step_blocking(|| Ok(()), || Ok(()))?;
    out.write_all(br#"{"results":[{"rows":["#)?;
    while let Some(current) = row {
        let values = current.get_values().map(|value| match value {
            Value::Null => serde_json::Value::Null,
            Value::Numeric(Numeric::Integer(n)) => json!(n),
            Value::Numeric(Numeric::Float(n)) => json!(f64::from(*n)),
            Value::Text(text) => json!(text.as_str()),
            Value::Blob(bytes) => json!({"blob": bytes.len()}),
        });
        out.write_all(&serde_json::to_vec(&values.collect::<Vec<_>>())?)?;
        row = statement.run_one_step_blocking(|| Ok(()), || Ok(()))?;
        if row.is_some() {
            out.write_all(b",")?;
        }
    }
    out.write_all(b"]}]")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdk::export_bindings::Guest;

    #[test]
    fn busy_checkpoint_warns_once_for_one_statement() {
        let detail = "every statement ran and its changes are saved, but closing the database failed (PRAGMA wal_checkpoint(TRUNCATE) returned busy); sending them again would do them twice";
        let mut out = br#"{"results":[{"rows":[]}]"#.to_vec();
        let error = WriteState::Committed
            .finish(Err(Error::Storage("checkpoint", detail.into())), &mut out)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the statement ran and its changes are saved, but closing the database failed (PRAGMA wal_checkpoint(TRUNCATE) returned busy); sending it again would do it twice"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
            json!({
                "results": [{"rows": []}],
                "saved": "The statement ran and its changes are saved. Sending it again would do it twice."
            })
        );
    }

    #[test]
    fn storage_failures_distinguish_committed_changes() {
        let message = |state: WriteState, stage| {
            state
                .finish(Err(Error::Storage(stage, "detail".into())), &mut Vec::new())
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            message(WriteState::Committed, "checkpoint"),
            "the statement ran and its changes are saved, but closing the database failed (detail); sending it again would do it twice"
        );
        assert_eq!(
            message(WriteState::Pending, "open"),
            "open: detail. Check the memory storage before retrying."
        );
        assert_eq!(
            message(WriteState::Open, "checkpoint"),
            "checkpoint: detail. Check the memory storage before retrying."
        );
    }

    fn command(args: &[&str]) -> serde_json::Value {
        let argv = args.iter().map(|arg| arg.to_string()).collect();
        serde_json::from_str(&Memory::run_command(argv, false)).unwrap()
    }

    #[test]
    fn dash_requires_a_pipe_and_proposes_a_named_write() {
        let missing = command(&["garden", "-"]);
        assert_eq!(missing["outcome"], "failed");
        assert_eq!(missing["error"]["code"], "usage");
        assert_eq!(
            missing["error"]["message"],
            "No SQL was piped in. Pipe one statement to `memory NAME -`."
        );
        let proposal = Memory::run_command(vec!["garden".into(), "-".into()], true);
        let proposal: serde_json::Value = serde_json::from_str(&proposal).unwrap();
        assert_eq!(proposal["capability"], "memory.write");
        assert_eq!(proposal["memory"], "garden");
        assert_eq!(proposal["input"], json!({"sql": null}));
        assert!(serde_json::from_value::<Input>(proposal["input"].clone()).is_err());
        assert!(serde_json::from_value::<Input<WriteSql>>(json!({})).is_err());
    }

    #[test]
    fn piped_sql_checks_the_byte_limit_before_utf8_and_rejects_blanks() {
        for empty in ["", " \t\n"] {
            let error = piped_sql(empty.as_bytes()).unwrap_err();
            assert_eq!(error.code(), Code::USAGE);
            assert_eq!(error.to_string(), EMPTY_PIPE);
        }
        let error = piped_sql(&[0xff][..]).unwrap_err();
        assert_eq!(error.code(), Code::INVALID_INPUT);
        assert!(error.to_string().contains("UTF-8"));
        let mut bytes = vec![b'x'; 1024 * 1024];
        bytes.extend_from_slice("é".as_bytes());
        assert!(matches!(piped_sql(bytes.as_slice()), Err(Error::TooLong)));
    }

    #[test]
    fn only_a_proposal_names_a_memory() {
        let list = command(&[]);
        assert_eq!(list["capability"], "memory.read");
        assert!(list.get("memory").is_none());
        let named = command(&["--", "a.b-1_c", "SELECT 1"]);
        assert_eq!(named["memory"], "a.b-1_c");
        assert_eq!(named["input"], json!({"sql": "SELECT 1"}));
        for args in [
            vec!["garden"],
            vec!["a..b", "SELECT 1"],
            vec!["garden", "SELECT 1", "DELETE FROM t"],
        ] {
            let error = command(&args);
            assert_eq!(error["status"], 2, "{error}");
            assert!(error.get("memory").is_none());
        }
    }

    #[test]
    fn parser_selects_the_capability() {
        for sql in [
            "-- comment\n SELECT ';' ; -- done",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "EXPLAIN DELETE FROM agent_fact",
            "EXPLAIN QUERY PLAN SELECT * FROM agent_fact",
            "PRAGMA table_info(agent_fact)",
            "PRAGMA user_version",
        ] {
            assert_eq!(
                command(&["garden", sql])["capability"],
                "memory.read",
                "{sql}"
            );
        }
        for sql in [
            "/* SELECT */ INSERT INTO t VALUES(1)",
            "WITH t AS (SELECT 1) DELETE FROM notes WHERE key IN (SELECT * FROM t)",
            "UPDATE t SET x = 1 RETURNING x",
            "CREATE TABLE t(x)",
            "PRAGMA user_version=1",
            "PRAGMA wal_checkpoint",
        ] {
            assert_eq!(
                command(&["garden", sql])["capability"],
                "memory.write",
                "{sql}"
            );
        }
    }

    #[test]
    fn rejects_empty_invalid_and_multiple_statements() {
        for sql in ["", "-- comment", "SELECT (", "SELECT 1; DELETE FROM t"] {
            let result = command(&["garden", sql]);
            assert_eq!(result["error"]["code"], "usage", "{result}");
            assert!(
                result["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("memory --help")
            );
        }
    }
}
