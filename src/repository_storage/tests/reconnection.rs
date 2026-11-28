use super::{RepositoryIdentityStore, TursoRepositoryStore, WorktreeRecord};
use crate::repository_domain::CheckoutPath;

#[tokio::test]
async fn reconnect_replaces_checkout_path_without_changing_identity_or_remote_aliases() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("repository.db");
    let database = database.to_str().unwrap();
    let identity = crate::repository_domain::RepositoryIdentity::new_local();
    let id = identity.id().clone();
    let previous = CheckoutPath::new("/old/work/api").unwrap();
    let moved = CheckoutPath::new("/new/work/api").unwrap();

    let store = TursoRepositoryStore::open(database).await.unwrap();
    store.register(&id).await.unwrap();
    store
        .register_worktree(
            &id,
            &WorktreeRecord {
                path: previous.clone(),
                branch: Some("main".into()),
                head: Some("deadbeef".into()),
                dirty: false,
            },
        )
        .await
        .unwrap();
    store
        .associate_remote(&id, "https://github.com/acme/platform/api.git")
        .await
        .unwrap();

    // Discovery is explicit at the caller: this ID came from its persisted
    // identity marker or a deliberate repository selection. The adapter only
    // performs the atomic path replacement under that established ID.
    store
        .reconnect_worktree(
            &id,
            Some(&previous),
            &WorktreeRecord {
                path: moved.clone(),
                branch: Some("main".into()),
                head: Some("deadbeef".into()),
                dirty: true,
            },
        )
        .await
        .unwrap();

    drop(store);
    let reopened = TursoRepositoryStore::open(database).await.unwrap();
    let record = reopened.load(&id).await.unwrap().unwrap();
    assert_eq!(record.id, id);
    assert_eq!(record.worktrees.len(), 1);
    assert_eq!(record.worktrees[0].path, moved);
    assert!(record.worktrees[0].dirty);
    assert_eq!(record.remotes.len(), 1);
    assert_eq!(
        record.remotes[0].canonical(),
        "github.com/acme/platform/api"
    );
}
