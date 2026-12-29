//! Exercise the released broker, including its command decoder, Cedar and durable files.
use std::{
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::Arc,
};

use dekopon_broker::{
    AuthenticatedContext, Broker, BrokerLimits, ChatScopeClaim, ChatTransportKind,
    ConstraintCatalog, ConstraintSet, Conversation, ConversationKind, IdentityDirectory,
    InvocationRequest, PolicyEngine, PolicyWorld, Trigger,
};
use dekopon_broker_host::{
    BrokerHostLimits, BrokerProviderRegistry, CommandRunOutcome, Streams, asset::AssetInputs,
    skills,
};
use dekopon_capability::{
    EffectKind, ExecutionConstraints, InvocationOutcome, InvocationResult, StorageAccess,
    StorageConstraints, StorageInterface, StorageScope,
};
use dekopon_core::{Actor, RiskLevel};
use dekopon_storage_host::{OpenOptions, StorageGrantRequest, StorageHost, StorageLimits};
use dekopon_turso_sql_io::{
    DATABASE,
    turso_core::{Database, PlatformIO, SqliteDialect},
};
use serde_json::json;

// Expanded exactly as the gateway's newest_keys sends them.
const TABLE: &str = "SELECT name FROM sqlite_schema WHERE type = 'table' AND name = 'agent_fact'";
const KEYS: &str = "SELECT coalesce(substr(group_concat(replace(substr(key, 1, 200), char(10), ' ')
            || CASE WHEN length(key) > 200 THEN ' [cut]' ELSE '' END || char(10), ''), 1, 2048), '')
            FROM (SELECT key FROM agent_fact ORDER BY julianday(updated) DESC, key LIMIT 341)";
const INSERT: &str = "INSERT INTO agent_fact(key, value, source, updated) VALUES ('clue', 'red', 'map', CURRENT_TIMESTAMP)";
const EMPTY: &str = r#"{"results":[{"rows":[]}]}"#;

const POLICY: &str = r#"
@id("edit-garden") permit(principal == Dekopon::Principal::"editor",
       action in [Dekopon::Action::"memory.read", Dekopon::Action::"memory.write"],
       resource == Dekopon::Memory::"garden");
@id("edit-archive") permit(principal == Dekopon::Principal::"editor",
       action in [Dekopon::Action::"memory.read", Dekopon::Action::"memory.write"],
       resource == Dekopon::Memory::"archive");
@id("read-guide") permit(principal == Dekopon::Principal::"editor",
       action == Dekopon::Action::"memory.read", resource == Dekopon::Memory::"guide");
@id("read-garden") permit(principal == Dekopon::Principal::"reader",
       action == Dekopon::Action::"memory.read", resource == Dekopon::Memory::"garden");
"#;

fn context(who: &str) -> AuthenticatedContext {
    AuthenticatedContext::attested_chat(
        who.parse().unwrap(),
        Actor::Agent {
            agent: "scribe".parse().unwrap(),
        },
        "gateway".parse().unwrap(),
        format!("drn:slack:user:t1234:{who}").parse().unwrap(),
        ChatScopeClaim {
            transport: "test".parse().unwrap(),
            kind: ChatTransportKind::Slack,
            conversation: Conversation {
                kind: ConversationKind::Channel,
                container: Some("t1234".into()),
                id: "c1234".into(),
                thread: None,
            },
            trigger: Trigger::Message,
            delivery: None,
            participant: None,
            level: None,
            github: None,
        },
    )
    .unwrap()
}

fn component() -> PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .map_or_else(|| PathBuf::from("memory-provider.wasm"), PathBuf::from)
        .canonicalize()
        .expect("build memory-provider.wasm before testing")
}

async fn start(root: &Path) -> Broker {
    let storage = StorageHost::open(root, StorageLimits::default()).unwrap();
    let registry = BrokerProviderRegistry::load_with_storage(
        [component()],
        BrokerHostLimits::default(),
        Some(storage),
    )
    .await
    .unwrap();
    let ids = ["memory.read", "memory.write"].map(|id| id.parse().unwrap());
    let world = PolicyWorld::new(
        ["editor", "reader"].map(|id| id.parse().unwrap()),
        registry
            .capabilities()
            .map(|(provider, cap)| (cap.id.clone(), provider.clone())),
    )
    .unwrap()
    .with_memories(
        ["garden", "archive", "guide"].map(|id| id.parse().unwrap()),
        ids.clone(),
    );
    let policy = PolicyEngine::new(POLICY, &world).unwrap();
    let set = |effect, risk, access| ConstraintSet {
        provider: "memory".parse().unwrap(),
        effect,
        risk,
        egress_profile: None,
        constraints: ExecutionConstraints {
            storage: Some(StorageConstraints {
                interface: StorageInterface::DurableFiles,
                scope: StorageScope::Memory,
                access,
                namespace: None,
                retention: Default::default(),
                isolation: Default::default(),
            }),
            ..Default::default()
        },
    };
    let [read, write] = ids;
    let constraints = ConstraintCatalog::new([
        (
            read,
            set(
                EffectKind::ReadOnly,
                RiskLevel::Low,
                StorageAccess::ReadOnly,
            ),
        ),
        (
            write,
            set(
                EffectKind::LocalWrite,
                RiskLevel::Medium,
                StorageAccess::ReadWrite,
            ),
        ),
    ])
    .unwrap()
    .with_memories(
        serde_json::from_value(json!({
            "garden": {"about": "Planting notes"},
            "archive": {"about": "Earlier notes", "agent": "scribe", "namespace": "old-store"},
            "guide": {"about": "Growing tips"}
        }))
        .unwrap(),
    )
    .unwrap();
    Broker::new(
        registry,
        "broker".parse().unwrap(),
        policy,
        constraints,
        IdentityDirectory::empty(),
        BrokerLimits::default(),
    )
    .unwrap()
}

async fn command(
    broker: &Broker,
    who: &str,
    args: &[&str],
    stdin_piped: bool,
) -> CommandRunOutcome {
    let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    broker
        .run_command(&context(who), None, None, "memory", &argv, stdin_piped)
        .await
        .unwrap()
}

async fn proposal(broker: &Broker, who: &str, args: &[&str]) -> InvocationRequest {
    request(args, command(broker, who, args, false).await)
}

fn request(args: &[&str], outcome: CommandRunOutcome) -> InvocationRequest {
    let CommandRunOutcome::Proposed {
        capability,
        memory,
        input,
        secret_use,
    } = outcome
    else {
        panic!("expected a proposal for {args:?}, got {outcome:?}")
    };
    assert_eq!(
        memory.as_ref().map(|name| name.as_str()),
        args.first().copied()
    );
    InvocationRequest {
        id: "test-call".parse().unwrap(),
        trace_parent: "00-00000000000000000000000000000001-0000000000000001-00"
            .parse()
            .unwrap(),
        capability,
        input,
        memory,
        secret_use,
    }
}

fn streams(writer: UnixStream, stdin: Option<UnixStream>) -> AssetInputs {
    AssetInputs {
        streams: Some(Streams {
            stdin: stdin.map(Into::into),
            stdout: writer.into(),
        }),
        ..Default::default()
    }
}

async fn invoke(
    broker: &Broker,
    who: &str,
    request: InvocationRequest,
) -> (InvocationResult, String) {
    invoke_with_stdin(broker, who, request, None).await
}

async fn invoke_with_stdin(
    broker: &Broker,
    who: &str,
    request: InvocationRequest,
    stdin: Option<UnixStream>,
) -> (InvocationResult, String) {
    let (writer, reader) = UnixStream::pair().unwrap();
    let assets = streams(writer, stdin);
    let stdout = tokio::task::spawn_blocking(move || std::io::read_to_string(reader).unwrap());
    let call = broker
        .invoke(&context(who), None, None, request, assets)
        .await
        .unwrap();
    (call.result, stdout.await.unwrap())
}

async fn pipe(broker: &Broker, who: &str, arg: &str, sql: &str) -> (InvocationResult, String) {
    let args = ["garden", arg];
    let request = request(&args, command(broker, who, &args, true).await);
    let (stdin, mut writer) = UnixStream::pair().unwrap();
    let sql = sql.to_owned();
    let feed = tokio::task::spawn_blocking(move || writer.write_all(sql.as_bytes()));
    let response = invoke_with_stdin(broker, who, request, Some(stdin)).await;
    if let Err(error) = feed.await.unwrap() {
        // A denial or an explicit SQL argument can close stdin without reading it.
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    response
}

async fn run(broker: &Broker, who: &str, args: &[&str]) -> String {
    let request = proposal(broker, who, args).await;
    let (result, stdout) = invoke(broker, who, request).await;
    assert_eq!(
        result.outcome,
        InvocationOutcome::Succeeded,
        "{args:?} {result:?}"
    );
    assert_eq!(result.exit_status, None);
    stdout
}

async fn denied(broker: &Broker, who: &str, args: &[&str]) -> String {
    let request = proposal(broker, who, args).await;
    let (result, stdout) = invoke(broker, who, request).await;
    assert_eq!(result.outcome, InvocationOutcome::Denied, "{result:?}");
    assert!(stdout.is_empty());
    result.detail.unwrap().message
}

#[test]
fn embedded_skill() {
    let files = skills::read(&"memory".parse().unwrap(), &fs::read(component()).unwrap()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].bytes, include_bytes!("../skills/memory/SKILL.md"));
}

#[tokio::test(flavor = "multi_thread")]
async fn named_memories() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let root = temp.path().canonicalize().unwrap().join("storage");
    seed_archive(&root);
    let broker = start(&root).await;
    gateway_queries(&broker, &root).await;
    existing_notes(&broker).await;
    help_and_usage(&broker).await;
    drop(broker);

    let broker = start(&root).await;
    read_only_grant(&broker, &root).await;
    piped_statements(&broker).await;
    write_failures(&broker).await;
}

async fn piped_statements(broker: &Broker) {
    let (result, stdout) = pipe(broker, "reader", "-", "SELECT 1").await;
    assert_eq!(result.outcome, InvocationOutcome::Denied);
    assert!(stdout.is_empty());
    assert_eq!(
        result.detail.unwrap().message,
        "memory.write can't open a memory named garden here. Open here:\n- garden (read-only): Planting notes"
    );

    let (result, stdout) = pipe(broker, "reader", "SELECT 1", "SELECT 2").await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded);
    assert_eq!(stdout, r#"{"results":[{"rows":[[1]]}]}"#);
    let mut query = String::from("SELECT 1");
    query.extend(std::iter::repeat_n(' ', 1024 * 1024 - query.len()));
    let (result, rows) = pipe(broker, "editor", "-", &query).await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(rows, stdout);
    query.push(' ');
    let (result, rows) = pipe(broker, "editor", "-", &query).await;
    assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
    assert!(result.detail.unwrap().message.contains("exceeds 1 MiB"));
    assert!(rows.is_empty());

    let value = format!("'quoted'\n{}\n\"end\"", "x".repeat(100_000));
    let sql = format!(
        "INSERT INTO agent_fact(key, value) VALUES ('script', '{}')",
        value.replace('\'', "''")
    );
    let (result, stdout) = pipe(broker, "editor", "-", &sql).await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(stdout, EMPTY);
    let read = "SELECT value FROM agent_fact WHERE key = 'script'";
    let stdout = run(broker, "reader", &["garden", read]).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
        json!({"results":[{"rows":[[value]]}]})
    );
}

async fn write_failures(broker: &Broker) {
    // Several overflow pages fit in the log, but the full archive refuses the checkpoint.
    let sql = "INSERT INTO agent_fact(key, value) VALUES ('extra', zeroblob(20000)) RETURNING key";
    let request = proposal(broker, "editor", &["archive", sql]).await;
    let (result, stdout) = invoke(broker, "editor", request).await;
    assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
    assert_eq!(result.error.as_deref(), Some("storage-quota"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
        json!({
            "results": [{"rows": [["extra"]]}],
            "saved": "The statement ran and its changes are saved. Sending it again would do it twice."
        })
    );
    let read = "SELECT length(value) FROM agent_fact WHERE key = 'extra'";
    assert_eq!(
        run(broker, "editor", &["archive", read]).await,
        r#"{"results":[{"rows":[[20000]]}]}"#
    );

    // Closing still fails after the rollback, but BEGIN saved nothing.
    let request = proposal(broker, "editor", &["archive", "BEGIN"]).await;
    let (result, stdout) = invoke(broker, "editor", request).await;
    assert_eq!(result.error.as_deref(), Some("storage-quota"));
    assert_eq!(stdout, EMPTY);

    let request = proposal(broker, "editor", &["garden", "BEGIN"]).await;
    let (result, stdout) = invoke(broker, "editor", request).await;
    let (piped, rows) = pipe(broker, "editor", "-", "BEGIN").await;
    assert_eq!(piped.outcome, result.outcome);
    assert_eq!(
        piped.detail.as_ref().unwrap().message,
        result.detail.as_ref().unwrap().message
    );
    assert_eq!(rows, stdout);
    assert_eq!(result.outcome, InvocationOutcome::Failed);
    assert_eq!(stdout, EMPTY);
    assert_eq!(
        result.detail.unwrap().message,
        "Each memory command is one statement on its own, so a transaction can't span commands. Nothing was saved. Send each change without BEGIN.\n"
    );
}

async fn gateway_queries(broker: &Broker, root: &Path) {
    let before = stored_files(root);
    assert_eq!(before.len(), 1);
    assert_eq!(
        denied(broker, "editor", &[]).await,
        "memory.read needs the name of a memory. Open here:\n- archive: Earlier notes\n- garden: Planting notes\n- guide (read-only): Growing tips"
    );
    for (sql, message) in [
        (
            " \n",
            "No SQL was piped in. Pipe one statement to `memory NAME -`.",
        ),
        (
            &format!("{INSERT}; SELECT 1"),
            "Pass one SQL statement. See memory --help.",
        ),
    ] {
        let (result, stdout) = pipe(broker, "editor", "-", sql).await;
        assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
        assert_eq!(result.exit_status.unwrap().get(), 2);
        assert_eq!(result.detail.unwrap().message.trim_end(), message);
        assert!(stdout.is_empty());
    }
    let (result, stdout) = pipe(broker, "editor", "-", "SELECT 1").await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(stdout, EMPTY);
    assert_eq!(run(broker, "editor", &["garden", TABLE]).await, EMPTY);
    assert!(
        stored_files(root) == before,
        "the first read created a file"
    );
    assert_eq!(run(broker, "editor", &["garden", INSERT]).await, EMPTY);
    assert_eq!(
        run(broker, "editor", &["garden", TABLE]).await,
        r#"{"results":[{"rows":[["agent_fact"]]}]}"#
    );
    assert_eq!(
        run(broker, "editor", &["garden", KEYS]).await,
        r#"{"results":[{"rows":[["clue\n"]]}]}"#
    );
    assert_eq!(
        run(
            broker,
            "editor",
            &["garden", "SELECT NULL, 42, 0.5, 'a''b', x'0102'"]
        )
        .await,
        r#"{"results":[{"rows":[[null,42,0.5,"a'b",{"blob":2}]]}]}"#
    );
    let missing = proposal(broker, "editor", &["garden", "SELECT * FROM absent"]).await;
    let (result, stdout) = invoke(broker, "editor", missing).await;
    assert!(
        result
            .detail
            .unwrap()
            .message
            .contains("no such table: absent")
    );
    assert_eq!(result.outcome, InvocationOutcome::Failed);
    assert!(stdout.is_empty());
}

async fn existing_notes(broker: &Broker) {
    assert_eq!(run(broker, "editor", &["archive", INSERT]).await, EMPTY);
    assert_eq!(
        run(
            broker,
            "editor",
            &["archive", "SELECT * FROM agent_fact WHERE key = 'old'"]
        )
        .await,
        r#"{"results":[{"rows":[["old","blue","chart","2020-01-01"]]}]}"#
    );
    assert_eq!(
        run(
            broker,
            "editor",
            &["archive", "SELECT key FROM agent_fact ORDER BY key"]
        )
        .await,
        r#"{"results":[{"rows":[["clue"],["old"]]}]}"#
    );
}

async fn help_and_usage(broker: &Broker) {
    let help = command(broker, "editor", &["--help"], false).await;
    let CommandRunOutcome::Rendered {
        stdout, status: 0, ..
    } = help
    else {
        panic!("{help:?}")
    };
    assert!(stdout.len() < 2048);
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("memory garden -") && line.contains("memory.write"))
    );
    assert!(stdout.contains("memory alone"));
    assert!(stdout.contains("What would you do differently"));
    let examples = stdout
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("memory garden \"")?
                .strip_suffix('"')
        })
        .collect::<Vec<_>>();
    assert_eq!(examples.len(), 3);
    for sql in examples {
        assert_eq!(run(broker, "editor", &["garden", sql]).await, EMPTY);
    }
    let invalid = command(broker, "editor", &["bad name", TABLE], false).await;
    let CommandRunOutcome::Rendered {
        status: 2, stderr, ..
    } = invalid
    else {
        panic!("{invalid:?}")
    };
    assert!(
        stderr.contains("memory identifier contains invalid character"),
        "{stderr}"
    );
}

async fn read_only_grant(broker: &Broker, root: &Path) {
    let before = stored_files(root);
    assert_eq!(
        denied(broker, "reader", &[]).await,
        "memory.read needs the name of a memory. Open here:\n- garden (read-only): Planting notes"
    );
    for name in ["archive", "unknown"] {
        assert_eq!(
            denied(broker, "reader", &[name, TABLE]).await,
            format!(
                "memory.read can't open a memory named {name} here. Open here:\n- garden (read-only): Planting notes"
            )
        );
    }
    assert_eq!(
        denied(
            broker,
            "reader",
            &["garden", "INSERT INTO agent_fact(key) VALUES ('other')"]
        )
        .await,
        "memory.write can't open a memory named garden here. Open here:\n- garden (read-only): Planting notes"
    );
    // Bypass the parser to exercise the read grant itself.
    let mut request = proposal(broker, "reader", &["garden", TABLE]).await;
    request.input = json!({"sql": "DELETE FROM agent_fact"});
    let (result, stdout) = invoke(broker, "reader", request).await;
    assert!(
        result
            .detail
            .unwrap()
            .message
            .contains("the database is open for reading only")
    );
    assert_eq!(result.outcome, InvocationOutcome::Failed);
    assert!(stdout.is_empty());
    // A disconnected reader must release the grant for the next call.
    let request = proposal(broker, "reader", &["garden", KEYS]).await;
    let (writer, reader) = UnixStream::pair().unwrap();
    drop(reader);
    let assets = streams(writer, None);
    let closed = broker
        .invoke(&context("reader"), None, None, request, assets)
        .await
        .unwrap();
    assert_eq!(
        closed.result.outcome,
        InvocationOutcome::Failed,
        "{closed:?}"
    );
    assert_eq!(closed.result.exit_status.unwrap().get(), 141);
    assert_eq!(
        run(
            broker,
            "reader",
            &["garden", "SELECT value FROM agent_fact"]
        )
        .await,
        r#"{"results":[{"rows":[["red"]]}]}"#
    );
    assert!(
        stored_files(root) == before,
        "the read grant changed stored files"
    );
}

// An earlier provider used an agent namespace. Seed it without calling memory.
fn seed_archive(root: &Path) {
    let path = root.with_file_name(DATABASE);
    let db = Database::open_file(
        Arc::new(PlatformIO::new().unwrap()),
        path.to_str().unwrap(),
        Arc::new(SqliteDialect),
    )
    .unwrap();
    let connection = db.connect().unwrap();
    // Four pages for the schema, tables and index. Each overflow page uses four bytes
    // to point to the next, leaving 4092 bytes of data on each of the remaining pages.
    connection
        .execute(
            "PRAGMA page_size = 4096;
        CREATE TABLE agent_fact(key TEXT PRIMARY KEY, value TEXT, source TEXT, updated TEXT);
        INSERT INTO agent_fact VALUES ('old', 'blue', 'chart', '2020-01-01');
        CREATE TABLE padding(data);
        INSERT INTO padding VALUES (zeroblob((4096 - 4) * (4096 - 4)));
        PRAGMA wal_checkpoint(TRUNCATE)",
        )
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().len(),
        StorageLimits::default().max_file_bytes
    );
    let storage = StorageHost::open(root, StorageLimits::default()).unwrap();
    let grant = storage
        .grant(StorageGrantRequest::new(
            "seed".parse().unwrap(),
            "old-store.write".parse().unwrap(),
            "old-store".parse().unwrap(),
            StorageInterface::DurableFiles,
            StorageAccess::ReadWrite,
            StorageScope::Agent,
            "scribe".parse().unwrap(),
            "slack",
            "test",
            "c1234",
            "c1234",
        ))
        .unwrap();
    let mut store = storage.begin(grant).unwrap();
    let file = store
        .vfs_open(
            DATABASE,
            OpenOptions {
                write: true,
                create_new: true,
                ..Default::default()
            },
        )
        .unwrap();
    store
        .vfs_write_at(file, 0, &fs::read(path).unwrap())
        .unwrap();
    store.vfs_close(file).unwrap();
    store.commit().unwrap();
}

fn stored_files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(stored_files(&path));
        } else if root.ends_with("data") {
            files.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    files
}
