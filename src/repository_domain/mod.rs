//! Repository identity domain.
//!
//! A logical repository can exist before it has a Git remote. Checkouts and
//! remotes are aliases of that identity. This module contains no storage or Git
//! adapter code.

use std::{
    collections::BTreeMap,
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_LOCAL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepositoryId(String);

impl RepositoryId {
    pub fn new(value: impl Into<String>) -> Result<Self, IdentityError> {
        let value = value.into();
        if value.trim().is_empty() || value.trim() != value {
            return Err(IdentityError::InvalidRepositoryId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Creates an opaque ID for a repository initialized on this machine.
    /// Persist the returned value and reuse it when the checkout moves.
    ///
    /// This is a collision-resistant local identifier, not a cryptographic
    /// identity token. It deliberately does not derive identity from a path or
    /// remote URL, both of which can change or be shared by unrelated clones.
    pub fn generate_local() -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT_LOCAL_ID.fetch_add(1, Ordering::Relaxed);
        let id = format!(
            "local-{:x}-{:x}-{:x}",
            std::process::id(),
            timestamp,
            sequence
        );
        Self(id)
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckoutPath(String);

impl CheckoutPath {
    pub fn new(value: impl Into<String>) -> Result<Self, IdentityError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(IdentityError::InvalidCheckoutPath);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    path: CheckoutPath,
    branch: Option<String>,
    head: Option<String>,
    dirty: bool,
}

impl Worktree {
    pub fn new(path: CheckoutPath) -> Self {
        Self {
            path,
            branch: None,
            head: None,
            dirty: false,
        }
    }

    pub fn path(&self) -> &CheckoutPath {
        &self.path
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn observe_state(&mut self, branch: Option<String>, head: Option<String>, dirty: bool) {
        self.branch = branch;
        self.head = head;
        self.dirty = dirty;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteAlias {
    canonical: String,
    provider: String,
    owner: Option<String>,
    repository: String,
}

impl RemoteAlias {
    /// Normalize common HTTPS, SSH, git:// and scp-style Git URLs.
    /// Credentials, query strings, fragments, ports, and a trailing `.git` do
    /// not form part of the logical provider/owner/repository alias.
    pub fn parse(remote: &str) -> Result<Self, IdentityError> {
        let input = remote.trim();
        if input.is_empty() {
            return Err(IdentityError::InvalidRemote);
        }

        let (authority, path) = split_remote(input)?;
        let host = authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if host.is_empty() {
            return Err(IdentityError::InvalidRemote);
        }

        let path = path.split(['?', '#']).next().unwrap_or(path);
        let mut segments = path
            .trim_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if let Some(repository) = segments.last_mut()
            && repository.ends_with(".git")
        {
            repository.truncate(repository.len() - 4);
        }
        let repository = segments
            .pop()
            .filter(|segment| !segment.is_empty())
            .ok_or(IdentityError::InvalidRemote)?;
        let owner = (!segments.is_empty()).then(|| segments.join("/"));
        let path = owner
            .as_ref()
            .map(|owner| format!("{owner}/{repository}"))
            .unwrap_or_else(|| repository.clone());
        let canonical = format!("{host}/{path}");

        Ok(Self {
            canonical,
            provider: host,
            owner,
            repository,
        })
    }

    pub fn canonical(&self) -> &str {
        &self.canonical
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }
}

fn split_remote(remote: &str) -> Result<(&str, &str), IdentityError> {
    if let Some((scheme, remainder)) = remote.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "http" | "ssh" | "git"
        ) {
            return Err(IdentityError::InvalidRemote);
        }
        let (authority, path) = remainder
            .split_once('/')
            .ok_or(IdentityError::InvalidRemote)?;
        if authority.is_empty() {
            return Err(IdentityError::InvalidRemote);
        }
        return Ok((authority, path));
    }

    if let Some((authority, path)) = remote.split_once(':')
        && (authority.contains('@') || authority.contains('.'))
    {
        return Ok((authority, path));
    }
    Err(IdentityError::InvalidRemote)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIdentity {
    id: RepositoryId,
    worktrees: BTreeMap<CheckoutPath, Worktree>,
    remotes: BTreeMap<String, RemoteAlias>,
}

/// Evidence supplied by an outer adapter when reconnecting a moved checkout.
/// The remote URL is intentionally not an evidence source: forks, clones, and
/// separate local repositories can share the same remote alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconnectionEvidence {
    PersistedIdentityMarker(RepositoryId),
    ExplicitIdentitySelection(RepositoryId),
}

impl ReconnectionEvidence {
    pub fn persisted_marker(id: RepositoryId) -> Self {
        Self::PersistedIdentityMarker(id)
    }

    pub fn explicit_selection(id: RepositoryId) -> Self {
        Self::ExplicitIdentitySelection(id)
    }

    fn repository_id(&self) -> &RepositoryId {
        match self {
            Self::PersistedIdentityMarker(id) | Self::ExplicitIdentitySelection(id) => id,
        }
    }
}

impl RepositoryIdentity {
    pub fn new(id: RepositoryId) -> Self {
        Self {
            id,
            worktrees: BTreeMap::new(),
            remotes: BTreeMap::new(),
        }
    }

    /// Starts a local repository identity before any provider remote exists.
    /// The caller must persist `id()` and associate it with the checkout.
    pub fn new_local() -> Self {
        Self::new(RepositoryId::generate_local())
    }

    pub fn id(&self) -> &RepositoryId {
        &self.id
    }

    pub fn register_worktree(&mut self, worktree: Worktree) {
        self.worktrees.insert(worktree.path.clone(), worktree);
    }

    /// Reconnects a checkout after its path changed while retaining the same
    /// logical repository ID. A path can be removed from the aggregate only
    /// when the caller explicitly identifies its previous registration.
    /// Identity discovery belongs to the adapter: read a persisted marker or
    /// require explicit repository selection, then load this aggregate. Never
    /// infer a reconnect solely because a remote URL matches.
    pub fn reconnect_worktree(
        &mut self,
        previous_path: Option<&CheckoutPath>,
        worktree: Worktree,
        evidence: &ReconnectionEvidence,
    ) -> Result<(), IdentityError> {
        if evidence.repository_id() != &self.id {
            return Err(IdentityError::ReconnectionIdentityMismatch);
        }
        if let Some(previous_path) = previous_path
            && previous_path != worktree.path()
        {
            self.worktrees.remove(previous_path);
        }
        self.register_worktree(worktree);
        Ok(())
    }

    pub fn worktrees(&self) -> impl Iterator<Item = &Worktree> {
        self.worktrees.values()
    }

    pub fn associate_remote(&mut self, url: &str) -> Result<&RemoteAlias, IdentityError> {
        let alias = RemoteAlias::parse(url)?;
        Ok(self.remotes.entry(alias.canonical.clone()).or_insert(alias))
    }

    pub fn remotes(&self) -> impl Iterator<Item = &RemoteAlias> {
        self.remotes.values()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityError {
    InvalidRepositoryId,
    InvalidCheckoutPath,
    InvalidRemote,
    ReconnectionIdentityMismatch,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRepositoryId => {
                formatter.write_str("repository ID must be non-empty and trimmed")
            }
            Self::InvalidCheckoutPath => formatter.write_str("checkout path must not be empty"),
            Self::InvalidRemote => {
                formatter.write_str("remote must identify a supported Git host and repository path")
            }
            Self::ReconnectionIdentityMismatch => {
                formatter.write_str("reconnection evidence identifies a different repository")
            }
        }
    }
}

impl std::error::Error for IdentityError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_repository_has_identity_before_remote_exists() {
        let id = RepositoryId::new("repo-1").unwrap();
        let mut repository = RepositoryIdentity::new(id.clone());
        repository.register_worktree(Worktree::new(CheckoutPath::new("/work/api").unwrap()));
        assert_eq!(repository.id(), &id);
        assert_eq!(repository.remotes().count(), 0);
    }

    #[test]
    fn newly_created_local_repositories_receive_distinct_stable_ids() {
        let first = RepositoryIdentity::new_local();
        let second = RepositoryIdentity::new_local();
        assert!(first.id().as_str().starts_with("local-"));
        assert_ne!(first.id(), second.id());
        // Persistence/reopening reuses this ID; creation is not rerun.
        let reopened = RepositoryIdentity::new(first.id().clone());
        assert_eq!(reopened.id(), first.id());
    }

    #[test]
    fn moved_checkout_reconnects_by_marker_or_explicit_selection() {
        let id = RepositoryId::new("local-repository-42").unwrap();
        let previous = CheckoutPath::new("/old/location/api").unwrap();
        let moved = CheckoutPath::new("/new/location/api").unwrap();
        let mut repository = RepositoryIdentity::new(id.clone());
        repository.register_worktree(Worktree::new(previous.clone()));

        repository
            .reconnect_worktree(
                Some(&previous),
                Worktree::new(moved.clone()),
                &ReconnectionEvidence::persisted_marker(id.clone()),
            )
            .unwrap();

        let worktrees = repository.worktrees().collect::<Vec<_>>();
        assert_eq!(worktrees.len(), 1);
        assert_eq!(worktrees[0].path(), &moved);
        assert_eq!(repository.id(), &id);
    }

    #[test]
    fn remote_alias_alone_cannot_reconnect_another_repository() {
        let mut repository = RepositoryIdentity::new(RepositoryId::new("repo-a").unwrap());
        repository
            .associate_remote("https://github.com/acme/api.git")
            .unwrap();
        let evidence =
            ReconnectionEvidence::explicit_selection(RepositoryId::new("repo-b").unwrap());
        let result = repository.reconnect_worktree(
            None,
            Worktree::new(CheckoutPath::new("/clone/api").unwrap()),
            &evidence,
        );
        assert_eq!(result, Err(IdentityError::ReconnectionIdentityMismatch));
        assert_eq!(repository.worktrees().count(), 0);
    }

    #[test]
    fn adding_a_remote_preserves_local_identity_and_deduplicates_transport_aliases() {
        let id = RepositoryId::new("repo-1").unwrap();
        let mut repository = RepositoryIdentity::new(id.clone());
        repository
            .associate_remote("git@github.com:acme/api.git")
            .unwrap();
        repository
            .associate_remote("https://github.com/acme/api")
            .unwrap();
        assert_eq!(repository.id(), &id);
        assert_eq!(repository.remotes().count(), 1);
    }

    #[test]
    fn separate_worktrees_keep_distinct_states() {
        let mut first = Worktree::new(CheckoutPath::new("/work/api").unwrap());
        first.observe_state(Some("main".into()), Some("abc".into()), false);
        let mut second = Worktree::new(CheckoutPath::new("/work/api-feature").unwrap());
        second.observe_state(Some("feature".into()), Some("def".into()), true);
        let mut repository = RepositoryIdentity::new(RepositoryId::new("repo-1").unwrap());
        repository.register_worktree(first);
        repository.register_worktree(second);
        assert_eq!(repository.worktrees().count(), 2);
        assert!(repository.worktrees().any(|worktree| worktree.is_dirty()));
    }

    #[test]
    fn matching_remotes_do_not_merge_repository_ids() {
        let mut left = RepositoryIdentity::new(RepositoryId::new("repo-a").unwrap());
        let mut right = RepositoryIdentity::new(RepositoryId::new("repo-b").unwrap());
        left.associate_remote("https://github.com/acme/api.git")
            .unwrap();
        right
            .associate_remote("git@github.com:acme/api.git")
            .unwrap();
        assert_ne!(left.id(), right.id());
    }

    #[test]
    fn rejects_invalid_identity_and_remote_inputs() {
        assert!(RepositoryId::new(" ").is_err());
        assert!(CheckoutPath::new("").is_err());
        assert!(RemoteAlias::parse("/owner/repo").is_err());
    }
}
