//! Current-worktree indexing use case.

use crate::{
    parser_adapter::{LanguageId, TreeSitterAdapter},
    snapshot_domain::{IndexedFile, RelativePath, SnapshotCandidate},
    snapshot_storage::TursoSnapshotStore,
    symbol_domain::extract_rust_symbols,
    symbol_storage::{SymbolProjectionRef, SymbolRevisionCoverage, TursoSymbolStore},
};
use anyhow::{Context, Result, anyhow};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const MAX_FILE_BYTES: u64 = crate::parser_adapter::MAX_SOURCE_BYTES as u64;
const PROFILE_NAME: &str = "structural";

/// Grammar selection for files using the `.sql` extension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SqlDialect {
    #[default]
    Base,
    PostgreSql,
    Sqlite,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexingOptions {
    pub sql_dialect: SqlDialect,
    /// Optional repository-relative exact paths or directory prefixes ending
    /// in `/`. An empty list includes every supported source file.
    pub include_paths: Vec<String>,
    /// Repository-relative exact paths or directory prefixes ending in `/`.
    /// Exclusions take precedence over inclusions.
    pub exclude_paths: Vec<String>,
}

impl IndexingOptions {
    pub fn validate(&self) -> Result<()> {
        for pattern in self.include_paths.iter().chain(&self.exclude_paths) {
            let path = pattern.strip_suffix('/').unwrap_or(pattern);
            if path.is_empty()
                || path.starts_with('/')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || pattern
                    .chars()
                    .any(|character| matches!(character, '*' | '?' | '[' | ']'))
            {
                return Err(anyhow!(
                    "path filters must be normalized repository-relative paths or directory prefixes; glob syntax is not supported"
                ));
            }
        }
        Ok(())
    }

    fn includes(&self, path: &str) -> bool {
        let matches = |pattern: &str| match pattern.strip_suffix('/') {
            Some(directory) => path.starts_with(&format!("{directory}/")),
            None => path == pattern,
        };
        let included =
            self.include_paths.is_empty() || self.include_paths.iter().any(|p| matches(p));
        included && !self.exclude_paths.iter().any(|p| matches(p))
    }
}

#[derive(Debug, Clone)]
pub struct IndexingRun {
    pub candidate: SnapshotCandidate,
    pub files_read: u64,
    pub files_parsed: u64,
    pub files_reused: u64,
    pub bytes_read: u64,
    pub published: bool,
    pub elapsed_micros: u128,
}

/// Builds and atomically publishes the current supported-source snapshot.
/// Unchanged files reuse their source hash and compressed structural payload.
pub async fn index_worktree(
    store: &TursoSnapshotStore,
    repository_root: impl AsRef<Path>,
    base_revision: impl Into<String>,
) -> Result<SnapshotCandidate> {
    index_worktree_with_options(
        store,
        repository_root,
        base_revision,
        IndexingOptions::default(),
    )
    .await
}

/// Index a worktree with explicit parser options. The selected SQL grammar is
/// included in parser identity, so changing dialect forces only SQL files to be
/// reparsed and yields distinct structural identities.
pub async fn index_worktree_with_options(
    store: &TursoSnapshotStore,
    repository_root: impl AsRef<Path>,
    base_revision: impl Into<String>,
    options: IndexingOptions,
) -> Result<SnapshotCandidate> {
    Ok(
        index_worktree_measured_with_options(store, repository_root, base_revision, options)
            .await?
            .candidate,
    )
}

pub async fn index_worktree_measured(
    store: &TursoSnapshotStore,
    repository_root: impl AsRef<Path>,
    base_revision: impl Into<String>,
) -> Result<IndexingRun> {
    index_worktree_measured_with_options(
        store,
        repository_root,
        base_revision,
        IndexingOptions::default(),
    )
    .await
}

pub async fn index_worktree_measured_with_options(
    store: &TursoSnapshotStore,
    repository_root: impl AsRef<Path>,
    base_revision: impl Into<String>,
    options: IndexingOptions,
) -> Result<IndexingRun> {
    options.validate()?;
    let started = Instant::now();
    let root = fs::canonicalize(repository_root.as_ref()).with_context(|| {
        format!(
            "resolving repository root {}",
            repository_root.as_ref().display()
        )
    })?;
    let expected_generation = store.current_generation().await?;
    let symbol_store = TursoSymbolStore::open(
        store
            .database_path()
            .to_str()
            .context("snapshot database path is not UTF-8")?,
    )
    .await?;
    let old_symbol_revision = expected_generation.map(|value| format!("worktree:{value}"));
    let mut symbol_projections = Vec::new();
    let mut missing_symbol_projection = false;
    let generation = expected_generation
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| anyhow!("snapshot generation overflow"))?;
    let previous = store.current_files().await?;
    let mut files = BTreeMap::new();
    let mut parsers = HashMap::<&'static str, TreeSitterAdapter>::new();
    let mut pending = vec![root.clone()];
    let mut excluded_paths = Vec::new();
    let mut excluded_source_hashes = BTreeMap::new();
    let mut files_read = 0u64;
    let mut files_parsed = 0u64;
    let mut files_reused = 0u64;
    let mut bytes_read = 0u64;

    while let Some(directory) = pending.pop() {
        for entry in
            fs::read_dir(&directory).with_context(|| format!("reading {}", directory.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                let name = entry.file_name();
                if matches!(name.to_str(), Some(".git" | "target" | "node_modules")) {
                    continue;
                }
                pending.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(language) = language_for_path_with_sql_dialect(&path, options.sql_dialect)
            else {
                continue;
            };
            let metadata = entry.metadata()?;
            let relative = path
                .strip_prefix(&root)
                .context("file escaped repository root")?;
            let relative = repository_relative_path(relative)?;
            let key = RelativePath::parse(relative.clone())?;
            if !options.includes(&relative) {
                excluded_paths.push(key);
                continue;
            }
            if metadata.len() > MAX_FILE_BYTES {
                excluded_paths.push(key);
                continue;
            }
            let source = fs::read(&path).with_context(|| format!("reading {relative}"))?;
            files_read = files_read.saturating_add(1);
            bytes_read = bytes_read.saturating_add(source.len() as u64);
            let source_hash = *blake3::hash(&source).as_bytes();
            let parser_identity = format!(
                "{}@{}#{}",
                language.name(),
                language.grammar_identity(),
                PROFILE_NAME
            );
            let source_identity = format!("blake3:{}", blake3::Hash::from(source_hash).to_hex());
            if let Some(old) = previous.get(&relative)
                && old.source_hash == source_hash
                && old.parser_identity == parser_identity
            {
                if language == LanguageId::Rust {
                    let identity = if let Some(revision) = old_symbol_revision.as_deref() {
                        symbol_store
                            .projection_for_revision(revision, &relative)
                            .await?
                    } else {
                        None
                    };
                    if let Some(identity) = identity.filter(|identity| {
                        identity.structural_hash == old.structural_hash
                            && identity.parser_identity == parser_identity
                            && identity.source_identity == source_identity
                            && identity.path == relative
                    }) {
                        symbol_projections.push(SymbolProjectionRef::reuse(identity));
                    } else {
                        let extraction =
                            extract_rust_symbols(&source, &relative).map_err(|error| {
                                anyhow!("extracting Rust symbols from {relative}: {error}")
                            })?;
                        symbol_projections.push(SymbolProjectionRef::new(
                            relative.clone(),
                            old.structural_hash,
                            parser_identity.clone(),
                            source_identity.clone(),
                            extraction.index,
                        ));
                        missing_symbol_projection = true;
                    }
                }
                files_reused = files_reused.saturating_add(1);
                files.insert(relative, old.clone());
                continue;
            }
            if !parsers.contains_key(language.grammar_identity()) {
                parsers.insert(
                    language.grammar_identity(),
                    TreeSitterAdapter::new(language)
                        .with_context(|| format!("initialize {} parser", language.name()))?,
                );
            }
            let parsed = match parsers
                .get_mut(language.grammar_identity())
                .expect("parser inserted")
                .parse(
                    &source,
                    crate::structural_domain::NormalizationProfile::Structural,
                ) {
                Ok(parsed) => parsed,
                Err(
                    crate::parser_adapter::ParseError::SourceTooLarge { .. }
                    | crate::parser_adapter::ParseError::TreeTooDeep { .. }
                    | crate::parser_adapter::ParseError::TooManyNodes,
                ) => {
                    excluded_source_hashes.insert(relative.clone(), source_hash);
                    excluded_paths.push(key);
                    continue;
                }
                Err(error) => return Err(anyhow!("parsing {relative}: {error}")),
            };
            files_parsed = files_parsed.saturating_add(1);
            let canonical = parsed.root.canonical_bytes(&parsed.format);
            let structural_hash = parsed.root.structural_hash(&parsed.format);
            if language == LanguageId::Rust {
                let extraction = extract_rust_symbols(&source, &relative)
                    .map_err(|error| anyhow!("extracting Rust symbols from {relative}: {error}"))?;
                symbol_projections.push(SymbolProjectionRef::new(
                    relative.clone(),
                    structural_hash,
                    parser_identity.clone(),
                    source_identity,
                    extraction.index,
                ));
                missing_symbol_projection = true;
            }
            let ast_payload = zstd::stream::encode_all(Cursor::new(canonical), 3)
                .with_context(|| format!("compressing AST for {relative}"))?;
            files.insert(
                relative,
                IndexedFile {
                    path: key,
                    source_hash,
                    structural_hash,
                    ast_payload,
                    source_bytes: source.len() as u64,
                    node_count: parsed.node_count as u64,
                    parser_identity,
                },
            );
        }
    }

    let expected_paths = files
        .keys()
        .cloned()
        .chain(excluded_paths.iter().map(|path| path.as_str().to_owned()))
        .collect::<BTreeSet<_>>();
    if supported_source_paths(&root, options.sql_dialect)? != expected_paths {
        return Err(anyhow!(
            "worktree changed during indexing; retry the snapshot"
        ));
    }
    for file in files.values() {
        let source_path = root.join(file.path.as_str());
        let current_hash =
            blake3::hash(&fs::read(&source_path).with_context(|| {
                format!("rechecking {relative}", relative = file.path.as_str())
            })?);
        if *current_hash.as_bytes() != file.source_hash {
            return Err(anyhow!(
                "worktree changed during indexing; retry the snapshot"
            ));
        }
    }
    for path in &excluded_paths {
        let full_path = root.join(path.as_str());
        if let Some(expected_hash) = excluded_source_hashes.get(path.as_str()) {
            if blake3::hash(&fs::read(&full_path)?).as_bytes() != expected_hash {
                return Err(anyhow!(
                    "worktree changed during indexing; retry the snapshot"
                ));
            }
        } else if options.includes(path.as_str())
            && fs::metadata(&full_path)?.len() <= MAX_FILE_BYTES
        {
            return Err(anyhow!(
                "worktree changed during indexing; retry the snapshot"
            ));
        }
    }

    let mut candidate = SnapshotCandidate {
        generation,
        base_revision: base_revision.into(),
        files: files.into_values().collect(),
        excluded_paths,
        complete: true,
    };
    if let Some(current_generation) = expected_generation {
        let current_revision = store.current_base_revision().await?;
        let mut current_excluded = store.current_excluded_paths().await?;
        let mut candidate_excluded = candidate
            .excluded_paths
            .iter()
            .map(|path| path.as_str().to_owned())
            .collect::<Vec<_>>();
        current_excluded.sort();
        candidate_excluded.sort();
        let unchanged_files = candidate.files.len() == previous.len()
            && candidate.files.iter().all(|file| {
                previous.get(file.path.as_str()).is_some_and(|old| {
                    old.source_hash == file.source_hash
                        && old.parser_identity == file.parser_identity
                })
            });
        if current_revision.as_deref() == Some(candidate.base_revision.as_str())
            && unchanged_files
            && current_excluded == candidate_excluded
        {
            candidate.generation = current_generation;
            if missing_symbol_projection {
                symbol_store
                    .persist_revision(
                        &format!("worktree:{current_generation}"),
                        &symbol_projections,
                    )
                    .await?;
            }
            let expected_rust_files = expected_paths
                .iter()
                .filter(|path| path.ends_with(".rs"))
                .count() as u64;
            symbol_store
                .persist_revision_coverage(&[(
                    format!("worktree:{current_generation}"),
                    SymbolRevisionCoverage {
                        expected_files: expected_rust_files,
                        indexed_files: symbol_projections.len() as u64,
                        complete: expected_rust_files == symbol_projections.len() as u64,
                    },
                )])
                .await?;
            return Ok(IndexingRun {
                candidate,
                files_read,
                files_parsed,
                files_reused,
                bytes_read,
                published: false,
                elapsed_micros: started.elapsed().as_micros(),
            });
        }
    }
    symbol_store
        .persist_revision(&format!("worktree:{generation}"), &symbol_projections)
        .await?;
    let expected_rust_files = expected_paths
        .iter()
        .filter(|path| path.ends_with(".rs"))
        .count() as u64;
    symbol_store
        .persist_revision_coverage(&[(
            format!("worktree:{generation}"),
            SymbolRevisionCoverage {
                expected_files: expected_rust_files,
                indexed_files: symbol_projections.len() as u64,
                complete: expected_rust_files == symbol_projections.len() as u64,
            },
        )])
        .await?;
    store.publish(expected_generation, &candidate).await?;
    Ok(IndexingRun {
        candidate,
        files_read,
        files_parsed,
        files_reused,
        bytes_read,
        published: true,
        elapsed_micros: started.elapsed().as_micros(),
    })
}

/// Keep the current source snapshot fresh while the listener remains active.
/// Events are coalesced before indexing; each burst triggers a full supported
/// file reconciliation so missed individual notifications do not persist.
pub async fn watch_worktree(
    store: Arc<TursoSnapshotStore>,
    repository_root: impl AsRef<Path>,
) -> Result<()> {
    watch_worktree_with_options(store, repository_root, IndexingOptions::default()).await
}

pub async fn watch_worktree_with_options(
    store: Arc<TursoSnapshotStore>,
    repository_root: impl AsRef<Path>,
    options: IndexingOptions,
) -> Result<()> {
    let index_storage_root = store
        .database_path()
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    watch_worktree_with_index_storage_root(store, repository_root, index_storage_root, options)
        .await
}

pub async fn watch_worktree_with_index_storage_root(
    store: Arc<TursoSnapshotStore>,
    repository_root: impl AsRef<Path>,
    index_storage_root: impl AsRef<Path>,
    options: IndexingOptions,
) -> Result<()> {
    watch_worktree_with_shared_lock_and_index_storage_root(
        store,
        repository_root,
        index_storage_root,
        options,
        Arc::new(tokio::sync::Mutex::new(())),
    )
    .await
}

/// Watch and index while sharing a serialization lock with other operations
/// that use the same Turso connection.
pub async fn watch_worktree_with_shared_lock(
    store: Arc<TursoSnapshotStore>,
    repository_root: impl AsRef<Path>,
    options: IndexingOptions,
    operation_lock: Arc<tokio::sync::Mutex<()>>,
) -> Result<()> {
    let index_storage_root = store
        .database_path()
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    watch_worktree_with_shared_lock_and_index_storage_root(
        store,
        repository_root,
        index_storage_root,
        options,
        operation_lock,
    )
    .await
}

async fn watch_worktree_with_shared_lock_and_index_storage_root(
    store: Arc<TursoSnapshotStore>,
    repository_root: impl AsRef<Path>,
    index_storage_root: impl AsRef<Path>,
    options: IndexingOptions,
    operation_lock: Arc<tokio::sync::Mutex<()>>,
) -> Result<()> {
    // Reject configuration errors before entering the retrying startup loop.
    options.validate()?;
    use notify::Watcher;
    let root = fs::canonicalize(repository_root.as_ref())?;
    let index_storage_root = fs::canonicalize(index_storage_root.as_ref())
        .unwrap_or_else(|_| absolute_path(index_storage_root.as_ref()));
    let (sender, mut receiver) = mpsc::channel(256);
    let database_path = store.database_path().to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event| {
        if !event_is_database_file(&event, &database_path)
            && !event_is_under_directory(&event, &index_storage_root)
        {
            let _ = sender.blocking_send(event);
        }
    })
    .context("creating filesystem watcher")?;
    watcher
        .watch(&root, notify::RecursiveMode::Recursive)
        .with_context(|| format!("watching {}", root.display()))?;

    let mut startup_attempt = 0u32;
    loop {
        let revision = crate::git_adapter::head_revision(&root)
            .ok()
            .flatten()
            .unwrap_or_else(|| "unborn".into());
        let indexed = {
            let _guard = operation_lock.lock().await;
            index_worktree_with_options(store.as_ref(), &root, revision, options.clone()).await
        };
        match indexed {
            Ok(_) => break,
            Err(error) => {
                eprintln!("FastCQ initial indexing failed; retrying: {error:#}");
                let delay = Duration::from_millis(
                    100u64
                        .saturating_mul(1u64 << startup_attempt.min(6))
                        .min(5_000),
                );
                startup_attempt = startup_attempt.saturating_add(1);
                tokio::time::sleep(delay).await;
            }
        }
    }
    let mut reconciliation = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(30),
        Duration::from_secs(30),
    );

    loop {
        let relevant = tokio::select! {
            event = receiver.recv() => {
                let first = event.context("filesystem watcher stopped")?;
                let mut relevant = event_requires_reindex(&first);
                tokio::time::sleep(Duration::from_millis(180)).await;
                while let Ok(event) = receiver.try_recv() { relevant |= event_requires_reindex(&event); }
                relevant
            }
            _ = reconciliation.tick() => true,
        };
        if !relevant {
            continue;
        }
        let mut attempt = 0u32;
        loop {
            let revision = crate::git_adapter::head_revision(&root)
                .ok()
                .flatten()
                .unwrap_or_else(|| "unborn".into());
            let indexed = {
                let _guard = operation_lock.lock().await;
                index_worktree_with_options(store.as_ref(), &root, revision, options.clone()).await
            };
            match indexed {
                Ok(_) => break,
                Err(error) => {
                    // Keep retrying from a fresh full scan so transient edits,
                    // stale publication candidates, and missed events converge.
                    // Emit only the error message; source contents are never logged.
                    eprintln!("FastCQ watcher reindex failed: {error:#}");
                    let delay = Duration::from_millis(
                        100u64.saturating_mul(1u64 << attempt.min(6)).min(5_000),
                    );
                    attempt = attempt.saturating_add(1);
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }
}

pub(crate) fn supported_source_paths(
    root: &Path,
    sql_dialect: SqlDialect,
) -> Result<BTreeSet<String>> {
    let mut paths = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in
            fs::read_dir(&directory).with_context(|| format!("reading {}", directory.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if matches!(
                    entry.file_name().to_str(),
                    Some(".git" | "target" | "node_modules")
                ) {
                    continue;
                }
                pending.push(path);
            } else if kind.is_file()
                && language_for_path_with_sql_dialect(&path, sql_dialect).is_some()
            {
                let relative = path
                    .strip_prefix(root)
                    .context("source path escaped repository root")?;
                paths.insert(repository_relative_path(relative)?);
            }
        }
    }
    Ok(paths)
}

fn repository_relative_path(path: &Path) -> Result<String> {
    let components = path
        .components()
        .map(|component| match component {
            std::path::Component::Normal(part) => part
                .to_str()
                .map(str::to_owned)
                .context("source path is not UTF-8"),
            std::path::Component::CurDir => Ok(String::new()),
            _ => Err(anyhow!("source path is not a normalized relative path")),
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(components
        .into_iter()
        .filter(|component| !component.is_empty())
        .collect::<Vec<_>>()
        .join("/"))
}

fn event_requires_reindex(event: &notify::Result<notify::Event>) -> bool {
    use notify::EventKind;
    matches!(event, Ok(event) if matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) | EventKind::Any
    ))
}

fn event_is_database_file(event: &notify::Result<notify::Event>, database_path: &Path) -> bool {
    let Ok(event) = event else { return false };
    !event.paths.is_empty()
        && event.paths.iter().all(|path| {
            path.as_path() == database_path
                || path.as_path()
                    == database_path.with_extension(format!(
                        "{}-wal",
                        database_path
                            .extension()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                    ))
                || path.as_path()
                    == database_path.with_extension(format!(
                        "{}-shm",
                        database_path
                            .extension()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                    ))
        })
}

fn event_is_under_directory(event: &notify::Result<notify::Event>, directory: &Path) -> bool {
    let Ok(event) = event else { return false };
    !event.paths.is_empty() && event.paths.iter().all(|path| path.starts_with(directory))
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

#[cfg(test)]
mod watcher_tests {
    use super::*;

    #[tokio::test]
    async fn listener_rejects_invalid_path_filters_without_retrying() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let store = Arc::new(
            TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let result = watch_worktree_with_options(
            store,
            root.path(),
            IndexingOptions {
                include_paths: vec!["src/*.rs".into()],
                ..IndexingOptions::default()
            },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("glob syntax"));
    }

    #[tokio::test]
    async fn listener_reindexes_after_a_file_change() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let source_path = root.path().join("lib.rs");
        fs::write(&source_path, "fn value() { 1 }\n").unwrap();
        let store = Arc::new(
            TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        index_worktree(store.as_ref(), root.path(), "unborn")
            .await
            .unwrap();
        let listener = tokio::spawn(watch_worktree(store.clone(), root.path().to_path_buf()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        fs::write(source_path, "fn value() { 2 }\n").unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while store.current_generation().await.unwrap() == Some(1) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("listener should publish a new generation");
        listener.abort();
    }

    #[tokio::test]
    async fn listener_reconciles_atomic_replacement_and_deletion() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let source_path = root.path().join("lib.rs");
        fs::write(&source_path, "fn value() { 1 }\n").unwrap();
        let store = Arc::new(
            TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        index_worktree(store.as_ref(), root.path(), "unborn")
            .await
            .unwrap();
        let listener = tokio::spawn(watch_worktree(store.clone(), root.path().to_path_buf()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let replacement = root.path().join("lib.rs.tmp");
        fs::write(&replacement, "fn value() { 2 }\n").unwrap();
        fs::rename(&replacement, &source_path).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if store.current_files().await.unwrap()["lib.rs"].source_hash
                    == *blake3::hash(b"fn value() { 2 }\n").as_bytes()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("atomic replacement should be indexed");
        fs::remove_file(&source_path).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !store.current_files().await.unwrap().contains_key("lib.rs") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("deleted source should leave the published snapshot");
        listener.abort();
    }
}

fn language_for_path_with_sql_dialect(path: &Path, sql_dialect: SqlDialect) -> Option<LanguageId> {
    match path.extension()?.to_str()? {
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
mod language_path_tests {
    use super::*;

    #[test]
    fn typescript_and_javascript_extensions_select_matching_grammars() {
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("src/app.ts"), SqlDialect::Base),
            Some(LanguageId::TypeScript)
        );
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("src/app.tsx"), SqlDialect::Base),
            Some(LanguageId::Tsx)
        );
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("src/app.js"), SqlDialect::Base),
            Some(LanguageId::JavaScript)
        );
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("src/app.jsx"), SqlDialect::Base),
            Some(LanguageId::JavaScriptJsx)
        );
    }

    #[test]
    fn sql_path_uses_explicit_dialect() {
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("query.sql"), SqlDialect::Base),
            Some(LanguageId::Sql)
        );
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("query.sql"), SqlDialect::PostgreSql),
            Some(LanguageId::SqlPostgres)
        );
        assert_eq!(
            language_for_path_with_sql_dialect(Path::new("query.sql"), SqlDialect::Sqlite),
            Some(LanguageId::SqlSqlite)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn indexes_supported_files_and_reuses_unchanged_payloads() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src")).unwrap();
        fs::write(
            root.path().join("src/lib.rs"),
            "pub fn value() -> i32 { 7 }\n",
        )
        .unwrap();
        fs::write(root.path().join("README.md"), "not parsed").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        let first = index_worktree(&store, root.path(), "head-a").await.unwrap();
        assert_eq!(first.files.len(), 1);
        let payload = first.files[0].ast_payload.clone();
        let second = index_worktree(&store, root.path(), "head-a").await.unwrap();
        assert_eq!(second.generation, 1);
        assert_eq!(second.files[0].ast_payload, payload);
        assert_eq!(second.files[0].source_hash, first.files[0].source_hash);
    }

    #[tokio::test]
    async fn changed_source_replaces_only_the_current_generation() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(root.path().join("main.rs"), "fn value() { 1 }\n").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        let first = index_worktree(&store, root.path(), "head-a").await.unwrap();
        fs::write(root.path().join("main.rs"), "fn value() { 2 }\n").unwrap();
        let second = index_worktree(&store, root.path(), "head-b").await.unwrap();
        assert_ne!(
            first.files[0].structural_hash,
            second.files[0].structural_hash
        );
        assert_eq!(store.current_generation().await.unwrap(), Some(2));
    }

    #[tokio::test]
    async fn selected_sql_dialect_is_persisted_in_parser_identity_and_hash() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::write(root.path().join("query.sql"), "SELECT 1;\n").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        let base = index_worktree_with_options(
            &store,
            root.path(),
            "rev",
            IndexingOptions {
                sql_dialect: SqlDialect::Base,
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        let postgres = index_worktree_with_options(
            &store,
            root.path(),
            "rev",
            IndexingOptions {
                sql_dialect: SqlDialect::PostgreSql,
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        let sqlite = index_worktree_with_options(
            &store,
            root.path(),
            "rev",
            IndexingOptions {
                sql_dialect: SqlDialect::Sqlite,
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        assert!(base.files[0].parser_identity.contains(":base#"));
        assert!(postgres.files[0].parser_identity.contains(":postgres#"));
        assert!(sqlite.files[0].parser_identity.contains(":sqlite#"));
        assert_ne!(
            base.files[0].structural_hash,
            postgres.files[0].structural_hash
        );
        assert_ne!(
            postgres.files[0].structural_hash,
            sqlite.files[0].structural_hash
        );
    }

    #[test]
    fn path_filters_match_exact_paths_and_directory_prefixes_with_exclusions_first() {
        let options = IndexingOptions {
            include_paths: vec!["src/".into(), "Cargo.toml".into()],
            exclude_paths: vec!["src/generated/".into(), "Cargo.toml".into()],
            ..IndexingOptions::default()
        };
        assert!(options.includes("src/lib.rs"));
        assert!(!options.includes("src/generated/schema.rs"));
        assert!(!options.includes("Cargo.toml"));
        assert!(!options.includes("README.md"));
    }

    #[test]
    fn path_filters_reject_globs_and_paths_that_escape_the_repository() {
        for pattern in ["../outside.rs", "/absolute.rs", "src/*.rs"] {
            let options = IndexingOptions {
                exclude_paths: vec![pattern.into()],
                ..IndexingOptions::default()
            };
            assert!(options.validate().is_err(), "accepted {pattern}");
        }
    }

    #[tokio::test]
    async fn filtered_paths_are_recorded_as_excluded_in_the_published_generation() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src/generated")).unwrap();
        fs::write(root.path().join("src/lib.rs"), "fn kept() {}\n").unwrap();
        fs::write(
            root.path().join("src/generated/schema.rs"),
            "fn ignored() {}\n",
        )
        .unwrap();
        fs::write(root.path().join("main.rs"), "fn outside_include() {}\n").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();
        let snapshot = index_worktree_with_options(
            &store,
            root.path(),
            "head-a",
            IndexingOptions {
                include_paths: vec!["src/".into()],
                exclude_paths: vec!["src/generated/".into()],
                ..IndexingOptions::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(snapshot.files.len(), 1);
        assert_eq!(snapshot.files[0].path.as_str(), "src/lib.rs");
        assert_eq!(
            store.current_excluded_paths().await.unwrap(),
            ["main.rs", "src/generated/schema.rs"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn indexing_keeps_backslashes_in_unix_filenames_distinct_from_directories() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("a")).unwrap();
        fs::write(root.path().join("a\\b.rs"), "fn literal_backslash() {}\n").unwrap();
        fs::write(root.path().join("a/b.rs"), "fn directory_separator() {}\n").unwrap();
        let store = TursoSnapshotStore::open(db.path().join("index.db").to_str().unwrap())
            .await
            .unwrap();

        let snapshot = index_worktree(&store, root.path(), "head-a").await.unwrap();
        let paths = snapshot
            .files
            .iter()
            .map(|file| file.path.as_str().to_owned())
            .collect::<BTreeSet<_>>();

        assert_eq!(
            paths,
            ["a/b.rs".to_owned(), "a\\b.rs".to_owned()]
                .into_iter()
                .collect()
        );
        assert_eq!(
            supported_source_paths(root.path(), SqlDialect::Base).unwrap(),
            paths
        );
    }
}
