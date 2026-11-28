//! Domain model for immutable Git history and reference reachability.
//!
//! This module has no storage or Git transport dependency. Adapters translate
//! Git objects into these value types. The domain preserves parent order and
//! distinguishes known commits from commits reachable through selected refs.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitId(String);

impl CommitId {
    pub fn parse(value: impl Into<String>) -> Result<Self, HistoryError> {
        let value = value.into();
        let valid_length = matches!(value.len(), 40 | 64);
        if !valid_length || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(HistoryError::InvalidCommitId(value));
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RefName(String);

impl RefName {
    pub fn parse(value: impl Into<String>) -> Result<Self, HistoryError> {
        let value = value.into();
        if !value.starts_with("refs/") || value.ends_with('/') || value.contains("..") {
            return Err(HistoryError::InvalidRefName(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Commit metadata retained by the history domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    id: CommitId,
    /// Parent order is Git's declared order. Parent zero is not inferred here.
    parents: Vec<CommitId>,
}

impl Commit {
    pub fn new(id: CommitId, parents: Vec<CommitId>) -> Result<Self, HistoryError> {
        if parents.iter().any(|parent| parent == &id) {
            return Err(HistoryError::SelfParent(id));
        }
        let unique = parents.iter().collect::<BTreeSet<_>>();
        if unique.len() != parents.len() {
            return Err(HistoryError::DuplicateParent(id));
        }
        Ok(Self { id, parents })
    }

    pub fn id(&self) -> &CommitId {
        &self.id
    }
    pub fn parents(&self) -> &[CommitId] {
        &self.parents
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    name: RefName,
    target: CommitId,
}

impl Reference {
    pub fn new(name: RefName, target: CommitId) -> Self {
        Self { name, target }
    }
    pub fn name(&self) -> &RefName {
        &self.name
    }
    pub fn target(&self) -> &CommitId {
        &self.target
    }
}

/// A repository history snapshot keeps known objects and current ref reachability separate.
#[derive(Debug, Clone, Default)]
pub struct History {
    commits: BTreeMap<CommitId, Commit>,
    refs: BTreeMap<RefName, CommitId>,
}

impl History {
    pub fn add_commit(&mut self, commit: Commit) -> Result<(), HistoryError> {
        if let Some(existing) = self.commits.get(commit.id()) {
            if existing != &commit {
                return Err(HistoryError::ConflictingCommit(commit.id().clone()));
            }
            return Ok(());
        }
        self.commits.insert(commit.id.clone(), commit);
        Ok(())
    }

    pub fn update_ref(&mut self, reference: Reference) -> Result<(), HistoryError> {
        if !self.commits.contains_key(&reference.target) {
            return Err(HistoryError::UnknownCommit(reference.target));
        }
        self.refs.insert(reference.name, reference.target);
        Ok(())
    }

    pub fn remove_ref(&mut self, name: &RefName) -> Option<CommitId> {
        self.refs.remove(name)
    }
    pub fn commit(&self, id: &CommitId) -> Option<&Commit> {
        self.commits.get(id)
    }
    pub fn commits(&self) -> impl Iterator<Item = &Commit> {
        self.commits.values()
    }
    pub fn known_commit_count(&self) -> usize {
        self.commits.len()
    }

    pub fn reachable_from<'a>(
        &'a self,
        refs: impl IntoIterator<Item = &'a RefName>,
    ) -> Result<Vec<CommitId>, HistoryError> {
        let mut pending = VecDeque::new();
        for name in refs {
            let target = self
                .refs
                .get(name)
                .ok_or_else(|| HistoryError::UnknownRef(name.clone()))?;
            pending.push_back(target.clone());
        }

        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        while let Some(id) = pending.pop_front() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let commit = self
                .commits
                .get(&id)
                .ok_or_else(|| HistoryError::UnknownCommit(id.clone()))?;
            order.push(id);
            for parent in commit.parents.iter() {
                if !self.commits.contains_key(parent) {
                    return Err(HistoryError::UnknownCommit(parent.clone()));
                }
                pending.push_back(parent.clone());
            }
        }
        self.ensure_acyclic(&visited)?;
        Ok(order)
    }

    /// Return a deterministic parent-before-child order for the commits
    /// reachable from selected refs. Merge parents are all emitted first.
    pub fn topological_order_from<'a>(
        &'a self,
        refs: impl IntoIterator<Item = &'a RefName>,
    ) -> Result<Vec<CommitId>, HistoryError> {
        let reachable = self
            .reachable_from(refs)?
            .into_iter()
            .collect::<BTreeSet<_>>();
        let mut remaining_parents = BTreeMap::<CommitId, usize>::new();
        let mut children = BTreeMap::<CommitId, BTreeSet<CommitId>>::new();
        for id in &reachable {
            let commit = self
                .commits
                .get(id)
                .ok_or_else(|| HistoryError::UnknownCommit(id.clone()))?;
            let parents = commit
                .parents
                .iter()
                .filter(|parent| reachable.contains(*parent))
                .cloned()
                .collect::<Vec<_>>();
            remaining_parents.insert(id.clone(), parents.len());
            for parent in parents {
                children.entry(parent).or_default().insert(id.clone());
            }
        }
        let mut ready = remaining_parents
            .iter()
            .filter_map(|(id, count)| (*count == 0).then_some(id.clone()))
            .collect::<BTreeSet<_>>();
        let mut ordered = Vec::with_capacity(reachable.len());
        while let Some(id) = ready.pop_first() {
            ordered.push(id.clone());
            if let Some(descendants) = children.get(&id) {
                for child in descendants {
                    let Some(count) = remaining_parents.get_mut(child) else {
                        return Err(HistoryError::UnknownCommit(child.clone()));
                    };
                    *count -= 1;
                    if *count == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
        if ordered.len() != reachable.len() {
            let cycle = remaining_parents
                .into_iter()
                .find_map(|(id, count)| (count > 0).then_some(id))
                .expect("incomplete topological order has a blocked commit");
            return Err(HistoryError::Cycle(cycle));
        }
        Ok(ordered)
    }

    fn ensure_acyclic(&self, reachable: &BTreeSet<CommitId>) -> Result<(), HistoryError> {
        let mut complete = BTreeSet::new();
        let mut active = BTreeSet::new();
        for id in reachable {
            if complete.contains(id) {
                continue;
            }
            let mut pending = vec![(id.clone(), false)];
            while let Some((current, exiting)) = pending.pop() {
                if exiting {
                    active.remove(&current);
                    complete.insert(current);
                    continue;
                }
                if complete.contains(&current) {
                    continue;
                }
                if !active.insert(current.clone()) {
                    return Err(HistoryError::Cycle(current));
                }
                pending.push((current.clone(), true));
                let commit = self
                    .commits
                    .get(&current)
                    .ok_or_else(|| HistoryError::UnknownCommit(current.clone()))?;
                for parent in commit
                    .parents
                    .iter()
                    .rev()
                    .filter(|parent| reachable.contains(*parent))
                {
                    pending.push((parent.clone(), false));
                }
            }
        }
        Ok(())
    }

    pub fn refs(&self) -> impl Iterator<Item = Reference> + '_ {
        self.refs
            .iter()
            .map(|(name, target)| Reference::new(name.clone(), target.clone()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    InvalidCommitId(String),
    InvalidRefName(String),
    SelfParent(CommitId),
    DuplicateParent(CommitId),
    ConflictingCommit(CommitId),
    UnknownCommit(CommitId),
    UnknownRef(RefName),
    Cycle(CommitId),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCommitId(value) => write!(f, "invalid Git commit ID: {value}"),
            Self::InvalidRefName(value) => write!(f, "invalid Git reference name: {value}"),
            Self::SelfParent(id) => write!(f, "commit {id} cannot be its own parent"),
            Self::DuplicateParent(id) => write!(f, "commit {id} has duplicate parents"),
            Self::ConflictingCommit(id) => {
                write!(f, "commit {id} was added with conflicting parents")
            }
            Self::UnknownCommit(id) => write!(f, "unknown commit {id}"),
            Self::UnknownRef(name) => write!(f, "unknown reference {}", name.as_str()),
            Self::Cycle(id) => write!(f, "commit graph contains a cycle through {id}"),
        }
    }
}
impl std::error::Error for HistoryError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: char) -> CommitId {
        CommitId::parse(n.to_string().repeat(40)).unwrap()
    }
    fn commit(n: char, parents: &[char]) -> Commit {
        Commit::new(id(n), parents.iter().map(|p| id(*p)).collect()).unwrap()
    }

    #[test]
    fn traverses_merge_history_and_preserves_parent_order() {
        let mut history = History::default();
        history.add_commit(commit('a', &[])).unwrap();
        history.add_commit(commit('b', &['a'])).unwrap();
        history.add_commit(commit('c', &['a'])).unwrap();
        history.add_commit(commit('d', &['b', 'c'])).unwrap();
        let head = RefName::parse("refs/heads/main").unwrap();
        history
            .update_ref(Reference::new(head.clone(), id('d')))
            .unwrap();
        let reachable = history.reachable_from([&head]).unwrap();
        assert_eq!(
            reachable.into_iter().collect::<BTreeSet<_>>(),
            [id('a'), id('b'), id('c'), id('d')].into()
        );
        assert_eq!(
            history.commit(&id('d')).unwrap().parents(),
            &[id('b'), id('c')]
        );
    }

    #[test]
    fn topological_order_places_every_parent_before_its_merge_child() {
        let mut history = History::default();
        for commit in [
            commit('a', &[]),
            commit('b', &['a']),
            commit('c', &['a']),
            commit('d', &['b', 'c']),
        ] {
            history.add_commit(commit).unwrap();
        }
        let reference = RefName::parse("refs/heads/main").unwrap();
        history
            .update_ref(Reference::new(reference.clone(), id('d')))
            .unwrap();
        let ordered = history.topological_order_from([&reference]).unwrap();
        let position = ordered
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), index))
            .collect::<BTreeMap<_, _>>();
        for child in ['b', 'c'] {
            assert!(position[&id('a')] < position[&id(child)]);
            assert!(position[&id(child)] < position[&id('d')]);
        }
    }

    #[test]
    fn known_objects_are_separate_from_current_ref_reachability() {
        let mut history = History::default();
        history.add_commit(commit('a', &[])).unwrap();
        history.add_commit(commit('b', &['a'])).unwrap();
        history.add_commit(commit('c', &[])).unwrap();
        let main = RefName::parse("refs/heads/main").unwrap();
        history
            .update_ref(Reference::new(main.clone(), id('b')))
            .unwrap();
        assert_eq!(history.known_commit_count(), 3);
        assert_eq!(history.reachable_from([&main]).unwrap().len(), 2);
        history.remove_ref(&main);
        assert_eq!(history.known_commit_count(), 3);
    }

    #[test]
    fn reachability_validation_handles_deep_history_without_recursion() {
        let mut history = History::default();
        let ids = (0..20_000)
            .map(|index| CommitId::parse(format!("{index:040x}")).unwrap())
            .collect::<Vec<_>>();
        for (index, id) in ids.iter().enumerate() {
            let parents = index
                .checked_sub(1)
                .map(|parent| vec![ids[parent].clone()])
                .unwrap_or_default();
            history
                .add_commit(Commit::new(id.clone(), parents).unwrap())
                .unwrap();
        }
        let head = RefName::parse("refs/heads/main").unwrap();
        history
            .update_ref(Reference::new(head.clone(), ids.last().unwrap().clone()))
            .unwrap();
        assert_eq!(history.reachable_from([&head]).unwrap().len(), ids.len());
    }

    #[test]
    fn rejects_missing_parents_and_duplicate_parents() {
        let mut history = History::default();
        history.add_commit(commit('a', &['b'])).unwrap();
        let head = RefName::parse("refs/heads/main").unwrap();
        history
            .update_ref(Reference::new(head.clone(), id('a')))
            .unwrap();
        assert_eq!(
            history.reachable_from([&head]),
            Err(HistoryError::UnknownCommit(id('b')))
        );
        assert_eq!(
            Commit::new(id('c'), vec![id('b'), id('b')]),
            Err(HistoryError::DuplicateParent(id('c')))
        );
    }
}
