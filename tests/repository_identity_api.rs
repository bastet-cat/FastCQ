use fastcq::{FastCq, FastCqConfig, WorktreeDescriptor};
use std::{error::Error, path::Path};

#[tokio::test]
async fn public_identity_survives_worktree_move_remote_association_and_reopen()
-> Result<(), Box<dyn Error>> {
    let storage = tempfile::tempdir()?;
    let database_path = storage.path().join("repository.cqdb");
    let identity_id;

    {
        let fastcq = FastCq::open(FastCqConfig::new(&database_path)).await?;
        let primary = fastcq
            .create_local_repository(WorktreeDescriptor::new("/work/repository-a").with_state(
                Some("main".into()),
                Some("commit-a".into()),
                false,
            ))
            .await?;
        identity_id = primary.id.clone();

        let with_second = fastcq
            .register_worktree(
                &identity_id,
                WorktreeDescriptor::new("/work/repository-a-feature").with_state(
                    Some("feature".into()),
                    Some("commit-b".into()),
                    true,
                ),
            )
            .await?;
        assert_eq!(with_second.worktrees.len(), 2);
        assert_ne!(with_second.worktrees[0].head, with_second.worktrees[1].head);

        let moved = fastcq
            .reconnect_worktree(
                &identity_id,
                Some(Path::new("/work/repository-a")),
                WorktreeDescriptor::new("/mnt/work/repository-a").with_state(
                    Some("main".into()),
                    Some("commit-c".into()),
                    false,
                ),
            )
            .await?;
        assert_eq!(moved.id, identity_id);
        assert_eq!(moved.worktrees.len(), 2);
        assert!(
            !moved
                .worktrees
                .iter()
                .any(|worktree| worktree.path == Path::new("/work/repository-a"))
        );

        let associated = fastcq
            .associate_remote(&identity_id, "git@github.com:maat/fastcq.git")
            .await?;
        assert_eq!(associated.id, identity_id);
        assert_eq!(associated.remotes.len(), 1);
        assert_eq!(associated.remotes[0].provider, "github.com");
        assert_eq!(associated.remotes[0].owner.as_deref(), Some("maat"));
        assert_eq!(associated.remotes[0].repository, "fastcq");
    }

    let reopened = FastCq::open(FastCqConfig::new(&database_path)).await?;
    let persisted = reopened
        .repository_info(&identity_id)
        .await?
        .expect("identity should survive database reopen");
    assert_eq!(persisted.id, identity_id);
    assert_eq!(persisted.worktrees.len(), 2);
    assert_eq!(persisted.remotes.len(), 1);

    let other = reopened
        .create_local_repository(WorktreeDescriptor::new("/work/unrelated"))
        .await?;
    let same_remote = reopened
        .associate_remote(&other.id, "https://github.com/maat/fastcq")
        .await?;
    assert_ne!(same_remote.id, identity_id);
    assert_eq!(same_remote.remotes.len(), 1);
    Ok(())
}
