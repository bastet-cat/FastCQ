//! Filesystem transport adapter for the structural sync protocol.
//!
//! This adapter is useful for local replication, backups, and end-to-end
//! protocol tests. It is not a network server and provides no authentication.

use crate::remote_sync_domain::{
    MAX_OBJECT_BYTES, ObjectId, ObjectSet, StructuralObject, SyncError, SyncManifest,
};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const OBJECT_MAGIC: &[u8; 8] = b"FCQOBJ1\0";

#[derive(Clone, Debug)]
pub struct DirectoryRemote {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushReport {
    pub transferred_objects: usize,
    pub transferred_bytes: u64,
    pub ref_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    protocol_version: u32,
    repository_id: String,
    format_id: String,
    refs: BTreeMap<String, String>,
    objects: BTreeSet<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct JournalFile {
    operation_id: String,
    manifest_hash: String,
    expected_refs: BTreeMap<String, Option<String>>,
    state: String,
    transferred_objects: usize,
}

impl DirectoryRemote {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("journal"))?;
        fs::create_dir_all(root.join("tmp"))?;
        Ok(Self { root })
    }

    /// Copy the immutable objects and atomically publish the manifest.
    ///
    /// `expected_refs` contains the compare-and-swap precondition for every
    /// ref this operation changes. Manifest publication happens only after all
    /// declared objects have been verified and persisted.
    pub fn push(
        &self,
        operation_id: &str,
        manifest: &SyncManifest,
        source: &ObjectSet,
        expected_refs: &BTreeMap<String, Option<ObjectId>>,
    ) -> Result<PushReport> {
        manifest.validate()?;
        if operation_id.is_empty() || operation_id.len() > 256 || operation_id.contains('\0') {
            bail!("invalid sync operation identifier");
        }
        let _lock = self.acquire_lock()?;
        let current = self.read_manifest_optional()?;
        self.ensure_same_repository(current.as_ref(), manifest)?;

        let manifest_file = ManifestFile::from_domain(manifest);
        let manifest_bytes = serde_json::to_vec(&manifest_file)?;
        let manifest_hash = blake3::hash(&manifest_bytes).to_hex().to_string();
        let journal_path = self.journal_path(operation_id);
        if journal_path.exists() {
            let existing: JournalFile = serde_json::from_slice(&fs::read(&journal_path)?)?;
            if existing.manifest_hash != manifest_hash
                || existing.expected_refs != expected_to_strings(expected_refs)
            {
                bail!("sync operation identifier reused with different contents");
            }
            if existing.state == "published" {
                return Ok(PushReport {
                    transferred_objects: 0,
                    transferred_bytes: 0,
                    ref_count: manifest.refs.len(),
                });
            }
            // Recover the crash window where the manifest was atomically
            // published but the journal's final state write did not complete.
            if existing.state == "transferring" && self.manifest_bytes_match(&manifest_hash)? {
                for id in &manifest.objects {
                    self.read_object(id, &manifest.format_id)?;
                }
                let mut recovered = existing;
                recovered.state = "published".into();
                self.write_journal(operation_id, &recovered)?;
                return Ok(PushReport {
                    transferred_objects: 0,
                    transferred_bytes: 0,
                    ref_count: manifest.refs.len(),
                });
            }
        }
        check_ref_preconditions(current.as_ref(), manifest, expected_refs)?;

        let mut journal = JournalFile {
            operation_id: operation_id.to_owned(),
            manifest_hash,
            expected_refs: expected_to_strings(expected_refs),
            state: "transferring".into(),
            transferred_objects: 0,
        };
        self.write_journal(operation_id, &journal)?;

        let mut transferred_objects = 0usize;
        let mut transferred_bytes = 0u64;
        for id in &manifest.objects {
            if self.object_path(id).exists() {
                // Verify an existing object before treating it as reusable.
                self.read_object(id, &manifest.format_id)?;
                continue;
            }
            let object = source
                .get(id)
                .with_context(|| format!("source is missing object {id}"))?;
            object.verify()?;
            if object.format_id() != manifest.format_id {
                bail!("object {id} has a format incompatible with the manifest");
            }
            let bytes = encode_object(object)?;
            self.atomic_write(&self.object_path(id), &bytes)?;
            transferred_objects += 1;
            transferred_bytes = transferred_bytes.saturating_add(bytes.len() as u64);
            journal.transferred_objects = transferred_objects;
            self.write_journal(operation_id, &journal)?;
        }

        // Recheck after the potentially long object copy. The lock prevents
        // another writer through this adapter from racing the check/publish.
        let current = self.read_manifest_optional()?;
        self.ensure_same_repository(current.as_ref(), manifest)?;
        check_ref_preconditions(current.as_ref(), manifest, expected_refs)?;
        self.atomic_write(&self.root.join("manifest.json"), &manifest_bytes)?;
        journal.state = "published".into();
        self.write_journal(operation_id, &journal)?;
        Ok(PushReport {
            transferred_objects,
            transferred_bytes,
            ref_count: manifest.refs.len(),
        })
    }

    /// Restore a full manifest and verified object set from the remote.
    pub fn pull(&self) -> Result<(SyncManifest, ObjectSet)> {
        let manifest_file: ManifestFile = serde_json::from_slice(
            &fs::read(self.root.join("manifest.json")).context("remote has no manifest")?,
        )?;
        let manifest = manifest_file.into_domain()?;
        manifest.validate()?;
        let mut objects = ObjectSet::default();
        for id in &manifest.objects {
            let object = self.read_object(id, &manifest.format_id)?;
            objects.put(object, &manifest.format_id)?;
        }
        Ok((manifest, objects))
    }

    pub fn journal_state(&self, operation_id: &str) -> Result<Option<String>> {
        let path = self.journal_path(operation_id);
        if !path.exists() {
            return Ok(None);
        }
        let entry: JournalFile = serde_json::from_slice(&fs::read(path)?)?;
        Ok(Some(entry.state))
    }

    fn ensure_same_repository(
        &self,
        current: Option<&SyncManifest>,
        next: &SyncManifest,
    ) -> Result<()> {
        if let Some(current) = current
            && (current.repository_id != next.repository_id || current.format_id != next.format_id)
        {
            bail!("remote repository identity or structural format differs");
        }
        Ok(())
    }

    fn read_manifest_optional(&self) -> Result<Option<SyncManifest>> {
        let path = self.root.join("manifest.json");
        if !path.exists() {
            return Ok(None);
        }
        let file: ManifestFile = serde_json::from_slice(&fs::read(path)?)?;
        let manifest = file.into_domain()?;
        manifest.validate()?;
        Ok(Some(manifest))
    }

    fn manifest_bytes_match(&self, expected_hash: &str) -> Result<bool> {
        let path = self.root.join("manifest.json");
        if !path.exists() {
            return Ok(false);
        }
        let bytes = fs::read(path)?;
        Ok(blake3::hash(&bytes).to_hex().as_str() == expected_hash)
    }

    fn read_object(&self, id: &ObjectId, expected_format: &str) -> Result<StructuralObject> {
        let file =
            File::open(self.object_path(id)).with_context(|| format!("reading object {id}"))?;
        let mut bytes = Vec::new();
        file.take((MAX_OBJECT_BYTES + 1024) as u64)
            .read_to_end(&mut bytes)?;
        let object = decode_object(&bytes)?;
        if object.id() != *id {
            bail!("remote object filename does not match its content hash");
        }
        object.verify()?;
        if object.format_id() != expected_format {
            bail!("remote object format differs from manifest");
        }
        Ok(object)
    }

    fn object_path(&self, id: &ObjectId) -> PathBuf {
        self.root.join("objects").join(id.to_string())
    }

    fn journal_path(&self, operation_id: &str) -> PathBuf {
        let id = blake3::hash(operation_id.as_bytes()).to_hex().to_string();
        self.root.join("journal").join(format!("{id}.json"))
    }

    fn acquire_lock(&self) -> Result<DirectoryLock> {
        let path = self.root.join(".sync-lock");
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut lock) => {
                writeln!(lock, "{}", std::process::id())?;
                lock.sync_all()?;
                Ok(DirectoryLock { path })
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!("another structural sync operation holds the remote lock")
            }
            Err(error) => Err(error.into()),
        }
    }

    fn write_journal(&self, operation_id: &str, entry: &JournalFile) -> Result<()> {
        self.atomic_write(
            &self.journal_path(operation_id),
            &serde_json::to_vec(entry)?,
        )
    }

    fn atomic_write(&self, destination: &Path, bytes: &[u8]) -> Result<()> {
        let temp = self.root.join("tmp").join(format!(
            "{}.{}.tmp",
            blake3::hash(destination.to_string_lossy().as_bytes()).to_hex(),
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    fs::remove_file(&temp)?;
                    OpenOptions::new().write(true).create_new(true).open(&temp)
                } else {
                    Err(error)
                }
            })?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, destination)?;
        Ok(())
    }
}

struct DirectoryLock {
    path: PathBuf,
}
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl ManifestFile {
    fn from_domain(manifest: &SyncManifest) -> Self {
        Self {
            protocol_version: manifest.protocol_version,
            repository_id: manifest.repository_id.clone(),
            format_id: manifest.format_id.clone(),
            refs: manifest
                .refs
                .iter()
                .map(|(name, id)| (name.clone(), id.to_string()))
                .collect(),
            objects: manifest.objects.iter().map(ToString::to_string).collect(),
        }
    }

    fn into_domain(self) -> Result<SyncManifest> {
        let refs = self
            .refs
            .into_iter()
            .map(|(name, id)| Ok((name, parse_object_id(&id)?)))
            .collect::<Result<_>>()?;
        let objects = self
            .objects
            .into_iter()
            .map(|id| parse_object_id(&id))
            .collect::<Result<_>>()?;
        Ok(SyncManifest {
            protocol_version: self.protocol_version,
            repository_id: self.repository_id,
            format_id: self.format_id,
            refs,
            objects,
        })
    }
}

fn parse_object_id(hex: &str) -> Result<ObjectId> {
    if hex.len() != 64 {
        bail!("invalid object ID length");
    }
    let mut bytes = [0u8; 32];
    for (index, pair) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let part = std::str::from_utf8(pair)?;
        bytes[index] = u8::from_str_radix(part, 16)?;
    }
    Ok(ObjectId::from_bytes(bytes))
}

fn encode_object(object: &StructuralObject) -> Result<Vec<u8>> {
    let format = object.format_id().as_bytes();
    if format.len() > u32::MAX as usize {
        bail!("object format identity is too long");
    }
    let mut bytes = Vec::with_capacity(20 + format.len() + object.payload().len());
    bytes.extend_from_slice(OBJECT_MAGIC);
    bytes.extend_from_slice(&(format.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(object.payload().len() as u64).to_le_bytes());
    bytes.extend_from_slice(format);
    bytes.extend_from_slice(object.payload());
    Ok(bytes)
}

fn decode_object(bytes: &[u8]) -> Result<StructuralObject> {
    if bytes.len() < 20 || &bytes[..8] != OBJECT_MAGIC {
        bail!("invalid structural object encoding");
    }
    let format_len = u32::from_le_bytes(bytes[8..12].try_into()?) as usize;
    let payload_len = usize::try_from(u64::from_le_bytes(bytes[12..20].try_into()?))?;
    if payload_len > MAX_OBJECT_BYTES {
        bail!("structural object exceeds size limit");
    }
    let format_end = 20usize
        .checked_add(format_len)
        .ok_or_else(|| anyhow!("object size overflow"))?;
    let payload_end = format_end
        .checked_add(payload_len)
        .ok_or_else(|| anyhow!("object size overflow"))?;
    if payload_end != bytes.len() {
        bail!("invalid structural object length");
    }
    let format = std::str::from_utf8(&bytes[20..format_end])?;
    Ok(StructuralObject::new(
        format,
        bytes[format_end..payload_end].to_vec(),
    )?)
}

fn expected_to_strings(
    expected: &BTreeMap<String, Option<ObjectId>>,
) -> BTreeMap<String, Option<String>> {
    expected
        .iter()
        .map(|(name, id)| (name.clone(), id.map(|id| id.to_string())))
        .collect()
}

fn check_ref_preconditions(
    current: Option<&SyncManifest>,
    next: &SyncManifest,
    expected: &BTreeMap<String, Option<ObjectId>>,
) -> Result<()> {
    let current_refs = current.map(|manifest| &manifest.refs);
    let current_refs = current_refs.cloned().unwrap_or_default();
    for (name, old) in expected {
        let actual = current_refs.get(name).copied();
        if actual != *old {
            return Err(SyncError::RefConflict {
                name: name.clone(),
                expected: *old,
                actual,
            }
            .into());
        }
    }
    let names: BTreeSet<_> = current_refs.keys().chain(next.refs.keys()).collect();
    for name in names {
        let old = current_refs.get(name).copied();
        let new = next.refs.get(name).copied();
        if old != new && expected.get(name) != Some(&old) {
            bail!("changed ref is missing its compare-and-swap precondition: {name}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_sync_domain::SYNC_PROTOCOL_VERSION;

    fn fixture() -> (SyncManifest, ObjectSet, ObjectId) {
        let object = StructuralObject::new("format-v1", b"root payload".to_vec()).unwrap();
        let id = object.id();
        let mut objects = ObjectSet::default();
        objects.put(object, "format-v1").unwrap();
        let manifest = SyncManifest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            repository_id: "repo-1".into(),
            format_id: "format-v1".into(),
            refs: BTreeMap::from([("refs/heads/main".into(), id)]),
            objects: BTreeSet::from([id]),
        };
        (manifest, objects, id)
    }

    #[test]
    fn restores_manifest_and_objects_to_an_empty_remote_and_is_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let remote = DirectoryRemote::open(temp.path()).unwrap();
        let (manifest, objects, id) = fixture();
        let expected = BTreeMap::from([("refs/heads/main".into(), None)]);
        let first = remote.push("op-1", &manifest, &objects, &expected).unwrap();
        assert_eq!(first.transferred_objects, 1);
        assert_eq!(
            remote.journal_state("op-1").unwrap().as_deref(),
            Some("published")
        );
        let (pulled_manifest, pulled_objects) = remote.pull().unwrap();
        assert_eq!(pulled_manifest, manifest);
        assert!(pulled_objects.contains(&id));
        let retry = remote.push("op-1", &manifest, &objects, &expected).unwrap();
        assert_eq!(retry.transferred_objects, 0);
    }

    #[test]
    fn compare_and_swap_rejects_stale_refs_without_publishing_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let remote = DirectoryRemote::open(temp.path()).unwrap();
        let (first, objects, first_id) = fixture();
        remote
            .push(
                "op-1",
                &first,
                &objects,
                &BTreeMap::from([("refs/heads/main".into(), None)]),
            )
            .unwrap();
        let second_object = StructuralObject::new("format-v1", b"second root".to_vec()).unwrap();
        let second_id = second_object.id();
        let mut objects = objects;
        objects.put(second_object, "format-v1").unwrap();
        let next = SyncManifest {
            refs: BTreeMap::from([("refs/heads/main".into(), second_id)]),
            objects: BTreeSet::from([first_id, second_id]),
            ..first.clone()
        };
        let error = remote
            .push(
                "op-2",
                &next,
                &objects,
                &BTreeMap::from([("refs/heads/main".into(), None)]),
            )
            .unwrap_err();
        assert!(error.to_string().contains("changed concurrently"));
        assert_eq!(remote.pull().unwrap().0, first);
    }

    #[test]
    fn deleting_a_ref_requires_its_expected_old_target() {
        let temp = tempfile::tempdir().unwrap();
        let remote = DirectoryRemote::open(temp.path()).unwrap();
        let (first, objects, id) = fixture();
        remote
            .push(
                "op-1",
                &first,
                &objects,
                &BTreeMap::from([("refs/heads/main".into(), None)]),
            )
            .unwrap();
        let deleted = SyncManifest {
            refs: BTreeMap::new(),
            ..first.clone()
        };
        let error = remote
            .push("op-delete-bad", &deleted, &objects, &BTreeMap::new())
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("missing its compare-and-swap precondition")
        );
        remote
            .push(
                "op-delete",
                &deleted,
                &objects,
                &BTreeMap::from([("refs/heads/main".into(), Some(id))]),
            )
            .unwrap();
        assert!(remote.pull().unwrap().0.refs.is_empty());
    }

    #[test]
    fn invalid_or_tampered_object_is_rejected_during_pull() {
        let temp = tempfile::tempdir().unwrap();
        let remote = DirectoryRemote::open(temp.path()).unwrap();
        let (manifest, objects, id) = fixture();
        remote
            .push(
                "op-1",
                &manifest,
                &objects,
                &BTreeMap::from([("refs/heads/main".into(), None)]),
            )
            .unwrap();
        fs::write(remote.object_path(&id), b"bad object").unwrap();
        assert!(remote.pull().is_err());
    }

    #[test]
    fn retry_recovers_crash_after_manifest_publish_before_journal_completion() {
        let temp = tempfile::tempdir().unwrap();
        let remote = DirectoryRemote::open(temp.path()).unwrap();
        let (manifest, objects, id) = fixture();
        let expected = BTreeMap::from([("refs/heads/main".into(), None)]);
        let manifest_bytes = serde_json::to_vec(&ManifestFile::from_domain(&manifest)).unwrap();
        let manifest_hash = blake3::hash(&manifest_bytes).to_hex().to_string();
        let object = objects.get(&id).unwrap();
        remote
            .atomic_write(&remote.object_path(&id), &encode_object(object).unwrap())
            .unwrap();
        remote
            .atomic_write(&remote.root.join("manifest.json"), &manifest_bytes)
            .unwrap();
        remote
            .write_journal(
                "op-crash",
                &JournalFile {
                    operation_id: "op-crash".into(),
                    manifest_hash,
                    expected_refs: expected_to_strings(&expected),
                    state: "transferring".into(),
                    transferred_objects: 1,
                },
            )
            .unwrap();

        let report = remote
            .push("op-crash", &manifest, &objects, &expected)
            .unwrap();
        assert_eq!(report.transferred_objects, 0);
        assert_eq!(
            remote.journal_state("op-crash").unwrap().as_deref(),
            Some("published")
        );
        assert_eq!(remote.pull().unwrap().0, manifest);
    }
}
