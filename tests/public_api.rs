use fastcq::{FastCq, FastCqConfig};
use std::{error::Error, fs, path::Path};

#[tokio::test]
async fn public_consumer_opens_indexes_and_queries_without_storage_types()
-> Result<(), Box<dyn Error>> {
    let repository = tempfile::tempdir()?;
    let storage = tempfile::tempdir()?;
    fs::create_dir(repository.path().join("src"))?;
    fs::write(
        repository.path().join("src/lib.rs"),
        "pub fn validate_token(value: &str) -> bool { !value.is_empty() }\n",
    )?;

    let database_path = storage.path().join("codebase.cqdb");
    let fastcq = FastCq::open(FastCqConfig::new(&database_path)).await?;
    let indexed = fastcq
        .index_worktree(repository.path(), "fixture-head")
        .await?;

    assert_eq!(indexed.generation, 1);
    assert_eq!(indexed.files_parsed, 1);
    assert_eq!(indexed.files_reused, 0);

    let matches = fastcq.find_symbol("validate_token", 10).await?;
    let matches = matches.expect("published snapshot should be queryable");
    assert_eq!(matches.matches.len(), 1);
    assert_eq!(matches.matches[0].path, "src/lib.rs");

    let ast = fastcq
        .get_current_ast(Path::new("src/lib.rs"), 64)
        .await?
        .expect("indexed AST should be queryable");
    assert_eq!(ast.ast.node_type, "source_file");
    assert!(ast.node_count > 0);

    let subtree = fastcq
        .get_current_subtree("src/lib.rs", 0, 8)
        .await?
        .expect("root subtree should be queryable");
    assert_eq!(subtree.generation, indexed.generation);
    assert!(subtree.truncated || subtree.ast.node_type == "source_file");

    let functions = fastcq
        .search_structure("function_item", 10)
        .await?
        .expect("structural query should report snapshot coverage");
    assert_eq!(functions.revision, "fixture-head");
    assert!(!functions.matches.is_empty());
    assert_eq!(fastcq.verify_current().await?, 1);
    Ok(())
}

#[tokio::test]
async fn public_consumer_watch_reconciles_file_edits() -> Result<(), Box<dyn Error>> {
    let repository = tempfile::tempdir()?;
    let storage = tempfile::tempdir()?;
    let source = repository.path().join("lib.rs");
    fs::write(&source, "pub fn before() {}\n")?;

    let fastcq = std::sync::Arc::new(
        FastCq::open(FastCqConfig::new(storage.path().join("watch.cqdb"))).await?,
    );
    fastcq
        .index_worktree(repository.path(), "watch-head")
        .await?;
    let listener = fastcq.watch_worktree(repository.path().to_path_buf(), Default::default());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    fs::write(&source, "pub fn after() {}\n")?;

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let current = fastcq
                .find_symbol("after", 10)
                .await
                .expect("public symbol query should succeed");
            if current.is_some_and(|result| !result.matches.is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await?;

    listener.abort();
    Ok(())
}

#[tokio::test]
async fn public_open_reopens_supported_schema_and_rejects_unknown_version()
-> Result<(), Box<dyn Error>> {
    let storage = tempfile::tempdir()?;
    let supported_path = storage.path().join("supported.cqdb");
    {
        let fastcq = FastCq::open(FastCqConfig::new(&supported_path)).await?;
        let repository = tempfile::tempdir()?;
        fs::write(repository.path().join("lib.rs"), "pub fn stable() {}\n")?;
        fastcq
            .index_worktree(repository.path(), "schema-v1")
            .await?;
    }
    let reopened = FastCq::open(FastCqConfig::new(&supported_path)).await?;
    assert!(
        reopened
            .get_current_ast(Path::new("lib.rs"), 16)
            .await?
            .is_some()
    );

    let unsupported_path = storage.path().join("unsupported.cqdb");
    let connection = rusqlite::Connection::open(&unsupported_path)?;
    connection.execute_batch(
        "CREATE TABLE fastcq_schema (
           singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
           schema_version INTEGER NOT NULL
         );
         INSERT INTO fastcq_schema(singleton, schema_version) VALUES (1, 99);",
    )?;
    drop(connection);
    let error = match FastCq::open(FastCqConfig::new(&unsupported_path)).await {
        Ok(_) => panic!("unknown schema versions must not open"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), fastcq::FastCqErrorKind::Storage);
    assert!(error.to_string().contains("schema version 99"));
    Ok(())
}
