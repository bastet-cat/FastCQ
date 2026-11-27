//! Minimal structural index used by the local MCP demo.

use anyhow::{Context, Result, bail};
use gix::bstr::ByteSlice;
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use turso::Connection;

const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_AST_BYTES: usize = 64 * 1024 * 1024;
const MAX_AST_DEPTH: usize = 2048;
const FORMAT_ID: &str = "fastcq-turso-v1";
const FORMAT_VERSION: &[u8] = b"fastcq-ast-v2\0tree-sitter-rust-0.24\0tree-sitter-go-0.23\0tree-sitter-typescript-0.23\0tree-sitter-javascript-0.23\0";

#[derive(Clone)]
pub struct Scdb(Arc<Mutex<Inner>>);

struct Inner {
    root: PathBuf,
    db_path: PathBuf,
    conn: Connection,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IndexResult {
    pub path: String,
    pub language: String,
    pub hash: String,
    pub changed: bool,
    pub nodes: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FileAst {
    pub path: String,
    pub language: String,
    pub hash: String,
    pub ast: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SymbolOccurrence {
    pub path: String,
    pub name: String,
    pub node_kind: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub is_definition: bool,
    pub provenance: &'static str,
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImpactEdge {
    pub from: String,
    pub to: String,
    pub symbol: String,
    pub depth: usize,
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImpactTree {
    pub provenance: String,
    pub roots: Vec<SymbolOccurrence>,
    pub nodes: Vec<String>,
    pub edges: Vec<ImpactEdge>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct VerificationReport {
    pub structures: usize,
    pub files: usize,
    pub commits: usize,
    pub occurrences: usize,
}
#[derive(Debug)]
struct ParsedOccurrence {
    name: String,
    kind: String,
    start: usize,
    end: usize,
    definition: bool,
}

fn read_occurrence(row: &turso::Row) -> Result<SymbolOccurrence> {
    let kind_id = row.get::<i64>(2)?;
    Ok(SymbolOccurrence {
        path: row.get(0)?,
        name: row.get(1)?,
        node_kind: node_kind_name(kind_id).to_owned(),
        start_byte: row.get::<i64>(3)? as usize,
        end_byte: row.get::<i64>(4)? as usize,
        is_definition: row.get::<i64>(5)? != 0,
        provenance: "working-tree; syntactic-name",
    })
}
async fn insert_occurrence(
    tx: &turso::transaction::Transaction<'_>,
    path_id: i64,
    occurrence: &ParsedOccurrence,
    name_ids: &mut std::collections::HashMap<String, i64>,
) -> Result<()> {
    let name_id = if let Some(id) = name_ids.get(&occurrence.name) {
        *id
    } else {
        tx.execute(
            "INSERT OR IGNORE INTO symbol_names(name) VALUES(?1)",
            [occurrence.name.as_str()],
        )
        .await?;
        let mut rows = tx
            .query(
                "SELECT name_id FROM symbol_names WHERE name=?1",
                [occurrence.name.as_str()],
            )
            .await?;
        let id = rows
            .next()
            .await?
            .context("symbol name insert missing")?
            .get::<i64>(0)?;
        name_ids.insert(occurrence.name.clone(), id);
        id
    };
    tx.execute("INSERT OR REPLACE INTO occurrences(path_id,name_id,node_kind,start_byte,end_byte,is_definition) VALUES(?1,?2,?3,?4,?5,?6)", (path_id, name_id, node_kind_id(&occurrence.kind), occurrence.start as i64, occurrence.end as i64, i64::from(occurrence.definition))).await?;
    Ok(())
}

fn node_kind_id(kind: &str) -> i64 {
    match kind {
        "identifier" => 1,
        "type_identifier" => 2,
        "field_identifier" => 3,
        "property_identifier" => 4,
        "package_identifier" => 5,
        "shorthand_property_identifier" => 6,
        _ => 0,
    }
}
fn node_kind_name(id: i64) -> &'static str {
    match id {
        1 => "identifier",
        2 => "type_identifier",
        3 => "field_identifier",
        4 => "property_identifier",
        5 => "package_identifier",
        6 => "shorthand_property_identifier",
        _ => "unknown",
    }
}

async fn ensure_path_id(tx: &turso::transaction::Transaction<'_>, path: &str) -> Result<i64> {
    tx.execute("INSERT OR IGNORE INTO paths(path) VALUES(?1)", [path])
        .await?;
    let mut rows = tx
        .query("SELECT path_id FROM paths WHERE path=?1", [path])
        .await?;
    Ok(rows
        .next()
        .await?
        .context("path dictionary insert missing")?
        .get(0)?)
}

async fn migrate_occurrence_index(conn: &Connection) -> Result<()> {
    let mut file_columns = conn.query("PRAGMA table_info(files)", ()).await?;
    let mut has_source_digest = false;
    while let Some(row) = file_columns.next().await? {
        has_source_digest |= row.get::<String>(1)? == "source_digest";
    }
    drop(file_columns);
    if !has_source_digest {
        conn.execute_batch("ALTER TABLE files ADD COLUMN source_digest BLOB")
            .await?;
    }

    let mut rows = conn.query("PRAGMA table_info(occurrences)", ()).await?;
    let mut compact = false;
    while let Some(row) = rows.next().await? {
        if row.get::<String>(1)? == "path_id" {
            compact = true;
        }
    }
    drop(rows);
    if compact {
        let mut version = conn
            .query(
                "SELECT 1 FROM metadata WHERE key='occurrence_index_schema'",
                (),
            )
            .await?;
        let needs_backfill = version.next().await?.is_none();
        drop(version);
        if needs_backfill {
            let tx = conn.unchecked_transaction().await?;
            tx.execute("INSERT OR IGNORE INTO indexed_symbol_files(path_id) SELECT DISTINCT path_id FROM occurrences", ()).await?;
            tx.execute(
                "INSERT OR REPLACE INTO metadata(key,value) VALUES('occurrence_index_schema','1')",
                (),
            )
            .await?;
            tx.commit().await?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS occurrences_path ON occurrences(path_id,start_byte)",
        )
        .await?;
        return Ok(());
    }
    let tx = conn.unchecked_transaction().await?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS paths(path_id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
      CREATE TABLE IF NOT EXISTS symbol_names(name_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
      INSERT OR IGNORE INTO paths(path) SELECT DISTINCT path FROM occurrences;
      INSERT OR IGNORE INTO symbol_names(name) SELECT DISTINCT name FROM occurrences;
      CREATE TABLE occurrences_compact(path_id INTEGER NOT NULL, name_id INTEGER NOT NULL, node_kind INTEGER NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, is_definition INTEGER NOT NULL, PRIMARY KEY(name_id,is_definition,path_id,start_byte,end_byte));
      INSERT INTO occurrences_compact SELECT p.path_id,n.name_id,
        CASE o.node_kind WHEN 'identifier' THEN 1 WHEN 'type_identifier' THEN 2 WHEN 'field_identifier' THEN 3 WHEN 'property_identifier' THEN 4 WHEN 'package_identifier' THEN 5 WHEN 'shorthand_property_identifier' THEN 6 ELSE 0 END,
        o.start_byte,o.end_byte,o.is_definition FROM occurrences o JOIN paths p ON p.path=o.path JOIN symbol_names n ON n.name=o.name;
      DROP TABLE occurrences;
      ALTER TABLE occurrences_compact RENAME TO occurrences;
      INSERT OR IGNORE INTO indexed_symbol_files(path_id) SELECT DISTINCT path_id FROM occurrences;
      INSERT OR REPLACE INTO metadata(key,value) VALUES('occurrence_index_schema','1');
      CREATE INDEX occurrences_path ON occurrences(path_id,start_byte);").await?;
    tx.commit().await?;
    Ok(())
}

async fn validate_existing_format(conn: &Connection) -> Result<()> {
    let mut tables = conn
        .query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            (),
        )
        .await?;
    let mut has_metadata = false;
    let mut has_user_tables = false;
    while let Some(row) = tables.next().await? {
        has_user_tables = true;
        has_metadata |= row.get::<String>(0)? == "metadata";
    }
    drop(tables);
    if !has_user_tables {
        return Ok(());
    }
    if has_metadata {
        let mut format = conn
            .query("SELECT value FROM metadata WHERE key='format_version'", ())
            .await?;
        if let Some(row) = format.next().await? {
            let stored: String = row.get(0)?;
            if stored != FORMAT_ID {
                bail!(
                    "database format {stored} is incompatible with {FORMAT_ID}; use a new database path or migrate explicitly"
                );
            }
            return Ok(());
        }
    }
    bail!("database has unversioned data; use a new database path or migrate explicitly")
}

impl Scdb {
    pub async fn open(root: impl AsRef<Path>, db_path: impl AsRef<Path>) -> Result<Self> {
        let root = std::fs::canonicalize(root.as_ref()).context("canonicalize source root")?;
        let db_path = db_path.as_ref();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db_path_string = db_path.to_string_lossy();
        let db = turso::Builder::new_local(&db_path_string)
            .build()
            .await
            .context("open local Turso database")?;
        let conn = db.connect()?;
        validate_existing_format(&conn).await?;
        let tx = conn.unchecked_transaction().await?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS structures (
               hash BLOB PRIMARY KEY, language TEXT NOT NULL, payload BLOB NOT NULL,
               raw_size INTEGER NOT NULL, node_count INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS files (
               path TEXT PRIMARY KEY, language TEXT NOT NULL, hash BLOB NOT NULL,
               source_digest BLOB, updated_at INTEGER NOT NULL,
               FOREIGN KEY(hash) REFERENCES structures(hash)
             );
             CREATE TABLE IF NOT EXISTS paths(path_id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS symbol_names(name_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS indexed_symbol_files(path_id INTEGER PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS occurrences (
               path_id INTEGER NOT NULL, name_id INTEGER NOT NULL, node_kind INTEGER NOT NULL,
               start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, is_definition INTEGER NOT NULL,
               PRIMARY KEY(name_id, is_definition, path_id, start_byte, end_byte)
             );
             CREATE TABLE IF NOT EXISTS commits (
               oid TEXT PRIMARY KEY, tree_oid TEXT NOT NULL, committed_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS commit_parents (
               commit_oid TEXT NOT NULL, parent_oid TEXT NOT NULL, parent_order INTEGER NOT NULL,
               PRIMARY KEY(commit_oid, parent_order)
             );
             CREATE TABLE IF NOT EXISTS refs (
               name TEXT PRIMARY KEY, target_oid TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS commit_files (
               commit_oid TEXT NOT NULL, path TEXT NOT NULL, blob_oid TEXT,
               structure_hash BLOB, PRIMARY KEY(commit_oid, path)
             );
             CREATE TABLE IF NOT EXISTS blob_structures (
               blob_oid TEXT NOT NULL, language TEXT NOT NULL, structure_hash BLOB NOT NULL,
               raw_size INTEGER NOT NULL, node_count INTEGER NOT NULL,
               PRIMARY KEY(blob_oid, language)
             );
             CREATE TABLE IF NOT EXISTS ingestion_runs (
               id INTEGER PRIMARY KEY, commits INTEGER NOT NULL, blobs INTEGER NOT NULL,
               source_bytes INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL, completed_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS metadata (
               key TEXT PRIMARY KEY, value TEXT NOT NULL
             );",
        )
        .await
        .context("initialize SCDB schema")?;
        let mut format = tx
            .query("SELECT value FROM metadata WHERE key='format_version'", ())
            .await?;
        if let Some(row) = format.next().await? {
            let stored: String = row.get(0)?;
            if stored != FORMAT_ID {
                bail!(
                    "database format {stored} is incompatible with {FORMAT_ID}; use a new database path or migrate explicitly"
                );
            }
            drop(row);
            drop(format);
        } else {
            let mut state = tx
                .query(
                    "SELECT (SELECT COUNT(*) FROM structures), (SELECT COUNT(*) FROM commits)",
                    (),
                )
                .await?;
            let state = state.next().await?.context("database state row missing")?;
            if state.get::<i64>(0)? > 0 || state.get::<i64>(1)? > 0 {
                bail!(
                    "database has unversioned data; use a new database path or migrate explicitly"
                );
            }
            drop(state);
            tx.execute(
                "INSERT INTO metadata(key, value) VALUES('format_version', ?1)",
                [FORMAT_ID],
            )
            .await?;
            drop(format);
        }
        tx.commit()
            .await
            .context("commit SCDB schema initialization")?;
        migrate_occurrence_index(&conn).await?;
        let _ = db; // Connection owns the database handle for the lifetime of this store.
        Ok(Self(Arc::new(Mutex::new(Inner {
            root,
            db_path: db_path.to_path_buf(),
            conn,
        }))))
    }

    pub async fn index_path(&self, path: &Path) -> Result<Option<IndexResult>> {
        let inner = self.0.lock().await;
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            inner.root.join(path)
        };
        let relative = absolute
            .strip_prefix(&inner.root)
            .context("file is outside indexed root")?;
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("unsafe file path");
        }
        if std::fs::symlink_metadata(&absolute).is_ok_and(|m| m.file_type().is_symlink()) {
            return Ok(None);
        }
        if !absolute.exists() {
            let rel = relative.to_string_lossy().replace('\\', "/");
            let tx = inner.conn.unchecked_transaction().await?;
            tx.execute("DELETE FROM files WHERE path = ?1", [rel.as_str()])
                .await?;
            tx.execute(
                "DELETE FROM occurrences WHERE path_id=(SELECT path_id FROM paths WHERE path=?1)",
                [rel.as_str()],
            )
            .await?;
            tx.execute("DELETE FROM indexed_symbol_files WHERE path_id=(SELECT path_id FROM paths WHERE path=?1)", [rel.as_str()]).await?;
            tx.execute("DELETE FROM structures WHERE NOT EXISTS (SELECT 1 FROM files WHERE files.hash=structures.hash) AND NOT EXISTS (SELECT 1 FROM commit_files WHERE commit_files.structure_hash=structures.hash)", ()).await?;
            tx.commit().await?;
            return Ok(None);
        }
        let metadata = std::fs::metadata(&absolute)?;
        if !metadata.is_file() || metadata.len() > MAX_SOURCE_BYTES {
            return Ok(None);
        }
        let bytes = std::fs::read(&absolute).context("read source file")?;
        let Some(language) = language_for(&absolute) else {
            return Ok(None);
        };
        let rel = relative.to_string_lossy().replace('\\', "/");
        let source_digest = blake3::hash(&bytes);

        let mut old = inner
            .conn
            .query("SELECT f.hash,f.source_digest,f.language,s.node_count,EXISTS(SELECT 1 FROM indexed_symbol_files i JOIN paths p ON p.path_id=i.path_id WHERE p.path=f.path) FROM files f JOIN structures s ON s.hash=f.hash WHERE f.path=?1", [rel.as_str()])
            .await?;
        let previous_hash = if let Some(row) = old.next().await? {
            let previous = row.get::<Vec<u8>>(0)?;
            let previous_digest = row.get::<Option<Vec<u8>>>(1)?;
            let previous_language: String = row.get(2)?;
            let previous_nodes = row.get::<i64>(3)? as usize;
            let symbols_indexed = row.get::<i64>(4)? != 0;
            if previous_digest.as_deref() == Some(source_digest.as_bytes())
                && previous_language == language
                && symbols_indexed
            {
                return Ok(Some(IndexResult {
                    path: rel,
                    language: language.into(),
                    hash: blake3::Hash::from_bytes(
                        previous
                            .try_into()
                            .map_err(|_| anyhow::anyhow!("invalid stored structural hash"))?,
                    )
                    .to_hex()
                    .to_string(),
                    changed: false,
                    nodes: previous_nodes,
                }));
            }
            Some(previous)
        } else {
            None
        };
        drop(old);

        let (payload, nodes, has_error, occurrences) = parse_and_encode(language, &bytes, true)?;
        if has_error { /* Error nodes remain represented; indexing is still useful while editing. */
        }
        let hash = structural_hash(language, &payload);
        let hash_hex = blake3::Hash::from_bytes(hash).to_hex().to_string();
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;

        if previous_hash.as_deref() == Some(hash.as_slice()) {
            let tx = inner.conn.unchecked_transaction().await?;
            tx.execute(
                "UPDATE files SET source_digest=?2,updated_at=?3 WHERE path=?1",
                (rel.as_str(), source_digest.as_bytes().as_slice(), now),
            )
            .await?;
            tx.execute(
                "DELETE FROM occurrences WHERE path_id=(SELECT path_id FROM paths WHERE path=?1)",
                [rel.as_str()],
            )
            .await?;
            let path_id = ensure_path_id(&tx, &rel).await?;
            tx.execute(
                "INSERT OR IGNORE INTO indexed_symbol_files(path_id) VALUES(?1)",
                [path_id],
            )
            .await?;
            let mut name_ids = std::collections::HashMap::new();
            for occurrence in &occurrences {
                insert_occurrence(&tx, path_id, occurrence, &mut name_ids).await?;
            }
            tx.commit().await?;
            return Ok(Some(IndexResult {
                path: rel,
                language: language.into(),
                hash: hash_hex,
                changed: false,
                nodes,
            }));
        }

        let compressed =
            zstd::stream::encode_all(payload.as_slice(), 3).context("compress AST encoding")?;
        let tx = inner.conn.unchecked_transaction().await?;
        tx.execute("INSERT OR IGNORE INTO structures(hash, language, payload, raw_size, node_count) VALUES(?1, ?2, ?3, ?4, ?5)",
            (hash.as_slice(), language, compressed, payload.len() as i64, nodes as i64)).await?;
        tx.execute("INSERT INTO files(path, language, hash, source_digest, updated_at) VALUES(?1, ?2, ?3, ?4, ?5) ON CONFLICT(path) DO UPDATE SET language=excluded.language, hash=excluded.hash, source_digest=excluded.source_digest, updated_at=excluded.updated_at",
            (rel.as_str(), language, hash.as_slice(), source_digest.as_bytes().as_slice(), now)).await?;
        tx.execute(
            "DELETE FROM occurrences WHERE path_id=(SELECT path_id FROM paths WHERE path=?1)",
            [rel.as_str()],
        )
        .await?;
        let path_id = ensure_path_id(&tx, &rel).await?;
        tx.execute(
            "INSERT OR IGNORE INTO indexed_symbol_files(path_id) VALUES(?1)",
            [path_id],
        )
        .await?;
        let mut name_ids = std::collections::HashMap::new();
        for occurrence in &occurrences {
            insert_occurrence(&tx, path_id, occurrence, &mut name_ids).await?;
        }
        if let Some(previous_hash) = previous_hash {
            tx.execute("DELETE FROM structures WHERE hash=?1 AND NOT EXISTS (SELECT 1 FROM files WHERE files.hash=structures.hash) AND NOT EXISTS (SELECT 1 FROM commit_files WHERE commit_files.structure_hash=structures.hash)", [previous_hash]).await?;
        }
        tx.commit().await?;
        Ok(Some(IndexResult {
            path: rel,
            language: language.into(),
            hash: hash_hex,
            changed: true,
            nodes,
        }))
    }

    pub async fn get_file(&self, path: &str) -> Result<Option<FileAst>> {
        let inner = self.0.lock().await;
        let mut rows = inner.conn.query(
            "SELECT f.path, f.language, f.hash, s.payload, s.raw_size FROM files f JOIN structures s ON s.hash=f.hash WHERE f.path=?1", [path]
        ).await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let file_path: String = row.get(0)?;
        let language: String = row.get(1)?;
        let hash_bytes: Vec<u8> = row.get(2)?;
        let compressed: Vec<u8> = row.get(3)?;
        let raw_size: i64 = row.get(4)?;
        let payload = decompress_ast(&compressed, raw_size)?;
        let hash_array: [u8; 32] = hash_bytes
            .as_slice()
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid hash length"))?;
        let hash = blake3::Hash::from_bytes(hash_array).to_hex().to_string();
        if structural_hash(&language, &payload) != hash_array {
            bail!("structural hash mismatch for {file_path}");
        }
        let ast = decode_ast(&payload, &language)?;
        Ok(Some(FileAst {
            path: file_path,
            language,
            hash,
            ast,
        }))
    }

    pub async fn get_commit_file(&self, commit: &str, path: &str) -> Result<Option<FileAst>> {
        let inner = self.0.lock().await;
        let mut rows = inner
            .conn
            .query(
                "WITH RECURSIVE ancestry(oid, depth) AS (
               SELECT ?1, 0
               UNION ALL
               SELECT p.parent_oid, a.depth + 1 FROM commit_parents p
               JOIN ancestry a ON p.commit_oid = a.oid
               WHERE p.parent_order = 0 AND a.depth < 10000
                 AND NOT EXISTS (
                   SELECT 1 FROM commit_files seen
                   WHERE seen.commit_oid = a.oid AND seen.path = ?2
                 )
             )
             SELECT cf.path, cf.structure_hash, s.language, s.payload, s.raw_size
             FROM ancestry a JOIN commit_files cf ON cf.commit_oid = a.oid AND cf.path = ?2
             LEFT JOIN structures s ON s.hash = cf.structure_hash
             ORDER BY a.depth LIMIT 1",
                (commit, path),
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let file_path: String = row.get(0)?;
        let Some(hash_bytes) = row.get::<Option<Vec<u8>>>(1)? else {
            return Ok(None); // The nearest state change is a deletion.
        };
        let language: String = row.get(2)?;
        let compressed: Vec<u8> = row.get(3)?;
        let raw_size: i64 = row.get(4)?;
        let payload = decompress_ast(&compressed, raw_size)?;
        let hash_array: [u8; 32] = hash_bytes
            .as_slice()
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid hash length"))?;
        let hash = blake3::Hash::from_bytes(hash_array).to_hex().to_string();
        if structural_hash(&language, &payload) != hash_array {
            bail!("structural hash mismatch for {file_path} at {commit}");
        }
        let ast = decode_ast(&payload, &language)?;
        Ok(Some(FileAst {
            path: file_path,
            language,
            hash,
            ast,
        }))
    }

    pub async fn stats(&self) -> Result<String> {
        let inner = self.0.lock().await;
        let mut rows = inner.conn.query("SELECT (SELECT COUNT(*) FROM files), (SELECT COUNT(*) FROM structures), COALESCE((SELECT SUM(raw_size) FROM structures),0), COALESCE((SELECT SUM(length(payload)) FROM structures),0), (SELECT COUNT(*) FROM commits), COALESCE((SELECT SUM(source_bytes) FROM ingestion_runs),0), COALESCE((SELECT SUM(elapsed_ms) FROM ingestion_runs),0), (SELECT COUNT(*) FROM occurrences)", ()).await?;
        let row = rows.next().await?.context("stats row missing")?;
        Ok(format!(
            "files={} unique_structures={} ast_bytes={} compressed_bytes={} commits={} historical_source_bytes={} ingestion_ms={} occurrences={} database_bytes={}",
            row.get::<i64>(0)?,
            row.get::<i64>(1)?,
            row.get::<i64>(2)?,
            row.get::<i64>(3)?,
            row.get::<i64>(4)?,
            row.get::<i64>(5)?,
            row.get::<i64>(6)?,
            row.get::<i64>(7)?,
            physical_database_bytes(&inner.db_path)
        ))
    }

    pub async fn compact(&self) -> Result<u64> {
        let inner = self.0.lock().await;
        let before = physical_database_bytes(&inner.db_path);
        let tx = inner.conn.unchecked_transaction().await?;
        tx.execute("DELETE FROM structures WHERE NOT EXISTS (SELECT 1 FROM files WHERE files.hash=structures.hash) AND NOT EXISTS (SELECT 1 FROM commit_files WHERE commit_files.structure_hash=structures.hash)", ()).await?;
        tx.execute("DELETE FROM symbol_names WHERE NOT EXISTS (SELECT 1 FROM occurrences WHERE occurrences.name_id=symbol_names.name_id)", ()).await?;
        tx.execute("DELETE FROM paths WHERE NOT EXISTS (SELECT 1 FROM occurrences WHERE occurrences.path_id=paths.path_id) AND NOT EXISTS (SELECT 1 FROM indexed_symbol_files WHERE indexed_symbol_files.path_id=paths.path_id)", ()).await?;
        tx.commit().await?;
        // Turso's in-place VACUUM remains experimental; this prunes rows but
        // does not promise to shrink the database file.
        let after = physical_database_bytes(&inner.db_path);
        Ok(before.saturating_sub(after))
    }

    pub async fn verify(&self) -> Result<VerificationReport> {
        let inner = self.0.lock().await;
        let mut rows = inner
            .conn
            .query("SELECT hash,language,payload,raw_size FROM structures", ())
            .await?;
        let mut structures = 0;
        while let Some(row) = rows.next().await? {
            let hash: Vec<u8> = row.get(0)?;
            let language: String = row.get(1)?;
            let compressed: Vec<u8> = row.get(2)?;
            let raw_size: i64 = row.get(3)?;
            let payload = decompress_ast(&compressed, raw_size)?;
            let expected: [u8; 32] = hash
                .as_slice()
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid structural hash length"))?;
            if structural_hash(&language, &payload) != expected {
                bail!(
                    "structural hash mismatch in stored structure {}",
                    blake3::Hash::from_bytes(expected)
                );
            }
            decode_ast(&payload, &language).context("invalid stored AST encoding")?;
            structures += 1;
        }
        drop(rows);
        let files = checked_count(
            &inner.conn,
            "SELECT COUNT(*) FROM files f JOIN structures s ON s.hash=f.hash",
        )
        .await?;
        let invalid_files = checked_count(&inner.conn, "SELECT COUNT(*) FROM files f LEFT JOIN structures s ON s.hash=f.hash WHERE s.hash IS NULL").await?;
        let commits = checked_count(&inner.conn, "SELECT COUNT(*) FROM commits").await?;
        let invalid_parents = checked_count(&inner.conn, "SELECT COUNT(*) FROM commit_parents p LEFT JOIN commits c ON c.oid=p.commit_oid LEFT JOIN commits parent ON parent.oid=p.parent_oid WHERE c.oid IS NULL OR parent.oid IS NULL").await?;
        let invalid_refs = checked_count(&inner.conn, "SELECT COUNT(*) FROM refs r LEFT JOIN commits c ON c.oid=r.target_oid WHERE c.oid IS NULL").await?;
        let invalid_commit_files = checked_count(&inner.conn, "SELECT COUNT(*) FROM commit_files f LEFT JOIN commits c ON c.oid=f.commit_oid LEFT JOIN structures s ON s.hash=f.structure_hash WHERE c.oid IS NULL OR (f.structure_hash IS NOT NULL AND s.hash IS NULL)").await?;
        let invalid_blob_structures = checked_count(&inner.conn, "SELECT COUNT(*) FROM blob_structures b LEFT JOIN structures s ON s.hash=b.structure_hash WHERE s.hash IS NULL").await?;
        let invalid_occurrences = checked_count(&inner.conn, "SELECT COUNT(*) FROM occurrences o LEFT JOIN paths p ON p.path_id=o.path_id LEFT JOIN symbol_names n ON n.name_id=o.name_id WHERE p.path_id IS NULL OR n.name_id IS NULL").await?;
        if invalid_files
            + invalid_parents
            + invalid_refs
            + invalid_commit_files
            + invalid_blob_structures
            + invalid_occurrences
            != 0
        {
            bail!(
                "database reference verification failed: files={invalid_files} parents={invalid_parents} refs={invalid_refs} commit_files={invalid_commit_files} blob_structures={invalid_blob_structures} occurrences={invalid_occurrences}"
            );
        }
        let occurrences = checked_count(&inner.conn, "SELECT COUNT(*) FROM occurrences").await?;
        Ok(VerificationReport {
            structures,
            files: files.try_into()?,
            commits: commits.try_into()?,
            occurrences: occurrences.try_into()?,
        })
    }

    pub async fn find_symbols(
        &self,
        name: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SymbolOccurrence>> {
        let inner = self.0.lock().await;
        let mut rows = inner.conn.query(
            "SELECT p.path,n.name,o.node_kind,o.start_byte,o.end_byte,o.is_definition FROM occurrences o JOIN paths p ON p.path_id=o.path_id JOIN symbol_names n ON n.name_id=o.name_id WHERE n.name=?1 AND o.is_definition=1 AND (?2 IS NULL OR substr(p.path,1,length(?2))=?2) ORDER BY p.path,o.start_byte LIMIT ?3",
            (name, scope, limit.clamp(1, 1000) as i64),
        ).await?;
        let mut output = Vec::new();
        while let Some(row) = rows.next().await? {
            output.push(read_occurrence(&row)?);
        }
        Ok(output)
    }

    pub async fn find_references(
        &self,
        name: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SymbolOccurrence>> {
        let inner = self.0.lock().await;
        let mut rows = inner.conn.query(
            "SELECT p.path,n.name,o.node_kind,o.start_byte,o.end_byte,o.is_definition FROM occurrences o JOIN paths p ON p.path_id=o.path_id JOIN symbol_names n ON n.name_id=o.name_id WHERE n.name=?1 AND o.is_definition=0 AND (?2 IS NULL OR substr(p.path,1,length(?2))=?2) ORDER BY p.path,o.start_byte LIMIT ?3",
            (name, scope, limit.clamp(1, 1000) as i64),
        ).await?;
        let mut output = Vec::new();
        while let Some(row) = rows.next().await? {
            output.push(read_occurrence(&row)?);
        }
        Ok(output)
    }

    /// File-level syntactic name graph. Edges indicate a shared identifier spelling,
    /// not a semantically resolved symbol reference.
    pub async fn impact_tree(
        &self,
        name: &str,
        max_depth: usize,
        limit: usize,
    ) -> Result<ImpactTree> {
        let max_depth = max_depth.clamp(1, 8);
        let limit = limit.clamp(1, 1000);
        let roots = self.find_symbols(name, None, limit).await?;
        let mut nodes = roots
            .iter()
            .map(|r| r.path.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let mut edges = Vec::new();
        let mut frontier = roots
            .iter()
            .map(|r| (r.path.clone(), name.to_owned(), 0usize))
            .collect::<Vec<_>>();
        let mut visited = std::collections::HashSet::new();
        while let Some((source, symbol, depth)) = frontier.pop() {
            if edges.len() >= limit
                || depth >= max_depth
                || !visited.insert((source.clone(), symbol.clone()))
            {
                continue;
            }
            for occurrence in self.find_references(&symbol, None, limit).await? {
                if occurrence.path == source || nodes.len() >= limit {
                    continue;
                }
                let target = occurrence.path.clone();
                let is_new = nodes.insert(target.clone());
                edges.push(ImpactEdge {
                    from: source.clone(),
                    to: target.clone(),
                    symbol: symbol.clone(),
                    depth: depth + 1,
                });
                if is_new && depth + 1 < max_depth {
                    // Continue from declarations in the newly impacted file. This is a
                    // bounded file dependency approximation, not symbol resolution.
                    let declarations = self.list_file_symbols(&target, limit).await?;
                    for definition in declarations {
                        frontier.push((target.clone(), definition.name, depth + 1));
                    }
                }
            }
        }
        edges.sort_by(|a, b| {
            (&a.depth, &a.from, &a.to, &a.symbol).cmp(&(&b.depth, &b.from, &b.to, &b.symbol))
        });
        edges.dedup_by(|a, b| a.from == b.from && a.to == b.to && a.symbol == b.symbol);
        Ok(ImpactTree {
            provenance: "working-tree; syntactic-name approximation".into(),
            roots,
            nodes: nodes.into_iter().collect(),
            edges,
        })
    }

    async fn list_file_symbols(&self, path: &str, limit: usize) -> Result<Vec<SymbolOccurrence>> {
        let inner = self.0.lock().await;
        let mut rows = inner.conn.query("SELECT p.path,n.name,o.node_kind,o.start_byte,o.end_byte,o.is_definition FROM occurrences o JOIN paths p ON p.path_id=o.path_id JOIN symbol_names n ON n.name_id=o.name_id WHERE p.path=?1 AND o.is_definition=1 ORDER BY o.start_byte LIMIT ?2", (path, limit.clamp(1, 1000) as i64)).await?;
        let mut output = Vec::new();
        while let Some(row) = rows.next().await? {
            output.push(read_occurrence(&row)?);
        }
        Ok(output)
    }

    pub async fn index_all(&self) -> Result<Vec<IndexResult>> {
        let root = self.0.lock().await.root.clone();
        let mut todo = vec![root.clone()];
        let mut results = Vec::new();
        while let Some(dir) = todo.pop() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let ty = entry.file_type()?;
                if ty.is_symlink() {
                    continue;
                }
                if ty.is_dir() {
                    let name = entry.file_name();
                    if name == ".git"
                        || name == "target"
                        || name == "node_modules"
                        || name == "cqdb"
                        || name == ".angular"
                    {
                        continue;
                    }
                    todo.push(entry.path());
                } else if ty.is_file()
                    && let Some(result) = self.index_path(&entry.path()).await?
                {
                    results.push(result);
                }
            }
        }
        Ok(results)
    }

    pub async fn ingest_git_history(&self) -> Result<String> {
        let started = std::time::Instant::now();
        let root = self.0.lock().await.root.clone();
        let repo = gix::open(&root).context("open Git repository")?;
        let refs = repo
            .references()?
            .all()?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut tips = Vec::new();
        let mut ref_rows = Vec::new();
        for mut reference in refs {
            let name = reference.name().as_bstr().to_str()?.to_owned();
            if let Ok(target) = reference.peel_to_id() {
                let target = target.detach();
                tips.push(target);
                ref_rows.push((name, target.to_string()));
            }
        }
        let mut seen_blobs = std::collections::HashSet::<(String, String)>::new();
        let mut parsed_blobs =
            std::collections::HashMap::<(String, String), ([u8; 32], usize)>::new();
        let mut commit_count = 0i64;
        let mut source_bytes = 0i64;
        let walk = repo
            .rev_walk(tips)
            .sorting(gix::revision::walk::Sorting::BreadthFirst)
            .all()?;
        for info in walk {
            let info = info?;
            let commit = repo.find_commit(info.id)?;
            let oid = commit.id.to_string();
            {
                let inner = self.0.lock().await;
                let mut rows = inner
                    .conn
                    .query("SELECT 1 FROM commits WHERE oid=?1", [oid.as_str()])
                    .await?;
                if rows.next().await?.is_some() {
                    continue;
                }
            }
            let decoded = commit.decode()?;
            let tree_oid = decoded.tree.to_string();
            let committed_at = commit.time()?.seconds;
            let parent_ids = commit
                .parent_ids()
                .map(|id| id.to_string())
                .collect::<Vec<_>>();
            let mut first_parent_paths = std::collections::HashMap::<String, String>::new();
            if let Some(parent_id) = commit.parent_ids().next() {
                let parent = repo.find_commit(parent_id)?;
                for entry in parent.tree()?.traverse().breadthfirst.files()? {
                    if !entry.mode.is_blob() {
                        continue;
                    }
                    let path = entry.filepath.to_str()?.to_owned();
                    if language_for(Path::new(&path)).is_some() {
                        first_parent_paths.insert(path, entry.oid.to_string());
                    }
                }
            }
            let mut current_paths = std::collections::HashSet::<String>::new();
            let mut file_rows = Vec::<(
                String,
                Option<String>,
                Option<[u8; 32]>,
                String,
                Option<Vec<u8>>,
                usize,
            )>::new();
            let tree = commit.tree()?;
            for entry in tree.traverse().breadthfirst.files()? {
                if !entry.mode.is_blob() {
                    continue;
                }
                let path = entry.filepath.to_str()?.to_owned();
                let Some(language) = language_for(Path::new(&path)) else {
                    continue;
                };
                let blob_id = entry.oid.to_string();
                current_paths.insert(path.clone());
                if first_parent_paths.get(&path) == Some(&blob_id) {
                    continue;
                }
                let blob_key = (blob_id.clone(), language.to_owned());
                if let Some((hash, nodes)) = parsed_blobs.get(&blob_key) {
                    file_rows.push((
                        path,
                        Some(blob_id),
                        Some(*hash),
                        language.to_owned(),
                        None,
                        *nodes,
                    ));
                    continue;
                }
                {
                    let inner = self.0.lock().await;
                    let mut rows = inner.conn.query("SELECT structure_hash, node_count FROM blob_structures WHERE blob_oid=?1 AND language=?2", (blob_id.as_str(), language)).await?;
                    if let Some(row) = rows.next().await? {
                        let stored: Vec<u8> = row.get(0)?;
                        let hash: [u8; 32] = stored
                            .try_into()
                            .map_err(|_| anyhow::anyhow!("invalid stored structural hash"))?;
                        let nodes = row.get::<i64>(1)? as usize;
                        parsed_blobs.insert(blob_key, (hash, nodes));
                        file_rows.push((
                            path,
                            Some(blob_id),
                            Some(hash),
                            language.to_owned(),
                            None,
                            nodes,
                        ));
                        continue;
                    }
                }
                let blob = repo.find_blob(entry.oid)?;
                if blob.data.len() as u64 > MAX_SOURCE_BYTES {
                    continue;
                }
                seen_blobs.insert(blob_key.clone());
                source_bytes += blob.data.len() as i64;
                let (payload, nodes, _, _) = parse_and_encode(language, &blob.data, false)?;
                let hash = structural_hash(language, &payload);
                parsed_blobs.insert(blob_key, (hash, nodes));
                file_rows.push((
                    path,
                    Some(blob_id),
                    Some(hash),
                    language.into(),
                    Some(payload),
                    nodes,
                ));
            }
            for path in first_parent_paths.keys() {
                if !current_paths.contains(path) {
                    file_rows.push((path.clone(), None, None, String::new(), None, 0));
                }
            }
            let inner = self.0.lock().await;
            let tx = inner.conn.unchecked_transaction().await?;
            tx.execute(
                "INSERT OR IGNORE INTO commits(oid, tree_oid, committed_at) VALUES(?1, ?2, ?3)",
                (oid.as_str(), tree_oid.as_str(), committed_at),
            )
            .await?;
            for (order, parent) in parent_ids.iter().enumerate() {
                tx.execute("INSERT OR IGNORE INTO commit_parents(commit_oid, parent_oid, parent_order) VALUES(?1, ?2, ?3)",
                    (oid.as_str(), parent.as_str(), order as i64)).await?;
            }
            for (path, blob_id, hash, language, payload, nodes) in file_rows {
                if let (Some(blob_id), Some(hash)) = (blob_id.as_deref(), hash) {
                    if let Some(payload) = payload {
                        let compressed = zstd::stream::encode_all(payload.as_slice(), 3)?;
                        tx.execute("INSERT OR IGNORE INTO structures(hash, language, payload, raw_size, node_count) VALUES(?1, ?2, ?3, ?4, ?5)",
                        (hash.as_slice(), language.as_str(), compressed, payload.len() as i64, nodes as i64)).await?;
                        tx.execute("INSERT OR IGNORE INTO blob_structures(blob_oid, language, structure_hash, raw_size, node_count) VALUES(?1, ?2, ?3, ?4, ?5)",
                        (blob_id, language.as_str(), hash.as_slice(), payload.len() as i64, nodes as i64)).await?;
                    }
                    tx.execute("INSERT OR IGNORE INTO commit_files(commit_oid, path, blob_oid, structure_hash) VALUES(?1, ?2, ?3, ?4)",
                        (oid.as_str(), path.as_str(), blob_id, hash.as_slice())).await?;
                } else {
                    tx.execute("INSERT OR IGNORE INTO commit_files(commit_oid, path, blob_oid, structure_hash) VALUES(?1, ?2, NULL, NULL)",
                        (oid.as_str(), path.as_str())).await?;
                }
            }
            tx.commit().await?;
            commit_count += 1;
        }
        let inner = self.0.lock().await;
        let mut current_refs = std::collections::HashMap::<String, String>::new();
        let mut rows = inner
            .conn
            .query("SELECT name, target_oid FROM refs", ())
            .await?;
        while let Some(row) = rows.next().await? {
            current_refs.insert(row.get(0)?, row.get(1)?);
        }
        let desired_refs = ref_rows
            .iter()
            .cloned()
            .collect::<std::collections::HashMap<_, _>>();
        let refs_changed = current_refs != desired_refs;
        let elapsed_ms = started.elapsed().as_millis() as i64;
        let has_ingestion = commit_count > 0 || !seen_blobs.is_empty();
        if refs_changed || has_ingestion {
            let tx = inner.conn.unchecked_transaction().await?;
            if refs_changed {
                tx.execute("DELETE FROM refs", ()).await?;
                for (name, target) in ref_rows {
                    tx.execute(
                        "INSERT INTO refs(name, target_oid) VALUES(?1, ?2)",
                        (name.as_str(), target.as_str()),
                    )
                    .await?;
                }
            }
            if has_ingestion {
                tx.execute("INSERT INTO ingestion_runs(commits, blobs, source_bytes, elapsed_ms, completed_at) VALUES(?1, ?2, ?3, ?4, ?5)",
                    (commit_count, seen_blobs.len() as i64, source_bytes, elapsed_ms, SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64)).await?;
            }
            tx.commit().await?;
        }
        Ok(format!(
            "commits={commit_count} blob_language_pairs={} source_bytes={source_bytes} elapsed_ms={elapsed_ms} bytes_per_second={}",
            seen_blobs.len(),
            if elapsed_ms > 0 {
                source_bytes * 1000 / elapsed_ms
            } else {
                0
            }
        ))
    }
}

fn structural_hash(language: &str, payload: &[u8]) -> [u8; 32] {
    let mut digest = blake3::Hasher::new();
    digest.update(FORMAT_VERSION);
    digest.update(language.as_bytes());
    digest.update(payload);
    *digest.finalize().as_bytes()
}

async fn checked_count(conn: &Connection, sql: &str) -> Result<i64> {
    let mut rows = conn.query(sql, ()).await?;
    let count = rows
        .next()
        .await?
        .context("verification count missing")?
        .get(0)?;
    Ok(count)
}

fn decompress_ast(compressed: &[u8], expected_size: i64) -> Result<Vec<u8>> {
    if expected_size < 0 || expected_size as usize > MAX_AST_BYTES {
        bail!("stored AST size exceeds the configured limit");
    }
    let mut decoder =
        zstd::stream::read::Decoder::new(compressed).context("initialize AST decompressor")?;
    decoder
        .window_log_max(26)
        .context("set AST decompression window limit")?;
    let mut decoder = decoder.take(expected_size as u64 + 1);
    let mut output = Vec::with_capacity(expected_size as usize);
    decoder
        .read_to_end(&mut output)
        .context("decompress AST payload")?;
    if output.len() != expected_size as usize {
        bail!("decompressed AST size does not match stored metadata");
    }
    Ok(output)
}

fn physical_database_bytes(db_path: &Path) -> u64 {
    [
        db_path.to_path_buf(),
        PathBuf::from(format!("{}-wal", db_path.display())),
        PathBuf::from(format!("{}-shm", db_path.display())),
        PathBuf::from(format!("{}-journal", db_path.display())),
    ]
    .iter()
    .filter_map(|path| std::fs::metadata(path).ok())
    .map(|metadata| metadata.len())
    .sum()
}

fn language_for(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "rs" => Some("rust"),
        "go" => Some("go"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        _ => None,
    }
}

fn parse_and_encode(
    language: &str,
    source: &[u8],
    collect_symbols: bool,
) -> Result<(Vec<u8>, usize, bool, Vec<ParsedOccurrence>)> {
    let mut parser = tree_sitter::Parser::new();
    let grammar = grammar_for(language)?;
    parser
        .set_language(&grammar)
        .context("load Tree-sitter grammar")?;
    let tree = parser.parse(source, None).context("parse source")?;
    let root = tree.root_node();
    let mut output = Vec::new();
    let mut count = 0;
    encode_node(root, source, &mut output, &mut count, 0)?;
    let mut occurrences = Vec::new();
    if collect_symbols {
        collect_occurrences(root, source, &mut occurrences);
    }
    Ok((output, count, root.has_error(), occurrences))
}

fn collect_occurrences(
    root: tree_sitter::Node<'_>,
    source: &[u8],
    output: &mut Vec<ParsedOccurrence>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if matches!(
            kind,
            "identifier"
                | "type_identifier"
                | "field_identifier"
                | "property_identifier"
                | "package_identifier"
                | "shorthand_property_identifier"
        ) && let Ok(name) = node.utf8_text(source)
        {
            let is_definition = node.parent().is_some_and(|parent| {
                let declaration = matches!(
                    parent.kind(),
                    "function_item"
                        | "struct_item"
                        | "enum_item"
                        | "trait_item"
                        | "type_item"
                        | "const_item"
                        | "static_item"
                        | "function_declaration"
                        | "method_declaration"
                        | "class_declaration"
                        | "interface_declaration"
                        | "type_alias_declaration"
                        | "lexical_declaration"
                        | "variable_declarator"
                        | "type_spec"
                        | "var_spec"
                        | "const_spec"
                        | "short_var_declaration"
                );
                declaration
                    && parent
                        .child_by_field_name("name")
                        .is_some_and(|n| n.id() == node.id())
            }) || binding_pattern_contains(node);
            output.push(ParsedOccurrence {
                name: name.to_owned(),
                kind: kind.to_owned(),
                start: node.start_byte(),
                end: node.end_byte(),
                definition: is_definition,
            });
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
}

fn binding_pattern_contains(node: tree_sitter::Node<'_>) -> bool {
    let mut child = node;
    let mut parent = child.parent();
    while let Some(current) = parent {
        let field = match current.kind() {
            "let_declaration" | "parameter" | "parameter_declaration" => "pattern",
            "short_var_declaration" => "left",
            _ => "",
        };
        if !field.is_empty()
            && current.child_by_field_name(field).is_some_and(|pattern| {
                pattern.start_byte() <= node.start_byte() && pattern.end_byte() >= node.end_byte()
            })
        {
            return true;
        }
        child = current;
        parent = child.parent();
    }
    false
}

fn grammar_for(language: &str) -> Result<tree_sitter::Language> {
    Ok(match language {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        _ => bail!("unsupported language: {language}"),
    })
}

fn encode_node(
    node: tree_sitter::Node<'_>,
    source: &[u8],
    out: &mut Vec<u8>,
    count: &mut usize,
    depth: usize,
) -> Result<()> {
    if depth > MAX_AST_DEPTH {
        bail!("AST nesting limit exceeded");
    }
    if node.kind() == "line_comment" || node.kind() == "block_comment" || node.kind() == "comment" {
        return Ok(());
    }
    *count += 1;
    put_varint(out, u64::from(node.kind_id()));
    out.push(u8::from(node.is_named()));
    let mut children = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() != "line_comment"
            && child.kind() != "block_comment"
            && child.kind() != "comment"
        {
            children.push(child);
        }
    }
    put_varint(out, children.len() as u64);
    if children.is_empty() && node.child_count() == 0 {
        let value = node.utf8_text(source).unwrap_or("").as_bytes();
        put_bytes(out, value);
    } else if children.is_empty() {
        put_bytes(out, &[]);
    } else {
        for child in children {
            encode_node(child, source, out, count, depth + 1)?;
        }
    }
    Ok(())
}

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}
fn get_varint(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let (mut result, mut shift) = (0u64, 0u32);
    loop {
        let b = *bytes.get(*pos).context("truncated AST encoding")?;
        *pos += 1;
        result |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift > 63 {
            bail!("invalid varint");
        }
    }
}
fn get_bytes<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len = get_varint(bytes, pos)? as usize;
    let end = pos.checked_add(len).context("AST length overflow")?;
    let value = bytes.get(*pos..end).context("truncated AST field")?;
    *pos = end;
    Ok(value)
}
fn decode_node(
    bytes: &[u8],
    pos: &mut usize,
    depth: usize,
    grammar: &tree_sitter::Language,
) -> Result<String> {
    if depth > MAX_AST_DEPTH {
        bail!("AST nesting limit exceeded");
    }
    let kind_id = u16::try_from(get_varint(bytes, pos)?)?;
    let kind = grammar
        .node_kind_for_id(kind_id)
        .context("invalid syntax node kind id")?;
    let named = *bytes.get(*pos).context("truncated node flags")? != 0;
    *pos += 1;
    let child_count = get_varint(bytes, pos)? as usize;
    let label = if named {
        kind.to_string()
    } else {
        format!("'{kind}'")
    };
    if child_count == 0 {
        let value = String::from_utf8_lossy(get_bytes(bytes, pos)?);
        let escaped = value.escape_debug().to_string();
        Ok(format!("{label}({escaped})"))
    } else {
        let mut children = Vec::with_capacity(child_count.min(1024));
        for _ in 0..child_count {
            children.push(decode_node(bytes, pos, depth + 1, grammar)?);
        }
        Ok(format!("{label}({})", children.join(" ")))
    }
}
fn decode_ast(bytes: &[u8], language: &str) -> Result<String> {
    let mut pos = 0;
    let grammar = grammar_for(language)?;
    let tree = decode_node(bytes, &mut pos, 0, &grammar)?;
    if pos != bytes.len() {
        bail!("trailing AST bytes");
    }
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn indexing_is_idempotent_and_persists_across_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("main.rs");
        std::fs::write(&source, b"fn answer() { 42 }").unwrap();
        let db_path = temp.path().join("cqdb/codebase.cqdb");

        let db = Scdb::open(&root, &db_path).await.unwrap();
        assert!(db.index_path(&source).await.unwrap().unwrap().changed);
        assert!(!db.index_path(&source).await.unwrap().unwrap().changed);
        let before = db.find_symbols("answer", None, 10).await.unwrap();
        assert_eq!(before[0].start_byte, 3);
        std::fs::write(&source, b"// added comment\nfn answer() { 42 }").unwrap();
        let formatting_only = db.index_path(&source).await.unwrap().unwrap();
        assert!(
            !formatting_only.changed,
            "comments are excluded from structural identity"
        );
        let after = db.find_symbols("answer", None, 10).await.unwrap();
        assert_eq!(after[0].start_byte, 20);
        drop(db);

        let reopened = Scdb::open(&root, &db_path).await.unwrap();
        let ast = reopened.get_file("main.rs").await.unwrap().unwrap();
        assert!(ast.ast.contains("42"));
    }

    #[tokio::test]
    async fn rejects_nonempty_unversioned_database_without_mutating_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let db_path = temp.path().join("legacy.cqdb");
        let db = turso::Builder::new_local(db_path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch(
            "CREATE TABLE structures (hash BLOB PRIMARY KEY, language TEXT NOT NULL, payload BLOB NOT NULL, raw_size INTEGER NOT NULL, node_count INTEGER NOT NULL);
             INSERT INTO structures VALUES (zeroblob(32), 'rust', X'00', 1, 1);",
        )
        .await
        .unwrap();
        drop(conn);
        drop(db);

        let error = match Scdb::open(&root, &db_path).await {
            Ok(_) => panic!("opened unversioned database"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("unversioned data"));
        let db = turso::Builder::new_local(db_path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        let mut rows = conn
            .query("SELECT COUNT(*) FROM structures", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn migrates_legacy_occurrence_rows_to_compact_dictionary_tables() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let path = temp.path().join("legacy.cqdb");
        let db = turso::Builder::new_local(path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("CREATE TABLE metadata(key TEXT PRIMARY KEY,value TEXT NOT NULL);
          INSERT INTO metadata VALUES('format_version','fastcq-turso-v1');
          CREATE TABLE occurrences(path TEXT,name TEXT,node_kind TEXT,start_byte INTEGER,end_byte INTEGER,is_definition INTEGER,PRIMARY KEY(path,start_byte,end_byte));
          INSERT INTO occurrences VALUES('src/use.rs','answer','identifier',12,18,0);").await.unwrap();
        drop(conn);
        drop(db);

        let scdb = Scdb::open(&root, &path).await.unwrap();
        let refs = scdb.find_references("answer", None, 10).await.unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].path, "src/use.rs");
        assert_eq!(refs[0].node_kind, "identifier");
        let inner = scdb.0.lock().await;
        let mut columns = inner
            .conn
            .query("PRAGMA table_info(occurrences)", ())
            .await
            .unwrap();
        let mut has_path_id = false;
        while let Some(row) = columns.next().await.unwrap() {
            has_path_id |= row.get::<String>(1).unwrap() == "path_id";
        }
        assert!(has_path_id);
    }

    #[tokio::test]
    async fn rejects_libsql_format_without_rewriting_legacy_occurrences() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let path = temp.path().join("foreign.cqdb");
        let db = turso::Builder::new_local(path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("CREATE TABLE metadata(key TEXT PRIMARY KEY,value TEXT NOT NULL);
          INSERT INTO metadata VALUES('format_version','fastcq-ast-v2');
          CREATE TABLE occurrences(path TEXT,name TEXT,node_kind TEXT,start_byte INTEGER,end_byte INTEGER,is_definition INTEGER,PRIMARY KEY(path,start_byte,end_byte));
          INSERT INTO occurrences VALUES('src/use.rs','answer','identifier',12,18,0);").await.unwrap();
        drop(conn);
        drop(db);

        let error = match Scdb::open(&root, &path).await {
            Ok(_) => panic!("opened foreign database"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("incompatible"));
        let db = turso::Builder::new_local(path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        let mut columns = conn
            .query("PRAGMA table_info(occurrences)", ())
            .await
            .unwrap();
        let mut has_legacy_path = false;
        let mut has_compact_path_id = false;
        while let Some(row) = columns.next().await.unwrap() {
            let name: String = row.get(1).unwrap();
            has_legacy_path |= name == "path";
            has_compact_path_id |= name == "path_id";
        }
        assert!(has_legacy_path);
        assert!(!has_compact_path_id);
        let mut rows = conn
            .query("SELECT name FROM occurrences", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap(),
            "answer"
        );
    }

    #[tokio::test]
    async fn indexing_deduplicates_equal_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let one = root.join("one.rs");
        let two = root.join("two.rs");
        std::fs::write(&one, b"fn answer() { 42 }").unwrap();
        std::fs::write(&two, b"fn answer() { 42 }").unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();

        db.index_path(&one).await.unwrap();
        db.index_path(&two).await.unwrap();

        let mut rows =
            db.0.lock()
                .await
                .conn
                .query("SELECT COUNT(*) FROM structures", ())
                .await
                .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn symbol_index_refreshes_and_reports_bounded_syntactic_impact() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn answer() -> i32 { let token = 42; token }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/use.rs"),
            "fn caller() { crate::answer(); }\n",
        )
        .unwrap();
        std::fs::write(root.join("src/next.rs"), "fn later() { caller(); }\n").unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        db.index_all().await.unwrap();

        let definitions = db.find_symbols("answer", None, 100).await.unwrap();
        assert_eq!(definitions.len(), 1, "{definitions:?}");
        assert_eq!(definitions[0].path, "src/lib.rs");
        assert!(definitions[0].is_definition);
        assert_eq!(db.find_symbols("token", None, 100).await.unwrap().len(), 1);
        assert_eq!(
            db.find_references("token", None, 100).await.unwrap().len(),
            1
        );
        let references = db.find_references("answer", None, 100).await.unwrap();
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].path, "src/use.rs");
        let impact = db.impact_tree("answer", 2, 20).await.unwrap();
        assert_eq!(
            impact.provenance,
            "working-tree; syntactic-name approximation"
        );
        assert!(
            impact
                .edges
                .iter()
                .any(|edge| edge.from == "src/lib.rs" && edge.to == "src/use.rs")
        );
        assert!(
            impact
                .edges
                .iter()
                .any(|edge| edge.from == "src/use.rs" && edge.to == "src/next.rs")
        );

        std::fs::write(root.join("src/use.rs"), "fn unrelated() {}\n").unwrap();
        db.index_path(Path::new("src/use.rs")).await.unwrap();
        assert!(
            db.find_references("answer", None, 100)
                .await
                .unwrap()
                .is_empty()
        );
        std::fs::remove_file(root.join("src/next.rs")).unwrap();
        db.index_path(Path::new("src/next.rs")).await.unwrap();
        assert!(
            db.find_symbols("later", None, 100)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn empty_symbol_index_is_marked_once_for_idempotent_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("empty.rs"), "// no identifiers here\n").unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        assert!(
            db.index_path(Path::new("empty.rs"))
                .await
                .unwrap()
                .unwrap()
                .changed
        );
        assert!(
            !db.index_path(Path::new("empty.rs"))
                .await
                .unwrap()
                .unwrap()
                .changed
        );
        let inner = db.0.lock().await;
        let mut markers = inner
            .conn
            .query("SELECT COUNT(*) FROM indexed_symbol_files", ())
            .await
            .unwrap();
        assert_eq!(
            markers
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            1
        );
        let mut occurrences = inner
            .conn
            .query("SELECT COUNT(*) FROM occurrences", ())
            .await
            .unwrap();
        assert_eq!(
            occurrences
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn compact_preserves_current_ast_and_symbol_queries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("main.rs"),
            "fn main() { answer(); }\nfn answer() {}\n",
        )
        .unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        db.index_all().await.unwrap();
        let before_ast = db.get_file("main.rs").await.unwrap().unwrap();
        assert_eq!(db.find_symbols("answer", None, 10).await.unwrap().len(), 1);
        db.compact().await.unwrap();
        let after_ast = db.get_file("main.rs").await.unwrap().unwrap();
        assert_eq!(before_ast.hash, after_ast.hash);
        assert_eq!(db.find_symbols("answer", None, 10).await.unwrap().len(), 1);
        assert_eq!(
            db.find_references("answer", None, 10).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn verify_detects_corrupt_structural_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        db.index_path(Path::new("main.rs")).await.unwrap();
        let report = db.verify().await.unwrap();
        assert_eq!(report.structures, 1);
        assert_eq!(report.files, 1);
        assert_eq!(report.occurrences, 1);
        let (wrong_payload, _, _, _) = parse_and_encode("rust", b"fn other() {}\n", false).unwrap();
        let wrong_compressed = zstd::stream::encode_all(wrong_payload.as_slice(), 3).unwrap();
        let inner = db.0.lock().await;
        inner
            .conn
            .execute(
                "UPDATE structures SET payload=?1,raw_size=?2",
                (wrong_compressed, wrong_payload.len() as i64),
            )
            .await
            .unwrap();
        drop(inner);
        let error = db.verify().await.unwrap_err();
        assert!(format!("{error:#}").contains("structural hash mismatch"));
        let inner = db.0.lock().await;
        inner
            .conn
            .execute("UPDATE structures SET payload=X'00'", ())
            .await
            .unwrap();
        drop(inner);
        assert!(db.verify().await.is_err());
    }

    #[tokio::test]
    async fn verify_rejects_orphaned_commit_and_blob_references() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        {
            let inner = db.0.lock().await;
            inner.conn.execute("INSERT INTO commit_files(commit_oid,path,blob_oid,structure_hash) VALUES('missing-commit','ghost.rs',NULL,NULL)", ()).await.unwrap();
            inner.conn.execute("INSERT INTO blob_structures(blob_oid,language,structure_hash,raw_size,node_count) VALUES('missing-blob','rust',zeroblob(32),0,0)", ()).await.unwrap();
        }
        let error = db.verify().await.unwrap_err();
        assert!(format!("{error:#}").contains("commit_files=1"));
        assert!(format!("{error:#}").contains("blob_structures=1"));
    }

    #[tokio::test]
    async fn git_history_reconstructs_branch_merge_and_deletion_from_deltas() {
        use std::process::Command;

        fn git(root: &Path, args: &[&str]) -> String {
            let output = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.email", "test@example.invalid"]);
        git(&root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("main.rs"), "fn value() { 1 }\n").unwrap();
        std::fs::write(root.join("old.go"), "package old\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "root"]);
        let root_commit = git(&root, &["rev-parse", "HEAD"]);

        git(&root, &["branch", "feature"]);
        std::fs::write(root.join("main.rs"), "fn value() { 2 }\n").unwrap();
        git(&root, &["commit", "-am", "change main"]);
        let changed_commit = git(&root, &["rev-parse", "HEAD"]);

        git(&root, &["checkout", "feature"]);
        std::fs::write(root.join("feature.ts"), "export const feature = 3;\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "add feature"]);
        let feature_commit = git(&root, &["rev-parse", "HEAD"]);

        git(&root, &["checkout", "main"]);
        git(
            &root,
            &["merge", "--no-ff", "feature", "-m", "merge feature"],
        );
        let merge_commit = git(&root, &["rev-parse", "HEAD"]);
        std::fs::remove_file(root.join("old.go")).unwrap();
        git(&root, &["add", "-u"]);
        git(&root, &["commit", "-m", "delete file"]);
        let delete_commit = git(&root, &["rev-parse", "HEAD"]);

        let db = Scdb::open(&root, temp.path().join("index.cqdb"))
            .await
            .unwrap();
        let metrics = db.ingest_git_history().await.unwrap();
        assert!(metrics.contains("commits=5"), "{metrics}");
        assert!(
            db.get_commit_file(&root_commit, "main.rs")
                .await
                .unwrap()
                .unwrap()
                .ast
                .contains("1")
        );
        assert!(
            db.get_commit_file(&changed_commit, "main.rs")
                .await
                .unwrap()
                .unwrap()
                .ast
                .contains("2")
        );
        assert!(
            db.get_commit_file(&feature_commit, "feature.ts")
                .await
                .unwrap()
                .unwrap()
                .ast
                .contains("3")
        );
        assert!(
            db.get_commit_file(&root_commit, "feature.ts")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            db.get_commit_file(&merge_commit, "feature.ts")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            db.get_commit_file(&merge_commit, "old.go")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            db.get_commit_file(&delete_commit, "old.go")
                .await
                .unwrap()
                .is_none()
        );

        let mut rows =
            db.0.lock()
                .await
                .conn
                .query("SELECT COUNT(*) FROM commit_files", ())
                .await
                .unwrap();
        assert!(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap() < 10);
        assert!(db.ingest_git_history().await.unwrap().contains("commits=0"));
        let mut rows =
            db.0.lock()
                .await
                .conn
                .query("SELECT COUNT(*) FROM ingestion_runs", ())
                .await
                .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            1
        );
    }

    #[test]
    fn encoding_is_deterministic_and_round_trips() {
        let source = b"fn answer() -> i32 { 42 }";
        let (first, _, _, _) = parse_and_encode("rust", source, true).unwrap();
        let (second, _, _, _) = parse_and_encode("rust", source, true).unwrap();
        assert_eq!(first, second);
        assert!(decode_ast(&first, "rust").unwrap().contains("42"));
    }

    #[test]
    fn comments_do_not_change_structural_identity() {
        let (plain, _, _, _) = parse_and_encode("rust", b"fn answer() { 42 }", true).unwrap();
        let (commented, _, _, _) =
            parse_and_encode("rust", b"fn answer() { /* note */ 42 }", true).unwrap();
        assert_eq!(plain, commented);
    }

    #[test]
    fn literal_changes_change_the_encoded_tree() {
        let (left, _, _, _) = parse_and_encode("rust", b"fn answer() { 41 }", true).unwrap();
        let (right, _, _, _) = parse_and_encode("rust", b"fn answer() { 42 }", true).unwrap();
        assert_ne!(left, right);
    }

    #[test]
    fn decompressor_rejects_oversized_windows_and_declared_outputs() {
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
        encoder.window_log(27).unwrap();
        std::io::Write::write_all(&mut encoder, b"x").unwrap();
        let frame = encoder.finish().unwrap();
        assert!(decompress_ast(&frame, 1).is_err());
        let small = zstd::stream::encode_all(&b"x"[..], 3).unwrap();
        assert!(decompress_ast(&small, MAX_AST_BYTES as i64 + 1).is_err());
    }

    #[test]
    fn parser_rejects_ast_depth_beyond_limit() {
        let mut source = b"fn deep() {".to_vec();
        source.extend(std::iter::repeat_n(b'(', MAX_AST_DEPTH + 10));
        source.push(b'0');
        source.extend(std::iter::repeat_n(b')', MAX_AST_DEPTH + 10));
        source.extend_from_slice(b"}");
        assert!(parse_and_encode("rust", &source, true).is_err());
    }
}
