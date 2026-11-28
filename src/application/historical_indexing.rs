//! Retrospective AST indexing for every commit reachable from Git refs.

use crate::{
    application::indexing::{IndexingOptions, SqlDialect},
    git_adapter::{FileState, GitBlobReader, read_snapshot},
    history_storage::{HistoricalAst, TursoHistoryStore},
    parser_adapter::{LanguageId, TreeSitterAdapter},
    structural_domain::NormalizationProfile,
    symbol_domain::extract_rust_symbols,
    symbol_storage::{
        SymbolProjectionIdentity, SymbolProjectionRef, SymbolRevisionCoverage, TursoSymbolStore,
        projection_id,
    },
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, HashMap},
    io::Cursor,
    path::Path,
    time::Instant,
};

#[derive(Debug, Clone)]
pub struct HistoricalIndexRun {
    pub reachable_commits: usize,
    pub file_states: usize,
    pub parsed_blobs: usize,
    pub reused_blob_states: usize,
    pub excluded_files: usize,
    pub source_bytes: u64,
    pub symbol_projections: usize,
    pub elapsed_micros: u128,
}

/// Persist all reachable commit trees and their supported ASTs. Repeated runs
/// reuse already indexed commit/path placements and content-addressed ASTs.
pub async fn index_git_history(
    repository_path: impl AsRef<Path>,
    store: &TursoHistoryStore,
) -> Result<HistoricalIndexRun> {
    index_git_history_with_options(repository_path, store, IndexingOptions::default()).await
}

pub async fn index_git_history_with_options(
    repository_path: impl AsRef<Path>,
    store: &TursoHistoryStore,
    options: IndexingOptions,
) -> Result<HistoricalIndexRun> {
    if !options.include_paths.is_empty() || !options.exclude_paths.is_empty() {
        anyhow::bail!(
            "path filters apply to working-tree snapshots; historical indexing includes every supported path"
        );
    }
    let started = Instant::now();
    let repository_path = repository_path.as_ref();
    let snapshot = read_snapshot(repository_path).context("reading reachable Git history")?;
    store
        .ingest(&snapshot)
        .await
        .context("persisting Git commit graph and file states")?;
    let blobs = GitBlobReader::open(repository_path).context("opening Git object database")?;
    let symbol_store = TursoSymbolStore::open(
        store
            .database_path()
            .to_str()
            .context("history database path is not UTF-8")?,
    )
    .await?;
    let mut parsers = HashMap::<&'static str, TreeSitterAdapter>::new();
    let mut structural_hashes = HashMap::<(String, String), [u8; 32]>::new();
    let mut asts = Vec::new();
    let mut parsed_blobs = 0usize;
    let mut reused_blob_states = 0usize;
    let mut excluded_files = 0usize;
    let mut source_bytes = 0u64;
    let file_states = snapshot.file_states.values().map(BTreeMap::len).sum();
    // Walk unique blob/parser identities across every reachable tree. This also
    // fills newly selected grammar mappings for unchanged historical files.
    let mut unique_states = BTreeMap::<
        (String, String),
        (
            crate::history_domain::CommitId,
            String,
            FileState,
            LanguageId,
            String,
        ),
    >::new();
    for (commit, files) in &snapshot.file_states {
        for (path, state) in files {
            let Some(language) = language_for_path(path, options.sql_dialect) else {
                continue;
            };
            let parser_identity = format!(
                "{}@{}#structural",
                language.name(),
                language.grammar_identity()
            );
            unique_states
                .entry((state.object_id.clone(), parser_identity.clone()))
                .or_insert_with(|| {
                    (
                        commit.clone(),
                        path.clone(),
                        state.clone(),
                        language,
                        parser_identity,
                    )
                });
        }
    }

    for ((_object_id, _identity), (commit, path, state, language, parser_identity)) in unique_states
    {
        if let Some(ast) = store
            .historical_ast_for_parser(&commit, &path, Some(&parser_identity))
            .await?
            .filter(|ast| ast.parser_identity == parser_identity)
        {
            structural_hashes.insert(
                (_object_id.clone(), parser_identity.clone()),
                ast.structural_hash,
            );
            reused_blob_states += 1;
            continue;
        }
        let source = match blobs.read_blob(
            &state.object_id,
            crate::parser_adapter::MAX_SOURCE_BYTES as u64,
        ) {
            Ok(source) => source,
            Err(_) => {
                excluded_files += 1;
                continue;
            }
        };
        source_bytes = source_bytes.saturating_add(source.len() as u64);
        if !parsers.contains_key(language.grammar_identity()) {
            parsers.insert(
                language.grammar_identity(),
                TreeSitterAdapter::new(language)
                    .with_context(|| format!("initializing {} parser", language.name()))?,
            );
        }
        let parser = parsers
            .get_mut(language.grammar_identity())
            .expect("parser inserted");
        let parsed = match parser.parse(&source, NormalizationProfile::Structural) {
            Ok(parsed) => parsed,
            Err(
                crate::parser_adapter::ParseError::SourceTooLarge { .. }
                | crate::parser_adapter::ParseError::TreeTooDeep { .. }
                | crate::parser_adapter::ParseError::TooManyNodes,
            ) => {
                excluded_files += 1;
                continue;
            }
            Err(error) => {
                return Err(anyhow::anyhow!("parsing historical file {path}: {error}"));
            }
        };
        let canonical = parsed.root.canonical_bytes(&parsed.format);
        let structural_hash = parsed.root.structural_hash(&parsed.format);
        structural_hashes.insert(
            (_object_id.clone(), parser_identity.clone()),
            structural_hash,
        );
        let ast = ParsedAst {
            object_id: state.object_id.clone(),
            structural_hash,
            compressed_payload: zstd::stream::encode_all(Cursor::new(canonical), 3)?,
            source_bytes: source.len() as u64,
            node_count: parsed.node_count as u64,
            parser_identity,
        };
        parsed_blobs += 1;
        asts.push(HistoricalAst {
            commit,
            path,
            object_id: ast.object_id,
            structural_hash: ast.structural_hash,
            compressed_payload: ast.compressed_payload,
            source_bytes: ast.source_bytes,
            node_count: ast.node_count,
            parser_identity: ast.parser_identity,
        });
        if asts.len() >= 256 {
            store
                .persist_structural_asts(&asts)
                .await
                .context("persisting historical AST batch")?;
            asts.clear();
        }
    }
    store
        .persist_structural_asts(&asts)
        .await
        .context("persisting deduplicated historical ASTs")?;
    let symbol_projections = index_historical_symbols(
        &snapshot,
        &blobs,
        &symbol_store,
        &structural_hashes,
        options.sql_dialect,
    )
    .await?;
    Ok(HistoricalIndexRun {
        reachable_commits: snapshot.reachable_commits.len(),
        file_states,
        parsed_blobs,
        reused_blob_states,
        excluded_files,
        source_bytes,
        symbol_projections,
        elapsed_micros: started.elapsed().as_micros(),
    })
}

async fn index_historical_symbols(
    snapshot: &crate::git_adapter::GitSnapshot,
    blobs: &GitBlobReader,
    store: &TursoSymbolStore,
    structural_hashes: &HashMap<(String, String), [u8; 32]>,
    sql_dialect: SqlDialect,
) -> Result<usize> {
    let mut projections = BTreeMap::<(String, String, String), SymbolProjectionRef>::new();
    for (commit, files) in &snapshot.file_states {
        for (path, state) in files {
            if language_for_path(path, sql_dialect) != Some(LanguageId::Rust) {
                continue;
            }
            let parser_identity = historical_parser_identity_with_options(
                path,
                IndexingOptions {
                    sql_dialect,
                    ..IndexingOptions::default()
                },
            )
            .expect("Rust path has a historical parser identity");
            let key = (
                state.object_id.clone(),
                parser_identity.clone(),
                path.clone(),
            );
            if projections.contains_key(&key) {
                continue;
            }
            let Some(structural_hash) = structural_hashes
                .get(&(state.object_id.clone(), parser_identity.clone()))
                .copied()
            else {
                continue;
            };
            let source_identity = format!("gitblob:{}", state.object_id);
            let id = projection_id(path, &parser_identity, &structural_hash, &source_identity);
            let cached = if let Some(identity) = store
                .projection_for_revision(commit.as_str(), path)
                .await?
                .filter(|identity| {
                    identity.projection_id == id
                        && identity.structural_hash == structural_hash
                        && identity.parser_identity == parser_identity
                        && identity.source_identity == source_identity
                        && identity.path == *path
                }) {
                Some(identity)
            } else {
                store
                    .projection_by_id(&id)
                    .await?
                    .map(|projection| projection.identity)
            };
            let projection = if let Some(identity) = cached {
                SymbolProjectionRef::reuse(identity)
            } else {
                let source = blobs.read_blob(
                    &state.object_id,
                    crate::parser_adapter::MAX_SOURCE_BYTES as u64,
                )?;
                let extracted = extract_rust_symbols(&source, path).map_err(|error| {
                    anyhow::anyhow!("extracting historical Rust symbols from {path}: {error}")
                })?;
                SymbolProjectionRef::new(
                    path,
                    structural_hash,
                    parser_identity,
                    source_identity,
                    extracted.index,
                )
            };
            projections.insert(key, projection);
        }
    }

    let projection_count = projections.len();
    let mut persisted_ids = std::collections::BTreeSet::<[u8; 32]>::new();
    let mut revision_batch = Vec::new();
    let mut coverage_batch = Vec::new();
    for commit in &snapshot.reachable_commits {
        let mut references = Vec::new();
        if let Some(files) = snapshot.file_states.get(commit) {
            for (path, state) in files {
                if language_for_path(path, sql_dialect) != Some(LanguageId::Rust) {
                    continue;
                }
                let parser_identity = historical_parser_identity_with_options(
                    path,
                    IndexingOptions {
                        sql_dialect,
                        ..IndexingOptions::default()
                    },
                )
                .expect("Rust path has a historical parser identity");
                let key = (state.object_id.clone(), parser_identity, path.clone());
                let Some(projection) = projections.get(&key) else {
                    continue;
                };
                let id = projection.projection_id();
                if projection.index.is_some() && persisted_ids.insert(id) {
                    references.push(projection.clone());
                } else {
                    references.push(SymbolProjectionRef::reuse(SymbolProjectionIdentity {
                        projection_id: id,
                        structural_hash: projection.structural_hash,
                        parser_identity: projection.parser_identity.clone(),
                        source_identity: projection.source_identity.clone(),
                        path: projection.path.clone(),
                    }));
                }
            }
            let expected_files = files
                .keys()
                .filter(|path| {
                    Path::new(path).extension().and_then(|value| value.to_str()) == Some("rs")
                })
                .count() as u64;
            coverage_batch.push((
                commit.as_str().to_owned(),
                SymbolRevisionCoverage {
                    expected_files,
                    indexed_files: references.len() as u64,
                    complete: expected_files == references.len() as u64,
                },
            ));
        } else {
            coverage_batch.push((
                commit.as_str().to_owned(),
                SymbolRevisionCoverage {
                    expected_files: 0,
                    indexed_files: 0,
                    complete: true,
                },
            ));
        }
        revision_batch.push((commit.as_str().to_owned(), references));
        if revision_batch.len() == 32 {
            store.persist_revisions(&revision_batch).await?;
            store.persist_revision_coverage(&coverage_batch).await?;
            revision_batch.clear();
            coverage_batch.clear();
        }
    }
    if !revision_batch.is_empty() {
        store.persist_revisions(&revision_batch).await?;
        store.persist_revision_coverage(&coverage_batch).await?;
    }
    Ok(projection_count)
}

#[derive(Clone)]
struct ParsedAst {
    object_id: String,
    structural_hash: [u8; 32],
    compressed_payload: Vec<u8>,
    source_bytes: u64,
    node_count: u64,
    parser_identity: String,
}

pub fn historical_parser_identity(path: &str) -> Option<String> {
    historical_parser_identity_with_options(path, IndexingOptions::default())
}

pub fn historical_parser_identity_with_options(
    path: &str,
    options: IndexingOptions,
) -> Option<String> {
    let language = language_for_path(path, options.sql_dialect)?;
    Some(format!(
        "{}@{}#structural",
        language.name(),
        language.grammar_identity()
    ))
}

fn language_for_path(path: &str, sql_dialect: SqlDialect) -> Option<LanguageId> {
    match Path::new(path).extension()?.to_str()? {
        "rs" => Some(LanguageId::Rust),
        "go" => Some(LanguageId::Go),
        "py" => Some(LanguageId::Python),
        "java" => Some(LanguageId::Java),
        "cs" => Some(LanguageId::CSharp),
        "c" => Some(LanguageId::C),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some(LanguageId::Cpp),
        "sql" => Some(match sql_dialect {
            SqlDialect::Base => LanguageId::Sql,
            SqlDialect::PostgreSql => LanguageId::SqlPostgres,
            SqlDialect::Sqlite => LanguageId::SqlSqlite,
        }),
        "ts" => Some(LanguageId::TypeScript),
        "tsx" => Some(LanguageId::Tsx),
        "js" => Some(LanguageId::JavaScript),
        "jsx" => Some(LanguageId::JavaScriptJsx),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history_domain::CommitId;
    use std::process::Command;

    fn git(path: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    fn oid(path: &Path, revision: &str) -> CommitId {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", revision])
            .output()
            .unwrap();
        CommitId::parse(String::from_utf8(output.stdout).unwrap().trim()).unwrap()
    }

    #[tokio::test]
    async fn indexes_reachable_history_deduplicates_structural_ast_and_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        std::fs::write(repo.join("main.rs"), "fn a() { 1 }\n").unwrap();
        git(&repo, &["add", "main.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "first"]);
        let first_commit = oid(&repo, "HEAD");
        std::fs::write(repo.join("main.rs"), "// changed comment\nfn a() { 1 }\n").unwrap();
        git(&repo, &["add", "main.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "comment only"]);
        let second_commit = oid(&repo, "HEAD");
        let store = TursoHistoryStore::open(dir.path().join("history.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let run = index_git_history(&repo, &store).await.unwrap();
        assert_eq!(run.reachable_commits, 2);
        assert_eq!(run.parsed_blobs, 2);
        let old_ast = store
            .historical_ast(&first_commit, "main.rs")
            .await
            .unwrap()
            .unwrap();
        let new_ast = store
            .historical_ast(&second_commit, "main.rs")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old_ast.structural_hash, new_ast.structural_hash);
        let second = index_git_history(&repo, &store).await.unwrap();
        assert_eq!(second.parsed_blobs, 0);
        assert_eq!(second.reused_blob_states, 2);
    }

    #[tokio::test]
    async fn changing_sql_dialect_backfills_unchanged_historical_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        std::fs::write(repo.join("schema.sql"), "SELECT 'value'::text;\n").unwrap();
        git(&repo, &["add", "schema.sql"]);
        git(&repo, &["commit", "--quiet", "-m", "sql schema"]);
        let sql_commit = oid(&repo, "HEAD");
        std::fs::write(repo.join("main.rs"), "fn later() {}\n").unwrap();
        git(&repo, &["add", "main.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "unrelated source"]);
        let store = TursoHistoryStore::open(dir.path().join("history.cqdb").to_str().unwrap())
            .await
            .unwrap();

        index_git_history_with_options(
            &repo,
            &store,
            IndexingOptions {
                sql_dialect: SqlDialect::Base,
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        let base = store
            .historical_ast_for_parser(
                &sql_commit,
                "schema.sql",
                Some("sql@tree-sitter-sql-polyglot-0.1.1:base#structural"),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(base.parser_identity.ends_with(":base#structural"));

        let run = index_git_history_with_options(
            &repo,
            &store,
            IndexingOptions {
                sql_dialect: SqlDialect::PostgreSql,
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        assert!(run.parsed_blobs > 0);
        let postgres = store
            .historical_ast_for_parser(
                &sql_commit,
                "schema.sql",
                Some("sql@tree-sitter-sql-polyglot-0.1.1:postgres#structural"),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(postgres.parser_identity.ends_with(":postgres#structural"));
    }

    #[tokio::test]
    async fn historical_indexing_rejects_worktree_only_path_filters() {
        let dir = tempfile::tempdir().unwrap();
        let store = TursoHistoryStore::open(dir.path().join("history.cqdb").to_str().unwrap())
            .await
            .unwrap();
        let result = index_git_history_with_options(
            dir.path().join("missing-repository"),
            &store,
            IndexingOptions {
                include_paths: vec!["src/".into()],
                ..IndexingOptions::default()
            },
        )
        .await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("working-tree snapshots")
        );
    }
}
