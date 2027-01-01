use super::*;
use std::{os::unix::fs::PermissionsExt, time::SystemTime};
use tempfile::tempdir;

const WEEK: u64 = 7 * 86_400;

fn git(path: &Path, args: &[&str]) {
    let result = std::process::Command::new("/usr/bin/git")
        .current_dir(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn checkout(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("tracked"), "first").unwrap();
    git(root, &["add", "tracked"]);
    git(root, &["commit", "-qm", "Private subject"]);
    git(
        root,
        &["remote", "add", "origin", "https://example.invalid/private"],
    );
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(root, &["branch", "--set-upstream-to=origin/main"]);
}

#[tokio::test]
async fn reads_only_local_refs_and_counts_unique_paths() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    git(root, &["commit", "-qm", "Private subject", "--allow-empty"]);
    let repo = Repository::new(root.into(), Some(Duration::from_secs(WEEK)), true);
    let tracked = root.join("tracked");
    let modified = fs::metadata(&tracked).unwrap().modified().unwrap();
    let clean = repo.run().await;
    assert_eq!(clean.status, Status::Ok, "{}", clean.message);
    let snapshot = clean.git.unwrap();
    assert_eq!(snapshot.branch.as_deref(), Some("main"));
    assert_eq!(snapshot.head.unwrap().len(), 7);
    assert_eq!(snapshot.upstream.as_deref(), Some("origin/main"));
    assert_eq!((snapshot.ahead, snapshot.behind), (Some(1), Some(0)));
    assert_eq!(snapshot.changed, 0);
    assert_eq!(snapshot.idle_seconds, None);
    assert_eq!(snapshot.last_edit, Some(modified.into()));

    fs::write(&tracked, "second").unwrap();
    git(root, &["add", "tracked"]);
    fs::write(&tracked, "third").unwrap();
    fs::write(root.join("private\nfile name"), "sensitive").unwrap();
    fs::write(root.join(".git/info/exclude"), "ignore-me\n").unwrap();
    fs::write(root.join("ignore-me"), "sensitive").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let dirty = repo.run().await;
    assert_eq!(dirty.status, Status::Ok, "{}", dirty.message);
    let snapshot = dirty.git.as_ref().unwrap();
    assert_eq!(
        (
            snapshot.changed,
            snapshot.staged,
            snapshot.unstaged,
            snapshot.untracked
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(snapshot.warn_idle_seconds, Some(WEEK));
    assert_eq!(index, fs::read(root.join(".git/index")).unwrap());
    for text in [
        "sensitive",
        "private",
        "Private",
        "example.invalid",
        "file name",
        root.to_str().unwrap(),
    ] {
        assert!(!format!("{dirty:?}").contains(text));
    }
}

#[tokio::test]
async fn overlapping_paths_count_once_and_missing_upstream_is_not_in_sync() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    git(root, &["update-ref", "-d", "refs/remotes/origin/main"]);
    git(root, &["rm", "--cached", "tracked"]);
    let repo = Repository::new(root.into(), None, false);
    let data = repo.run().await.git.unwrap();
    assert_eq!((data.changed, data.staged, data.untracked), (1, 1, 1));
    assert_eq!(data.upstream.as_deref(), Some("origin/main"));
    assert_eq!((data.ahead, data.behind), (None, None));
}

#[tokio::test]
async fn replacing_a_directory_with_a_file_counts_the_deleted_child() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    let parent = root.join("parent");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("child"), "original").unwrap();
    git(root, &["add", "parent"]);
    git(root, &["commit", "-qm", "add child"]);
    fs::remove_file(parent.join("child")).unwrap();
    fs::remove_dir(&parent).unwrap();
    fs::write(&parent, "replacement").unwrap();

    let repo = Repository::new(root.into(), None, false);
    let result = repo.run().await;
    assert_eq!(result.status, Status::Ok, "{}", result.message);
    let data = result.git.unwrap();
    assert_eq!((data.changed, data.unstaged, data.untracked), (2, 1, 1));
    assert!(data.last_edit.is_some());

    git(root, &["add", "-A"]);
    let staged = repo.run().await.git.unwrap();
    assert_eq!((staged.changed, staged.staged), (2, 2));
}

#[tokio::test]
async fn old_edits_warn_immediately_and_new_edits_clear_the_warning() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    let repo = Repository::new(root.into(), Some(Duration::from_secs(WEEK)), true);
    let path = root.join("tracked");
    let old = SystemTime::now() - Duration::from_secs(WEEK + 60);
    fs::write(&path, "different").unwrap();
    fs::File::open(&path).unwrap().set_modified(old).unwrap();
    let warning = repo.run().await;
    assert_eq!(warning.status, Status::Warning);
    let snapshot = warning.git.unwrap();
    assert!(snapshot.idle_seconds.unwrap() >= WEEK);
    assert_eq!(snapshot.last_edit, Some(old.into()));
    let info = Repository::new(root.into(), None, false).run().await;
    assert_eq!(info.status, Status::Ok);
    assert_eq!(info.git.unwrap().last_edit, Some(old.into()));
    fs::write(&path, "same size").unwrap();
    let edited = repo.run().await;
    assert_eq!(edited.status, Status::Ok);
    assert!(edited.git.unwrap().idle_seconds.unwrap() < 5);
    fs::remove_file(&path).unwrap();
    let missing = repo.run().await.git.unwrap();
    assert_eq!((missing.changed, missing.last_edit), (1, None));
    git(root, &["restore", "tracked"]);
    assert_eq!(repo.run().await.git.unwrap().idle_seconds, None);
}

#[test]
fn observed_idle_time_survives_ref_updates_and_resets_on_an_edit() {
    let repo = Repository::new(".".into(), Some(Duration::from_secs(WEEK)), false);
    let now = Utc::now();
    let week = chrono::Duration::days(7);
    let sample = |ahead, filename| {
        let bytes = format!(
            "# branch.oid {ahead:040x}\0# branch.head topic-{ahead}\0# branch.upstream origin/main\0# branch.ab +{ahead} -2\0? {filename}\0"
        );
        parse_status(bytes.as_bytes()).unwrap()
    };
    assert_eq!(repo.report(sample(0, "a"), now).status, Status::Ok);
    let info = repo.report(sample(1, "a"), now + week - chrono::Duration::seconds(1));
    assert_eq!(info.status, Status::Ok);
    assert_eq!(info.git.unwrap().idle_seconds, Some(WEEK - 1));
    assert_eq!(
        repo.report(sample(2, "a"), now + week).status,
        Status::Warning
    );
    let fresh = repo.report(sample(2, "b"), now + week);
    assert_eq!(fresh.status, Status::Ok);
    assert_eq!(fresh.git.unwrap().idle_seconds, Some(0));
}

#[tokio::test]
async fn rename_detached_and_unborn_states_and_no_parent_discovery() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let repo = Repository::new(root.into(), None, false);
    git(root, &["init", "-q", "-b", "main"]);
    let data = repo.run().await.git.unwrap();
    assert_eq!(
        (data.head, data.upstream, data.last_edit),
        (None, None, None)
    );
    checkout(root);
    git(root, &["checkout", "-q", "--detach"]);
    git(root, &["mv", "tracked", "private rename\nname"]);
    let data = repo.run().await.git.unwrap();
    assert!(data.branch.is_none() && data.head.is_some());
    assert_eq!((data.changed, data.staged, data.untracked), (1, 1, 0));
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    let unknown = Repository::new(child, None, false).run().await;
    assert_eq!(unknown.status, Status::Unknown);
    assert!(unknown.git.is_none());
}

#[test]
fn conflicts_warn_and_invalid_or_incomplete_records_fail_closed() {
    let repo = Repository::new(".".into(), None, false);
    let parse =
        |row: &[u8]| parse_status(&[b"# branch.head main\0# branch.oid (initial)\0", row].concat());
    let unmerged = parse(b"u UU N... 1 2 3 4 a b c \xFF file\0").unwrap();
    let result = repo.report(unmerged, Utc::now());
    assert_eq!(result.status, Status::Warning);
    assert!(result.message.contains("1 conflict ·"));
    let data = result.git.unwrap();
    assert_eq!(
        (data.changed, data.conflicts, data.staged, data.unstaged),
        (1, 1, 0, 0)
    );
    for row in [
        b"? incomplete".as_slice(),
        b"? ../file\0",
        b"? /file\0",
        b"1 .M\0",
        b"2 R. N... 1 2 3 a b R100 file\0",
        b"! ignored\0",
    ] {
        assert!(parse(row).is_err());
    }
    assert!(parse_status(b"").is_err());
    let too_many = b"? path\0".repeat(MAX_FILES + 1);
    assert!(parse(&too_many).is_err());
}

#[tokio::test]
async fn rejects_filtered_tracked_files_even_without_a_local_driver() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    let repo = Repository::new(root.into(), None, false);
    let attrs = root.join(".gitattributes");
    fs::write(&attrs, "tracked filter=lfs\n").unwrap();
    let result = repo.run().await;
    assert_eq!(result.status, Status::Unknown);
    assert!(result.git.is_none());

    fs::write(&attrs, "* filter=lfs\ntracked -filter\n").unwrap();
    assert_eq!(repo.run().await.status, Status::Ok);
}

#[tokio::test]
async fn never_runs_fsmonitor_or_repository_filters() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    checkout(root);
    let script = root.join("external");
    fs::write(&script, "#!/bin/sh\ntouch invoked\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        root,
        &["config", "core.fsmonitor", script.to_str().unwrap()],
    );
    let repo = Repository::new(root.into(), None, false);
    assert_eq!(repo.run().await.status, Status::Ok);
    fs::write(root.join(".gitattributes"), "* filter=test\n").unwrap();
    git(
        root,
        &["config", "filter.test.clean", script.to_str().unwrap()],
    );
    assert_eq!(repo.run().await.status, Status::Unknown);
    assert!(!root.join("invoked").exists());
}
