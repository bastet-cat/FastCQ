//! Bounded first-parent commit and file-history queries.

use crate::{
    application::{indexing::IndexingOptions, query::get_historical_ast_with_options},
    history_domain::CommitId,
    history_storage::{StoredCommitFileChange, TursoHistoryStore},
    snapshot_domain::RelativePath,
};
use anyhow::{Context, Result, bail};
use serde::Serialize;

const MAX_CHANGES: usize = 500;
const MAX_FILE_HISTORY_REVISIONS: usize = 512;
const MAX_FILE_HISTORY_DECODED_BYTES: usize = 128 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Serialize)]
pub struct CommitChangesResult {
    pub commit: String,
    pub reachable: bool,
    pub parent: Option<String>,
    pub total_changes: usize,
    pub changes: Vec<CommitFileChangeView>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitFileChangeView {
    pub path: String,
    pub action: &'static str,
    pub before_object_id: Option<String>,
    pub after_object_id: Option<String>,
    pub before_mode: Option<u32>,
    pub after_mode: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileHistoryResult {
    pub path: String,
    pub scanned_revisions: usize,
    pub older_revisions_omitted: u64,
    pub changes: Vec<FileHistoryEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileHistoryEntry {
    pub commit: String,
    pub parent: Option<String>,
    pub action: &'static str,
    pub before_object_id: Option<String>,
    pub after_object_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoricalEvidenceResult {
    pub kind: &'static str,
    pub commit: String,
    pub path: String,
    pub parser_identity: String,
    pub structural_hash: String,
    pub source_bytes: u64,
    pub node_count: u64,
    pub ast: serde_json::Value,
    pub truncated: bool,
}

pub async fn get_historical_evidence(
    store: &TursoHistoryStore,
    commit: &CommitId,
    path: &str,
    max_nodes: usize,
    options: IndexingOptions,
) -> Result<Option<HistoricalEvidenceResult>> {
    let Some(ast) =
        get_historical_ast_with_options(store, commit, path, max_nodes, options).await?
    else {
        return Ok(None);
    };
    Ok(Some(HistoricalEvidenceResult {
        kind: "historical_structural_ast",
        commit: ast.commit,
        path: ast.path,
        parser_identity: ast.parser_identity,
        structural_hash: ast.structural_hash,
        source_bytes: ast.source_bytes,
        node_count: ast.node_count,
        ast: ast.ast,
        truncated: ast.truncated,
    }))
}

/// Return file-level changes against the first parent. Merge behavior matches
/// the stored change pack and is explicitly identified in the response.
pub async fn get_commit_changes(
    store: &TursoHistoryStore,
    commit: &CommitId,
    requested_limit: usize,
) -> Result<Option<CommitChangesResult>> {
    let Some((reachable, stored)) = store
        .file_changes_for_commit(commit, 64 * 1024 * 1024)
        .await?
    else {
        return Ok(None);
    };
    let parent = store.first_parent(commit).await?;
    let limit = requested_limit.clamp(1, MAX_CHANGES);
    let total_changes = stored.len();
    let mut changes = Vec::with_capacity(total_changes.min(limit));
    for change in stored.into_iter().take(limit) {
        changes.push(enrich_change(store, parent.as_ref(), change).await?);
    }
    let mut result = CommitChangesResult {
        commit: commit.as_str().to_owned(),
        reachable,
        parent: parent.map(|value| value.as_str().to_owned()),
        total_changes,
        truncated: total_changes > limit,
        changes,
    };
    while serde_json::to_vec(&result)?.len() > MAX_RESPONSE_BYTES {
        if result.changes.pop().is_none() {
            bail!("commit-change metadata exceeds the 1 MiB response limit");
        }
        result.truncated = true;
    }
    Ok(Some(result))
}

/// Search recent reachable commits for one path while bounding both revisions
/// examined and total decompressed change-pack bytes.
pub async fn get_file_history(
    store: &TursoHistoryStore,
    path: &str,
    requested_revisions: usize,
) -> Result<FileHistoryResult> {
    RelativePath::parse(path.to_owned())?;
    let limit = requested_revisions.clamp(1, MAX_FILE_HISTORY_REVISIONS);
    let mut commits = store
        .recent_reachable_commits(limit.saturating_add(1))
        .await?;
    let total_reachable = store.counts().await?.1;
    let had_older_revisions = commits.len() > limit;
    commits.truncate(limit);
    let mut changes = Vec::new();
    let mut decoded_bytes = 0usize;
    let mut scanned_revisions = 0usize;
    let mut truncated = false;
    for commit in &commits {
        let remaining = MAX_FILE_HISTORY_DECODED_BYTES.saturating_sub(decoded_bytes);
        let (change, consumed) = match store.file_change_for_commit(commit, path, remaining).await {
            Ok(value) => value,
            Err(error) if error.to_string().contains("query budget") => {
                truncated = true;
                break;
            }
            Err(error) => return Err(error),
        };
        decoded_bytes = decoded_bytes.saturating_add(consumed);
        scanned_revisions += 1;
        if let Some(change) = change {
            let parent = store.first_parent(commit).await?;
            let before = match parent.as_ref() {
                Some(parent) => store.file_state(parent, path).await?,
                None => None,
            };
            changes.push(FileHistoryEntry {
                commit: commit.as_str().to_owned(),
                parent: parent.map(|value| value.as_str().to_owned()),
                action: change_action(&change, before.is_some()),
                before_object_id: before.map(|state| state.object_id),
                after_object_id: change.object_id,
            });
        }
    }
    let mut result = FileHistoryResult {
        path: path.to_owned(),
        scanned_revisions,
        older_revisions_omitted: total_reachable.saturating_sub(scanned_revisions as u64),
        changes,
        truncated: truncated || had_older_revisions,
    };
    while serde_json::to_vec(&result)?.len() > MAX_RESPONSE_BYTES {
        if result.changes.pop().is_none() {
            bail!("file-history metadata exceeds the 1 MiB response limit");
        }
        result.truncated = true;
    }
    Ok(result)
}

async fn enrich_change(
    store: &TursoHistoryStore,
    parent: Option<&CommitId>,
    change: StoredCommitFileChange,
) -> Result<CommitFileChangeView> {
    let before = match parent {
        Some(parent) => store
            .file_state(parent, &change.path)
            .await
            .with_context(|| format!("loading first-parent state for {}", change.path))?,
        None => None,
    };
    let action = change_action(&change, before.is_some());
    Ok(CommitFileChangeView {
        path: change.path,
        action,
        before_object_id: before.as_ref().map(|state| state.object_id.clone()),
        after_object_id: change.object_id,
        before_mode: before.map(|state| state.mode),
        after_mode: change.mode,
    })
}

fn change_action(change: &StoredCommitFileChange, had_before: bool) -> &'static str {
    if change.deleted {
        "deleted"
    } else if had_before {
        "modified"
    } else {
        "added"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::historical_indexing::index_git_history;
    use std::{fs, path::Path, process::Command};

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[tokio::test]
    async fn commit_changes_and_file_history_are_first_parent_and_provenance_pinned() {
        let root = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        git(
            root.path(),
            &["config", "user.email", "history@example.invalid"],
        );
        git(root.path(), &["config", "user.name", "History Test"]);
        fs::write(root.path().join("a.rs"), "fn first() {}\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-qm", "add file"]);
        let first = git(root.path(), &["rev-parse", "HEAD"]);
        fs::write(root.path().join("a.rs"), "fn second() {}\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-qm", "modify file"]);
        let second = git(root.path(), &["rev-parse", "HEAD"]);
        fs::remove_file(root.path().join("a.rs")).unwrap();
        git(root.path(), &["add", "-A"]);
        git(root.path(), &["commit", "-qm", "delete file"]);

        let store = TursoHistoryStore::open(db.path().join("history.cqdb").to_str().unwrap())
            .await
            .unwrap();
        index_git_history(root.path(), &store).await.unwrap();
        let latest = CommitId::parse(git(root.path(), &["rev-parse", "HEAD"])).unwrap();
        let changes = get_commit_changes(&store, &latest, 20)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(changes.changes.len(), 1);
        assert_eq!(changes.changes[0].path, "a.rs");
        assert_eq!(changes.changes[0].action, "deleted");

        let history = get_file_history(&store, "a.rs", 10).await.unwrap();
        assert_eq!(history.changes.len(), 3);
        assert_eq!(history.changes[0].action, "deleted");
        assert_eq!(history.changes[1].action, "modified");
        assert_eq!(history.changes[2].action, "added");
        assert!(history.changes.iter().any(|entry| entry.commit == second));
        assert!(history.changes.iter().any(|entry| entry.commit == first));
    }
}
