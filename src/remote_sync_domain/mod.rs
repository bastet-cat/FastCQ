//! Domain contract for synchronizing immutable structural objects and refs.
//!
//! This module models transfer integrity, reference compare-and-swap and the
//! journal needed to recover the two-step Git/structural push. It deliberately
//! contains no network transport, authentication, or remote server.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const SYNC_PROTOCOL_VERSION: u32 = 1;
pub const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId([u8; 32]);

impl ObjectId {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// An immutable storage object. Its identity covers the format and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralObject {
    id: ObjectId,
    format_id: String,
    payload: Vec<u8>,
}

impl StructuralObject {
    pub fn new(format_id: impl Into<String>, payload: Vec<u8>) -> Result<Self, SyncError> {
        let format_id = format_id.into();
        if format_id.is_empty() || format_id.contains('\0') {
            return Err(SyncError::InvalidFormatId);
        }
        if payload.len() > MAX_OBJECT_BYTES {
            return Err(SyncError::ObjectTooLarge {
                actual: payload.len(),
                maximum: MAX_OBJECT_BYTES,
            });
        }
        let id = object_id(&format_id, &payload);
        Ok(Self {
            id,
            format_id,
            payload,
        })
    }

    pub fn verify(&self) -> Result<(), SyncError> {
        if self.payload.len() > MAX_OBJECT_BYTES {
            return Err(SyncError::ObjectTooLarge {
                actual: self.payload.len(),
                maximum: MAX_OBJECT_BYTES,
            });
        }
        if object_id(&self.format_id, &self.payload) != self.id {
            return Err(SyncError::ObjectHashMismatch(self.id));
        }
        Ok(())
    }

    pub fn id(&self) -> ObjectId {
        self.id
    }

    pub fn format_id(&self) -> &str {
        &self.format_id
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
}

fn object_id(format_id: &str, payload: &[u8]) -> ObjectId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"fastcq.sync-object.v1\0");
    write_field(&mut hasher, format_id.as_bytes());
    write_field(&mut hasher, payload);
    ObjectId(*hasher.finalize().as_bytes())
}

fn write_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Portable inventory for fetching a repository's immutable objects and refs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncManifest {
    pub protocol_version: u32,
    pub repository_id: String,
    pub format_id: String,
    pub refs: BTreeMap<String, ObjectId>,
    pub objects: BTreeSet<ObjectId>,
}

impl SyncManifest {
    pub fn validate(&self) -> Result<(), SyncError> {
        if self.protocol_version != SYNC_PROTOCOL_VERSION {
            return Err(SyncError::ProtocolVersionMismatch {
                expected: SYNC_PROTOCOL_VERSION,
                actual: self.protocol_version,
            });
        }
        if self.repository_id.trim().is_empty()
            || self.format_id.is_empty()
            || self.format_id.contains('\0')
        {
            return Err(SyncError::InvalidManifest);
        }
        for (name, target) in &self.refs {
            if !valid_ref_name(name) {
                return Err(SyncError::InvalidRefName(name.clone()));
            }
            if !self.objects.contains(target) {
                return Err(SyncError::RefTargetMissing(*target));
            }
        }
        Ok(())
    }

    pub fn missing_objects(&self, local: &BTreeSet<ObjectId>) -> Vec<ObjectId> {
        self.objects.difference(local).copied().collect()
    }
}

fn valid_ref_name(name: &str) -> bool {
    name.starts_with("refs/")
        && !name.ends_with('/')
        && !name.contains("..")
        && !name
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
}

/// In-memory model of an object receiver; persistent adapters can implement
/// these same invariants in a transaction.
#[derive(Debug, Clone, Default)]
pub struct ObjectSet {
    objects: BTreeMap<ObjectId, StructuralObject>,
}

impl ObjectSet {
    /// Inserts a verified object. Returns `true` only when new bytes were added.
    pub fn put(
        &mut self,
        object: StructuralObject,
        expected_format: &str,
    ) -> Result<bool, SyncError> {
        object.verify()?;
        if object.format_id != expected_format {
            return Err(SyncError::FormatMismatch {
                expected: expected_format.into(),
                actual: object.format_id,
            });
        }
        if let Some(existing) = self.objects.get(&object.id) {
            if existing != &object {
                return Err(SyncError::ObjectHashMismatch(object.id));
            }
            return Ok(false);
        }
        self.objects.insert(object.id, object);
        Ok(true)
    }

    pub fn contains(&self, id: &ObjectId) -> bool {
        self.objects.contains_key(id)
    }

    pub fn ids(&self) -> BTreeSet<ObjectId> {
        self.objects.keys().copied().collect()
    }

    pub fn get(&self, id: &ObjectId) -> Option<&StructuralObject> {
        self.objects.get(id)
    }
}

/// Ref store with compare-and-swap semantics. A ref never points to an
/// unverified or missing structural object.
#[derive(Debug, Clone, Default)]
pub struct RefStore {
    refs: BTreeMap<String, ObjectId>,
}

impl RefStore {
    pub fn get(&self, name: &str) -> Option<ObjectId> {
        self.refs.get(name).copied()
    }

    pub fn compare_and_swap(
        &mut self,
        name: &str,
        expected: Option<ObjectId>,
        next: ObjectId,
        objects: &ObjectSet,
    ) -> Result<(), SyncError> {
        if !valid_ref_name(name) {
            return Err(SyncError::InvalidRefName(name.into()));
        }
        if !objects.contains(&next) {
            return Err(SyncError::RefTargetMissing(next));
        }
        let actual = self.get(name);
        if actual != expected {
            return Err(SyncError::RefConflict {
                name: name.into(),
                expected,
                actual,
            });
        }
        self.refs.insert(name.into(), next);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitPushState {
    NotAttempted,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuralPushState {
    Pending,
    Accepted,
    Failed(String),
}

/// Durable checkpoint for the non-atomic Git-first paired push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCheckpoint {
    pub operation_id: String,
    pub ref_name: String,
    pub expected_old: Option<ObjectId>,
    pub new_target: ObjectId,
    pub git_state: GitPushState,
    pub structural_state: StructuralPushState,
    /// Objects remain protected from garbage collection while transfer/retry
    /// is unresolved, including after a failure response.
    pub retained_objects: BTreeSet<ObjectId>,
}

impl SyncCheckpoint {
    pub fn new(
        operation_id: impl Into<String>,
        ref_name: impl Into<String>,
        expected_old: Option<ObjectId>,
        new_target: ObjectId,
        retained_objects: BTreeSet<ObjectId>,
    ) -> Result<Self, SyncError> {
        let checkpoint = Self {
            operation_id: operation_id.into(),
            ref_name: ref_name.into(),
            expected_old,
            new_target,
            git_state: GitPushState::NotAttempted,
            structural_state: StructuralPushState::Pending,
            retained_objects,
        };
        checkpoint.validate()?;
        Ok(checkpoint)
    }

    pub fn validate(&self) -> Result<(), SyncError> {
        if self.operation_id.trim().is_empty() || !valid_ref_name(&self.ref_name) {
            return Err(SyncError::InvalidCheckpoint);
        }
        if !self.retained_objects.contains(&self.new_target) {
            return Err(SyncError::RefTargetNotRetained(self.new_target));
        }
        Ok(())
    }

    pub fn mark_git_accepted(&mut self) {
        self.git_state = GitPushState::Accepted;
    }

    pub fn mark_git_rejected(&mut self) {
        self.git_state = GitPushState::Rejected;
    }

    pub fn mark_structural_failed(&mut self, reason: impl Into<String>) {
        self.structural_state = StructuralPushState::Failed(reason.into());
    }

    /// A retry reuses the same checkpoint and retained object set. The Git
    /// side is not repeated once it has accepted the ref update.
    pub fn retry_structural_push(&mut self) -> Result<(), SyncError> {
        if self.git_state != GitPushState::Accepted {
            return Err(SyncError::GitPushNotAccepted);
        }
        if matches!(self.structural_state, StructuralPushState::Accepted) {
            return Ok(());
        }
        self.structural_state = StructuralPushState::Pending;
        Ok(())
    }

    pub fn mark_structural_accepted(&mut self) -> Result<(), SyncError> {
        if self.git_state != GitPushState::Accepted {
            return Err(SyncError::GitPushNotAccepted);
        }
        self.structural_state = StructuralPushState::Accepted;
        Ok(())
    }

    pub fn can_collect(&self, object: &ObjectId) -> bool {
        !self.retained_objects.contains(object)
    }

    pub fn finish(&mut self) -> Result<(), SyncError> {
        if self.structural_state != StructuralPushState::Accepted {
            return Err(SyncError::SyncNotAccepted);
        }
        self.retained_objects.clear();
        Ok(())
    }
}

/// Idempotency journal keyed by the caller's stable operation ID. Replaying an
/// identical begin request returns the same checkpoint; reusing the ID for a
/// different ref update is rejected.
#[derive(Debug, Clone, Default)]
pub struct SyncJournal {
    checkpoints: BTreeMap<String, SyncCheckpoint>,
}

impl SyncJournal {
    pub fn begin(&mut self, candidate: SyncCheckpoint) -> Result<&mut SyncCheckpoint, SyncError> {
        candidate.validate()?;
        if let Some(existing) = self.checkpoints.get(&candidate.operation_id) {
            if existing.ref_name != candidate.ref_name
                || existing.expected_old != candidate.expected_old
                || existing.new_target != candidate.new_target
                || existing.retained_objects != candidate.retained_objects
            {
                return Err(SyncError::IdempotencyConflict(candidate.operation_id));
            }
        } else {
            self.checkpoints
                .insert(candidate.operation_id.clone(), candidate.clone());
        }
        Ok(self
            .checkpoints
            .get_mut(&candidate.operation_id)
            .expect("checkpoint inserted"))
    }

    pub fn get(&self, operation_id: &str) -> Option<&SyncCheckpoint> {
        self.checkpoints.get(operation_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    InvalidFormatId,
    InvalidManifest,
    InvalidRefName(String),
    ObjectTooLarge {
        actual: usize,
        maximum: usize,
    },
    ObjectHashMismatch(ObjectId),
    FormatMismatch {
        expected: String,
        actual: String,
    },
    ProtocolVersionMismatch {
        expected: u32,
        actual: u32,
    },
    RefTargetMissing(ObjectId),
    RefTargetNotRetained(ObjectId),
    RefConflict {
        name: String,
        expected: Option<ObjectId>,
        actual: Option<ObjectId>,
    },
    InvalidCheckpoint,
    IdempotencyConflict(String),
    GitPushNotAccepted,
    SyncNotAccepted,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormatId => f.write_str("invalid structural format identity"),
            Self::InvalidManifest => f.write_str("invalid structural sync manifest"),
            Self::InvalidRefName(name) => write!(f, "invalid structural ref name: {name}"),
            Self::ObjectTooLarge { actual, maximum } => {
                write!(f, "object is {actual} bytes, maximum is {maximum}")
            }
            Self::ObjectHashMismatch(id) => write!(f, "object failed hash verification: {id}"),
            Self::FormatMismatch { expected, actual } => {
                write!(f, "format mismatch: expected {expected}, got {actual}")
            }
            Self::ProtocolVersionMismatch { expected, actual } => write!(
                f,
                "protocol version mismatch: expected {expected}, got {actual}"
            ),
            Self::RefTargetMissing(id) => write!(f, "ref target object is missing: {id}"),
            Self::RefTargetNotRetained(id) => {
                write!(f, "checkpoint does not retain target object: {id}")
            }
            Self::RefConflict {
                name,
                expected,
                actual,
            } => write!(
                f,
                "ref {name} changed concurrently (expected {expected:?}, found {actual:?})"
            ),
            Self::InvalidCheckpoint => f.write_str("invalid paired-push checkpoint"),
            Self::IdempotencyConflict(operation) => write!(
                f,
                "operation ID was reused with different sync contents: {operation}"
            ),
            Self::GitPushNotAccepted => f.write_str("Git ref update has not been accepted"),
            Self::SyncNotAccepted => f.write_str("structural push has not been accepted"),
        }
    }
}

impl std::error::Error for SyncError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: &[u8]) -> StructuralObject {
        StructuralObject::new("format-v1", value.to_vec()).unwrap()
    }

    #[test]
    fn verified_objects_are_idempotently_transferred_and_tampering_is_rejected() {
        let mut objects = ObjectSet::default();
        let original = object(b"pack item");
        assert!(objects.put(original.clone(), "format-v1").unwrap());
        assert!(!objects.put(original.clone(), "format-v1").unwrap());
        assert!(matches!(
            objects.put(original.clone(), "format-v2"),
            Err(SyncError::FormatMismatch { .. })
        ));

        let mut tampered = original;
        tampered.payload[0] ^= 1;
        assert!(matches!(
            objects.put(tampered, "format-v1"),
            Err(SyncError::ObjectHashMismatch(_))
        ));
    }

    #[test]
    fn manifest_requires_all_ref_targets_and_exact_protocol_version() {
        let root = object(b"root");
        let manifest = SyncManifest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            repository_id: "repo-local-1".into(),
            format_id: "format-v1".into(),
            refs: BTreeMap::from([("refs/heads/main".into(), root.id())]),
            objects: BTreeSet::from([root.id()]),
        };
        assert!(manifest.validate().is_ok());
        let mut wrong_version = manifest.clone();
        wrong_version.protocol_version += 1;
        assert!(matches!(
            wrong_version.validate(),
            Err(SyncError::ProtocolVersionMismatch { .. })
        ));
        let mut missing = manifest;
        missing.objects.clear();
        assert!(matches!(
            missing.validate(),
            Err(SyncError::RefTargetMissing(_))
        ));
    }

    #[test]
    fn reference_updates_are_compare_and_swap_and_concurrent_writer_loses_cleanly() {
        let mut objects = ObjectSet::default();
        let first = object(b"first");
        let second = object(b"second");
        objects.put(first.clone(), "format-v1").unwrap();
        objects.put(second.clone(), "format-v1").unwrap();
        let mut refs = RefStore::default();
        refs.compare_and_swap("refs/heads/main", None, first.id(), &objects)
            .unwrap();
        refs.compare_and_swap("refs/heads/main", Some(first.id()), second.id(), &objects)
            .unwrap();
        assert!(matches!(
            refs.compare_and_swap("refs/heads/main", Some(first.id()), first.id(), &objects),
            Err(SyncError::RefConflict { .. })
        ));
        assert_eq!(refs.get("refs/heads/main"), Some(second.id()));
    }

    #[test]
    fn interrupted_git_first_push_is_retryable_and_retains_objects_until_completion() {
        let root = object(b"root");
        let mut checkpoint = SyncCheckpoint::new(
            "op-1",
            "refs/heads/main",
            None,
            root.id(),
            BTreeSet::from([root.id()]),
        )
        .unwrap();
        checkpoint.mark_git_accepted();
        checkpoint.mark_structural_failed("remote unavailable");
        assert!(!checkpoint.can_collect(&root.id()));
        checkpoint.retry_structural_push().unwrap();
        checkpoint.mark_structural_accepted().unwrap();
        checkpoint.finish().unwrap();
        assert!(checkpoint.can_collect(&root.id()));
        assert_eq!(checkpoint.git_state, GitPushState::Accepted);
    }

    #[test]
    fn retrying_same_operation_id_is_idempotent_but_conflicting_reuse_is_rejected() {
        let root = object(b"root");
        let retained = BTreeSet::from([root.id()]);
        let mut journal = SyncJournal::default();
        let first =
            SyncCheckpoint::new("op-1", "refs/heads/main", None, root.id(), retained.clone())
                .unwrap();
        journal.begin(first.clone()).unwrap().mark_git_accepted();
        let replay =
            SyncCheckpoint::new("op-1", "refs/heads/main", None, root.id(), retained.clone())
                .unwrap();
        assert_eq!(
            journal.begin(replay).unwrap().git_state,
            GitPushState::Accepted
        );
        let conflict = SyncCheckpoint::new(
            "op-1",
            "refs/heads/main",
            Some(root.id()),
            root.id(),
            retained,
        )
        .unwrap();
        assert!(matches!(
            journal.begin(conflict),
            Err(SyncError::IdempotencyConflict(_))
        ));
    }
}
