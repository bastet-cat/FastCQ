//! Adapter from a local Git repository to the history domain.
//!
//! The adapter reads refs and commit objects through gitoxide (`gix`) and does
//! not invoke the Git executable. Only commits reachable from refs are loaded;
//! parent order is retained exactly as encoded in each commit object.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};

use gix::bstr::ByteSlice;

use crate::history_domain::{Commit, CommitId, History, HistoryError, RefName, Reference};

/// Errors encountered while translating Git objects into the domain model.
#[derive(Debug)]
pub enum GitAdapterError {
    Git(String),
    Domain(HistoryError),
    InvalidUtf8Ref(Vec<u8>),
    InvalidUtf8Path(Vec<u8>),
}

impl std::fmt::Display for GitAdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Git(message) => write!(f, "gitoxide error: {message}"),
            Self::Domain(error) => write!(f, "history domain error: {error}"),
            Self::InvalidUtf8Ref(name) => {
                write!(f, "Git reference name is not valid UTF-8: {name:?}")
            }
            Self::InvalidUtf8Path(path) => {
                write!(f, "Git file path is not valid UTF-8: {path:?}")
            }
        }
    }
}

impl std::error::Error for GitAdapterError {}

impl From<HistoryError> for GitAdapterError {
    fn from(error: HistoryError) -> Self {
        Self::Domain(error)
    }
}

/// A path in a commit tree. `object_id` is the Git blob id (or submodule
/// commit id), and `mode` is the canonical octal mode as an integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileState {
    pub object_id: String,
    pub mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
}

/// A file-level change against the first parent. Root commits compare against
/// an empty tree. Merges deliberately use parent zero as a deterministic base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
    pub before: Option<FileState>,
    pub after: Option<FileState>,
}

/// Fully observed commit history, current refs, and their complete file states.
/// All maps cover commits reachable from the refs observed during this read.
#[derive(Debug, Clone)]
pub struct GitSnapshot {
    pub history: History,
    pub file_states: BTreeMap<CommitId, BTreeMap<String, FileState>>,
    pub changes: BTreeMap<CommitId, Vec<FileChange>>,
    pub reachable_commits: Vec<CommitId>,
}

/// Read all commit objects reachable from local refs in `repository_path`.
///
/// Symbolic refs are resolved by gitoxide. Annotated tags are peeled to their
/// target commit; refs that point to a non-commit object (for example a tree)
/// are excluded because the history domain models commit references only.
pub fn read_history(repository_path: impl AsRef<Path>) -> Result<History, GitAdapterError> {
    let repository = gix::open(repository_path.as_ref().to_path_buf()).map_err(git_error)?;
    read_history_from_repository(&repository)
}

/// Read a complete current snapshot directly from Git objects, without a
/// checkout. Each call observes refs afresh, so deleted/moved refs disappear
/// and reachability is recalculated. This is a replacement snapshot; preserving
/// commits that became unreachable across calls requires a persistent union.
pub fn read_snapshot(repository_path: impl AsRef<Path>) -> Result<GitSnapshot, GitAdapterError> {
    let repository = gix::open(repository_path.as_ref().to_path_buf()).map_err(git_error)?;
    let history = read_history_from_repository(&repository)?;
    let refs = history.refs().collect::<Vec<_>>();
    let reachable_commits =
        history.topological_order_from(refs.iter().map(|reference| reference.name()))?;

    let mut file_states = BTreeMap::new();
    for commit_id in &reachable_commits {
        let oid = commit_id
            .as_str()
            .parse::<gix::ObjectId>()
            .map_err(git_error)?;
        let commit = repository.find_commit(oid).map_err(git_error)?;
        let root_tree = commit.tree_id().map_err(git_error)?;
        file_states.insert(commit_id.clone(), read_tree_files(&repository, root_tree)?);
    }

    let mut changes = BTreeMap::new();
    for commit_id in &reachable_commits {
        let commit = history
            .commit(commit_id)
            .expect("reachable commits originate from this history");
        let before = commit
            .parents()
            .first()
            .and_then(|parent| file_states.get(parent));
        let after = file_states
            .get(commit_id)
            .expect("every reachable commit has a file state");
        changes.insert(commit_id.clone(), diff_file_states(before, after));
    }

    Ok(GitSnapshot {
        history,
        file_states,
        changes,
        reachable_commits,
    })
}

/// Explicit name for refreshing the observed current state. This performs a
/// fresh complete read rather than mutating/merging a previously stored state.
pub fn reconcile_snapshot(
    repository_path: impl AsRef<Path>,
) -> Result<GitSnapshot, GitAdapterError> {
    read_snapshot(repository_path)
}

/// Return the commit currently resolved by HEAD, if this repository has one.
pub fn head_revision(repository_path: impl AsRef<Path>) -> Result<Option<String>, GitAdapterError> {
    let repository = gix::open(repository_path.as_ref().to_path_buf()).map_err(git_error)?;
    let head = repository.head_id().map_err(git_error)?;
    Ok(Some(head.to_string()))
}

/// Read an object as a blob after checking its declared size against a caller
/// limit. This keeps large or hostile Git objects from reaching a parser.
pub fn read_blob(
    repository_path: impl AsRef<Path>,
    object_id: &str,
    maximum_bytes: u64,
) -> Result<Vec<u8>, GitAdapterError> {
    GitBlobReader::open(repository_path)?.read_blob(object_id, maximum_bytes)
}

pub struct GitBlobReader {
    repository: gix::Repository,
}

impl GitBlobReader {
    pub fn open(repository_path: impl AsRef<Path>) -> Result<Self, GitAdapterError> {
        Ok(Self {
            repository: gix::open(repository_path.as_ref().to_path_buf()).map_err(git_error)?,
        })
    }

    pub fn read_blob(
        &self,
        object_id: &str,
        maximum_bytes: u64,
    ) -> Result<Vec<u8>, GitAdapterError> {
        let oid = object_id.parse::<gix::ObjectId>().map_err(git_error)?;
        let header = self.repository.find_header(oid).map_err(git_error)?;
        if header.kind() != gix::object::Kind::Blob {
            return Err(GitAdapterError::Git(format!(
                "object {object_id} is not a blob"
            )));
        }
        if header.size() > maximum_bytes {
            return Err(GitAdapterError::Git(format!(
                "blob {object_id} exceeds the configured byte limit"
            )));
        }
        let blob = self.repository.find_blob(oid).map_err(git_error)?;
        Ok(blob.data.clone())
    }
}

/// Load or create the stable local identity stored inside Git's common dir.
/// The marker moves with the repository and is shared by linked worktrees.
pub fn repository_id(
    repository_path: impl AsRef<Path>,
) -> Result<crate::repository_domain::RepositoryId, GitAdapterError> {
    let repository = gix::open(repository_path.as_ref().to_path_buf()).map_err(git_error)?;
    let marker_dir = repository.common_dir().join("fastcq");
    fs::create_dir_all(&marker_dir).map_err(git_error)?;
    let marker = marker_dir.join("repository-id");
    if let Ok(mut file) = OpenOptions::new().read(true).open(&marker) {
        let mut value = String::new();
        file.read_to_string(&mut value).map_err(git_error)?;
        return crate::repository_domain::RepositoryId::new(value.trim().to_owned())
            .map_err(|error| GitAdapterError::Git(error.to_string()));
    }
    let id = crate::repository_domain::RepositoryId::generate_local();
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(mut file) => {
            writeln!(file, "{}", id.as_str()).map_err(git_error)?;
            file.sync_all().map_err(git_error)?;
            Ok(id)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut value = String::new();
            fs::File::open(marker)
                .and_then(|mut file| file.read_to_string(&mut value))
                .map_err(git_error)?;
            crate::repository_domain::RepositoryId::new(value.trim().to_owned())
                .map_err(|error| GitAdapterError::Git(error.to_string()))
        }
        Err(error) => Err(git_error(error)),
    }
}

fn read_history_from_repository(repository: &gix::Repository) -> Result<History, GitAdapterError> {
    let mut history = History::default();
    let mut pending = Vec::new();
    let mut references = Vec::new();

    let reference_platform = repository.references().map_err(git_error)?;
    let refs = reference_platform.all().map_err(git_error)?;
    for reference in refs {
        let mut reference = reference.map_err(git_error)?;
        let name_bytes = reference.name().as_bstr().as_bytes().to_vec();
        let name = match std::str::from_utf8(&name_bytes) {
            Ok(name) => name.to_owned(),
            Err(_) => return Err(GitAdapterError::InvalidUtf8Ref(name_bytes)),
        };
        let peeled_id = reference.peel_to_id().map_err(git_error)?;
        let object = peeled_id.object().map_err(git_error)?;
        let commit = match object.try_into_commit() {
            Ok(commit) => commit,
            // A ref may legally point at a blob or tree. Such refs do not
            // designate history and are intentionally outside this adapter.
            Err(_) => continue,
        };
        let target = CommitId::parse(commit.id().to_string())?;
        pending.push(target.clone());
        references.push(Reference::new(RefName::parse(name)?, target));
    }

    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let oid = id.as_str().parse::<gix::ObjectId>().map_err(git_error)?;
        let commit = repository.find_commit(oid).map_err(git_error)?;
        let parent_ids = commit
            .parent_ids()
            .map(|parent| CommitId::parse(parent.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        // Reverse the stack insertion so traversal visits first parent first;
        // the stored Vec remains in Git's original parent order.
        pending.extend(parent_ids.iter().rev().cloned());
        history.add_commit(Commit::new(id, parent_ids)?)?;
    }

    for reference in references {
        history.update_ref(reference)?;
    }
    Ok(history)
}

fn read_tree_files(
    repository: &gix::Repository,
    root_tree: gix::Id<'_>,
) -> Result<BTreeMap<String, FileState>, GitAdapterError> {
    let mut files = BTreeMap::new();
    let mut pending = vec![(gix::ObjectId::from(root_tree), Vec::<u8>::new())];
    while let Some((tree_id, prefix)) = pending.pop() {
        let tree = repository.find_tree(tree_id).map_err(git_error)?;
        for entry in tree.iter() {
            let entry = entry.map_err(git_error)?;
            let filename = entry.filename().as_bytes();
            let mut path = prefix.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(filename);
            if entry.mode().is_tree() {
                pending.push((entry.object_id(), path));
            } else {
                let display_path = match std::str::from_utf8(&path) {
                    Ok(path) => path.to_owned(),
                    Err(_) => return Err(GitAdapterError::InvalidUtf8Path(path)),
                };
                files.insert(
                    display_path,
                    FileState {
                        object_id: entry.object_id().to_string(),
                        mode: u32::from(entry.mode().normalized().value()),
                    },
                );
            }
        }
    }
    Ok(files)
}

fn diff_file_states(
    before: Option<&BTreeMap<String, FileState>>,
    after: &BTreeMap<String, FileState>,
) -> Vec<FileChange> {
    let empty = BTreeMap::new();
    let before = before.unwrap_or(&empty);
    let paths = before.keys().chain(after.keys()).collect::<BTreeSet<_>>();
    paths
        .into_iter()
        .filter_map(|path| {
            let old = before.get(path.as_str());
            let new = after.get(path.as_str());
            let kind = match (old, new) {
                (None, Some(_)) => FileChangeKind::Added,
                (Some(_), None) => FileChangeKind::Deleted,
                (Some(old), Some(new)) if old != new => FileChangeKind::Modified,
                _ => return None,
            };
            Some(FileChange {
                path: path.clone(),
                kind,
                before: old.cloned(),
                after: new.cloned(),
            })
        })
        .collect()
}

fn git_error(error: impl std::fmt::Display) -> GitAdapterError {
    GitAdapterError::Git(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::{path::Path, process::Command};

    use super::*;

    struct GitFixture {
        dir: tempfile::TempDir,
    }

    impl GitFixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            git(dir.path(), &["init", "--quiet"]);
            git(dir.path(), &["config", "user.name", "FastCQ Tests"]);
            git(
                dir.path(),
                &["config", "user.email", "fastcq@example.invalid"],
            );
            Self { dir }
        }

        fn commit(&self, file: &str, contents: &str, message: &str) -> String {
            let path = self.dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
            git(self.dir.path(), &["add", "-A"]);
            git(self.dir.path(), &["commit", "--quiet", "-m", message]);
            output(self.dir.path(), &["rev-parse", "HEAD"])
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    fn git(path: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .status()
            .expect("git must be installed for adapter fixture tests");
        assert!(status.success(), "git {args:?} failed");
    }

    fn output(path: &Path, args: &[&str]) -> String {
        let result = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .expect("git must be installed for adapter fixture tests");
        assert!(result.status.success(), "git {args:?} failed");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn repository_marker_survives_checkout_move() {
        let fixture = GitFixture::new();
        let first = repository_id(fixture.path()).unwrap();
        let moved = fixture.dir.path().with_extension("moved");
        std::fs::rename(fixture.path(), &moved).unwrap();
        let second = repository_id(&moved).unwrap();
        std::fs::rename(&moved, fixture.path()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn loads_full_reachable_history_and_preserves_refs() {
        let fixture = GitFixture::new();
        let first = fixture.commit("file", "one\n", "first");
        let second = fixture.commit("file", "two\n", "second");
        git(fixture.path(), &["branch", "stable", &first]);
        git(fixture.path(), &["tag", "v1", &first]);

        let history = read_history(fixture.path()).unwrap();
        let first_id = CommitId::parse(first.clone()).unwrap();
        let second_id = CommitId::parse(second.clone()).unwrap();
        assert_eq!(history.known_commit_count(), 2);
        assert_eq!(history.commit(&first_id).unwrap().parents(), &[]);
        assert_eq!(history.commit(&second_id).unwrap().parents(), &[first_id]);
        let refs = history
            .refs()
            .map(|reference| {
                (
                    reference.name().as_str().to_owned(),
                    reference.target().clone(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            refs["refs/heads/stable"],
            CommitId::parse(first.clone()).unwrap()
        );
        assert_eq!(refs["refs/tags/v1"], CommitId::parse(first).unwrap());
    }

    #[test]
    fn keeps_merge_parent_order_from_git_object() {
        let fixture = GitFixture::new();
        fixture.commit("base", "base\n", "base");
        let main_branch = output(fixture.path(), &["branch", "--show-current"]);
        git(fixture.path(), &["branch", "side"]);
        fixture.commit("main", "main\n", "main");
        git(fixture.path(), &["checkout", "--quiet", "side"]);
        fixture.commit("side", "side\n", "side");
        git(fixture.path(), &["checkout", "--quiet", &main_branch]);
        git(
            fixture.path(),
            &["merge", "--quiet", "--no-ff", "side", "-m", "merge"],
        );
        let merge = output(fixture.path(), &["rev-parse", "HEAD"]);
        let parents = output(
            fixture.path(),
            &["rev-list", "--parents", "-n", "1", "HEAD"],
        )
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect::<Vec<_>>();

        let history = read_history(fixture.path()).unwrap();
        let commit = history.commit(&CommitId::parse(merge).unwrap()).unwrap();
        assert_eq!(
            commit.parents(),
            parents
                .iter()
                .map(|id| CommitId::parse(id.clone()).unwrap())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn reads_complete_file_states_and_changes_from_bare_repository() {
        let fixture = GitFixture::new();
        std::fs::write(fixture.path().join("removed.txt"), "to be removed\n").unwrap();
        let first = fixture.commit("nested/file.rs", "fn before() {}\n", "first");
        // Make the target state contain a modification, a deletion and an addition.
        std::fs::write(fixture.path().join("nested/file.rs"), "fn after() {}\n").unwrap();
        git(fixture.path(), &["rm", "--quiet", "removed.txt"]);
        std::fs::write(fixture.path().join("added.txt"), "new\n").unwrap();
        git(fixture.path(), &["add", "-A"]);
        git(fixture.path(), &["commit", "--quiet", "-m", "changes"]);
        let latest = output(fixture.path(), &["rev-parse", "HEAD"]);

        let bare = tempfile::tempdir().unwrap();
        git(
            fixture.path(),
            &[
                "clone",
                "--quiet",
                "--bare",
                ".",
                bare.path().to_str().unwrap(),
            ],
        );
        assert!(!bare.path().join("nested/file.rs").exists());
        let snapshot = read_snapshot(bare.path()).unwrap();
        let first = CommitId::parse(first).unwrap();
        let latest = CommitId::parse(latest).unwrap();

        assert_eq!(snapshot.file_states[&first].len(), 2);
        assert_eq!(
            snapshot.file_states[&first]["nested/file.rs"].mode,
            0o100644
        );
        assert_eq!(snapshot.file_states[&latest].len(), 2);
        assert!(snapshot.file_states[&latest].contains_key("added.txt"));
        assert!(!snapshot.file_states[&latest].contains_key("removed.txt"));
        let changes = &snapshot.changes[&latest];
        assert!(changes.iter().any(|change| {
            change.path == "nested/file.rs" && change.kind == FileChangeKind::Modified
        }));
        assert!(
            changes.iter().any(
                |change| change.path == "removed.txt" && change.kind == FileChangeKind::Deleted
            )
        );
        assert!(
            changes
                .iter()
                .any(|change| change.path == "added.txt" && change.kind == FileChangeKind::Added)
        );
    }

    #[test]
    fn reconciliation_replaces_deleted_refs_and_is_idempotent() {
        let fixture = GitFixture::new();
        fixture.commit("main.txt", "main\n", "main root");
        let main_branch = output(fixture.path(), &["branch", "--show-current"]);
        git(
            fixture.path(),
            &["checkout", "--quiet", "--orphan", "disposable"],
        );
        git(fixture.path(), &["rm", "--quiet", "-rf", "."]);
        fixture.commit("orphan.txt", "orphan\n", "orphan root");
        git(fixture.path(), &["checkout", "--quiet", &main_branch]);

        let before = reconcile_snapshot(fixture.path()).unwrap();
        assert!(
            before
                .history
                .refs()
                .any(|reference| reference.name().as_str() == "refs/heads/disposable")
        );
        assert_eq!(before.reachable_commits.len(), 2);

        git(fixture.path(), &["branch", "--quiet", "-D", "disposable"]);
        let after = reconcile_snapshot(fixture.path()).unwrap();
        let repeated = reconcile_snapshot(fixture.path()).unwrap();
        assert_eq!(after.reachable_commits.len(), 1);
        assert_eq!(after.history.known_commit_count(), 1);
        assert!(
            !after
                .history
                .refs()
                .any(|reference| reference.name().as_str() == "refs/heads/disposable")
        );
        assert_eq!(after.reachable_commits, repeated.reachable_commits);
        assert_eq!(after.file_states, repeated.file_states);
        assert_eq!(after.changes, repeated.changes);
    }
}
