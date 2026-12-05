//! End-to-end tests of the download queue.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Config, payload, serve};
use dm_core::{DownloadInfo, Manager, NewDownload, Settings, Status};
use tokio::runtime::Handle;

fn open(db_dir: &Path, downloads: &Path, max_concurrent: usize) -> Manager {
    let mut settings = Settings::with_dir(downloads);
    settings.max_concurrent = max_concurrent;
    settings.connections = 4;
    Manager::open(&db_dir.join("queue.db"), Handle::current(), settings).unwrap()
}

fn request(url: String, dir: &Path) -> NewDownload {
    NewDownload {
        url,
        dir: dir.to_owned(),
        ..NewDownload::default()
    }
}

/// Polls the queue until `done` holds, calling `each` on every snapshot.
async fn wait_until(
    manager: &Manager,
    mut each: impl FnMut(&[DownloadInfo]),
    done: impl Fn(&[DownloadInfo]) -> bool,
) -> Vec<DownloadInfo> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = manager.list();
        each(&list);
        if done(&list) {
            return list;
        }
        assert!(Instant::now() < deadline, "timed out; queue: {list:#?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn slow() -> Config {
    Config {
        delay: Duration::from_millis(3),
        ..Config::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_the_queue_within_the_concurrency_limit() {
    let data = payload(2 * 1024 * 1024);
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 2);

    for name in ["a.bin", "b.bin", "c.bin", "d.bin", "e.bin"] {
        manager.add(request(server.url(name), dir.path())).unwrap();
    }
    let mut peak = 0;
    let list = wait_until(
        &manager,
        |list| peak = peak.max(list.iter().filter(|d| d.status == Status::Running).count()),
        |list| list.iter().all(|d| d.status == Status::Completed),
    )
    .await;

    assert_eq!(peak, 2);
    assert_eq!(list.len(), 5);
    for info in &list {
        assert!(std::fs::read(info.path.as_ref().unwrap()).unwrap() == *data);
        assert_eq!(info.downloaded, data.len() as u64);
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        5,
        "no leftover files"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_then_resume_completes_the_same_file() {
    let data = payload(4 * 1024 * 1024);
    let total = data.len() as u64;
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 2);
    let id = manager
        .add(request(server.url("data.bin"), dir.path()))
        .unwrap();

    wait_until(&manager, |_| {}, |list| list[0].downloaded > total / 4).await;
    manager.pause(id);
    // Resuming at once must wait for the paused task instead of racing it.
    manager.resume(id);
    manager.pause(id);
    let paused = manager.list()[0].clone();
    assert_eq!(paused.status, Status::Paused);
    assert_eq!(paused.speed, 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let later = manager.list()[0].clone();
    assert_eq!(later.status, Status::Paused);
    assert!(later.downloaded < total, "a paused download must stop");

    manager.resume(id);
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Completed).await;

    assert_eq!(list[0].name, "data.bin");
    assert!(std::fs::read(list[0].path.as_ref().unwrap()).unwrap() == *data);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "no leftover files"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_survives_a_restart() {
    let data = payload(4 * 1024 * 1024);
    let total = data.len() as u64;
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    let manager = open(db.path(), dir.path(), 1);
    let running = manager
        .add(request(server.url("running.bin"), dir.path()))
        .unwrap();
    let paused = manager
        .add(request(server.url("paused.bin"), dir.path()))
        .unwrap();
    manager.pause(paused);
    let mut settings = manager.settings();
    settings.speed_limit = 123_456_789;
    manager.set_settings(settings.clone());
    wait_until(&manager, |_| {}, |list| list[0].downloaded > total / 4).await;
    manager.shutdown().await;
    drop(manager);

    let manager = open(db.path(), dir.path(), 5);
    assert_eq!(
        manager.settings(),
        settings,
        "saved settings win over the defaults"
    );
    let list = manager.list();
    assert_eq!(list.len(), 2);
    assert_eq!((list[1].id, list[1].status), (paused, Status::Paused));
    assert!(list[0].downloaded > total / 4, "progress is remembered");
    // The interrupted download restarts by itself, from where it was.
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Completed).await;
    assert_eq!(list[0].id, running);
    assert!(std::fs::read(list[0].path.as_ref().unwrap()).unwrap() == *data);
    assert!(
        server.sent.load(std::sync::atomic::Ordering::Relaxed) < total + total / 2,
        "the restart must resume, not start over"
    );
    assert_eq!(manager.list()[1].status, Status::Paused);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_running_download_deletes_its_partial_data() {
    let data = payload(4 * 1024 * 1024);
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 1);
    let first = manager
        .add(request(server.url("first.bin"), dir.path()))
        .unwrap();
    let second = manager
        .add(request(server.url("second.bin"), dir.path()))
        .unwrap();

    wait_until(&manager, |_| {}, |list| list[0].downloaded > 0).await;
    manager.remove(first);
    assert!(manager.list().iter().all(|d| d.id != first));

    // The freed slot goes to the next download.
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Completed).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, second);
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["second.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_download_reports_its_error_and_can_be_retried() {
    let data = payload(100_000);
    let server = serve(
        data,
        Config {
            required_header: Some("x-never: sent"),
            ..Config::default()
        },
    )
    .await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 1);
    let id = manager
        .add(request(server.url("data.bin"), dir.path()))
        .unwrap();

    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Failed).await;
    assert!(
        list[0].error.as_deref().unwrap().contains("403"),
        "{:?}",
        list[0].error
    );

    manager.resume(id);
    let list = wait_until(
        &manager,
        |_| {},
        |list| list[0].status == Status::Failed && list[0].error.is_some(),
    )
    .await;
    assert_eq!(list.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_queued_by_another_process_are_adopted() {
    let data = payload(2 * 1024 * 1024);
    let config = Config {
        required_header: Some("cookie: session=abc"),
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let database = db.path().join("queue.db");
    let external = |name: &str| NewDownload {
        url: server.url(name),
        headers: vec![("Cookie".into(), "session=abc".into())],
        ..NewDownload::default()
    };

    // Queued while the app is closed: it starts when the queue opens.
    let mut explicit = external("before.bin");
    explicit.dir = dir.path().to_owned();
    let before = dm_core::enqueue(&database, explicit).unwrap();
    let manager = open(db.path(), dir.path(), 2);
    manager.set_settings(manager.settings());

    // Queued while it runs, between two additions of its own.
    let own = manager
        .add(request(server.url("own.bin"), dir.path()))
        .unwrap();
    let during = dm_core::enqueue(&database, external("during.bin")).unwrap();
    manager.remove(own);
    assert_eq!(manager.list().len(), 1, "not adopted until polled");
    manager.poll_external();
    manager.poll_external();

    let list = wait_until(
        &manager,
        |_| {},
        |list| list.iter().all(|d| d.status == Status::Completed),
    )
    .await;
    let ids: Vec<i64> = list.iter().map(|d| d.id).collect();
    assert_eq!(ids, [before, during]);
    // No folder was given for the second one: it goes where the user saves.
    assert_eq!(
        list[1].path.as_deref(),
        Some(dir.path().join("during.bin").as_path())
    );
    assert!(std::fs::read(list[1].path.as_ref().unwrap()).unwrap() == *data);
}

#[tokio::test(flavor = "multi_thread")]
async fn schedule_keeps_downloads_inside_its_window() {
    use dm_core::Schedule;
    let night = Schedule {
        start: 22 * 60,
        stop: 6 * 60,
    };
    assert!(night.contains(23 * 60) && night.contains(0) && night.contains(5 * 60 + 59));
    assert!(!night.contains(6 * 60) && !night.contains(12 * 60) && !night.contains(21 * 60 + 59));
    let morning = Schedule {
        start: 600,
        stop: 720,
    };
    assert!(morning.contains(600) && morning.contains(719) && !morning.contains(720));

    let data = payload(4 * 1024 * 1024);
    let total = data.len() as u64;
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 2);
    let mut settings = manager.settings();
    settings.schedule = Some(morning);
    manager.set_settings(settings.clone());
    manager.apply_schedule(100);

    manager
        .add(request(server.url("data.bin"), dir.path()))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waiting = manager.list()[0].clone();
    assert_eq!(
        (waiting.status, waiting.downloaded),
        (Status::Queued, 0),
        "too early"
    );

    manager.apply_schedule(650);
    wait_until(&manager, |_| {}, |list| list[0].downloaded > total / 4).await;
    manager.apply_schedule(720);
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Queued).await;
    assert_eq!(list[0].speed, 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stopped = manager.list()[0].clone();
    assert!(
        stopped.status == Status::Queued && stopped.downloaded < total,
        "window closed"
    );

    // Turning the schedule off lets it finish, from where it was.
    settings.schedule = None;
    manager.set_settings(settings);
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Completed).await;
    assert!(std::fs::read(list[0].path.as_ref().unwrap()).unwrap() == *data);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_are_sorted_into_folders_by_type() {
    let server = serve(payload(2000), Config::default()).await;
    let (db, dir, elsewhere) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let manager = open(db.path(), dir.path(), 3);
    let mut settings = manager.settings();
    settings.sort_by_type = true;
    manager.set_settings(settings);

    manager
        .add(request(server.url("song.mp3"), dir.path()))
        .unwrap();
    manager
        .add(request(server.url("unknown.xyz"), dir.path()))
        .unwrap();
    // A folder chosen for this one download is left alone.
    manager
        .add(request(server.url("film.mkv"), elsewhere.path()))
        .unwrap();
    // The browser bridge leaves the folder to us.
    let mut bridged = request(server.url("get"), Path::new(""));
    bridged.file_name = Some("Report.pdf".into());
    dm_core::enqueue(&db.path().join("queue.db"), bridged).unwrap();
    manager.poll_external();

    let list = wait_until(
        &manager,
        |_| {},
        |list| list.len() == 4 && list.iter().all(|item| item.status == Status::Completed),
    )
    .await;
    let paths: Vec<PathBuf> = list.iter().map(|item| item.path.clone().unwrap()).collect();
    assert_eq!(
        paths,
        [
            dir.path().join("Music").join("song.mp3"),
            dir.path().join("unknown.xyz"),
            elsewhere.path().join("film.mkv"),
            dir.path().join("Documents").join("Report.pdf"),
        ]
    );
    assert!(paths.iter().all(|path| path.is_file()));
}

#[tokio::test(flavor = "multi_thread")]
async fn command_runs_on_each_finished_download() {
    let data = payload(3000);
    let server = serve(data.clone(), Config::default()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 1);
    let copy = dir.path().join("copy of it.bin");
    let mut settings = manager.settings();
    settings.on_complete = if cfg!(windows) {
        format!(r#"cmd /C copy /Y {{file}} "{}""#, copy.display())
    } else {
        format!(r#"cp {{file}} "{}""#, copy.display())
    };
    manager.set_settings(settings.clone());

    manager
        .add(request(server.url("data.bin"), dir.path()))
        .unwrap();
    let list = wait_until(&manager, |_| {}, |list| list[0].status == Status::Completed).await;
    assert_eq!(list[0].error, None);
    for _ in 0..100 {
        if std::fs::read(&copy).is_ok_and(|bytes| bytes == *data) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        std::fs::read(&copy).unwrap() == *data,
        "the command did not run"
    );

    // A command that cannot start is reported, and the download still counts.
    settings.on_complete = "no-such-program-anywhere --flag".into();
    manager.set_settings(settings);
    manager
        .add(request(server.url("other.bin"), dir.path()))
        .unwrap();
    let list = wait_until(&manager, |_| {}, |list| list[1].status == Status::Completed).await;
    assert!(
        list[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("command")),
        "{:?}",
        list[1].error
    );
    assert!(list[1].path.as_ref().unwrap().is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn named_queues_have_their_own_limits_and_hours() {
    use dm_core::{Queue, Schedule};
    let data = payload(4 * 1024 * 1024);
    let server = serve(data.clone(), slow()).await;
    let (db, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let manager = open(db.path(), dir.path(), 1);
    let mut settings = manager.settings();
    let night = Queue {
        id: settings.free_queue_id(),
        name: "Night".into(),
        max_concurrent: 1,
        schedule: Some(Schedule {
            start: 22 * 60,
            stop: 6 * 60,
        }),
    };
    settings.queues.push(night.clone());
    let big = Queue {
        id: settings.free_queue_id(),
        name: "Big files".into(),
        max_concurrent: 2,
        schedule: None,
    };
    settings.queues.push(big.clone());
    assert_eq!((night.id, big.id), (1, 2));
    manager.set_settings(settings.clone());
    manager.apply_schedule(12 * 60);

    let add = |name: &str, queue: u32| {
        let mut request = request(server.url(name), dir.path());
        request.queue = queue;
        manager.add(request).unwrap()
    };
    let (main_a, main_b) = (add("main-a.bin", 0), add("main-b.bin", 0));
    let nightly = add("night.bin", night.id);
    let (big_a, big_b, big_c) = (
        add("big-a.bin", big.id),
        add("big-b.bin", big.id),
        add("big-c.bin", big.id),
    );

    let status = |list: &[dm_core::DownloadInfo], id: i64| {
        list.iter().find(|item| item.id == id).unwrap().status
    };
    let list = wait_until(
        &manager,
        |_| {},
        |list| {
            list.iter()
                .filter(|item| item.status == Status::Running)
                .count()
                == 3
        },
    )
    .await;
    // One of the main queue, two of the big one, none of the closed one.
    assert_eq!(status(&list, main_a), Status::Running);
    assert_eq!(status(&list, main_b), Status::Queued);
    assert_eq!(status(&list, nightly), Status::Queued);
    assert_eq!(
        (status(&list, big_a), status(&list, big_b)),
        (Status::Running, Status::Running)
    );
    assert_eq!(status(&list, big_c), Status::Queued);
    assert_eq!(
        list.iter().find(|item| item.id == big_c).unwrap().queue,
        big.id
    );

    // Night falls: the night queue opens, the others carry on.
    manager.apply_schedule(23 * 60);
    let list = wait_until(
        &manager,
        |_| {},
        |list| status(list, nightly) == Status::Running,
    )
    .await;
    assert_eq!(status(&list, main_a), Status::Running);

    // Moving a waiting download to a queue with room starts it; the choice
    // survives a restart of the app.
    manager.move_to_queue(main_b, night.id);
    manager.pause(nightly);
    let list = wait_until(
        &manager,
        |_| {},
        |list| status(list, main_b) == Status::Running,
    )
    .await;
    assert_eq!(
        list.iter().find(|item| item.id == main_b).unwrap().queue,
        night.id
    );

    // A queue that is deleted hands its downloads to the main one.
    settings.queues.retain(|queue| queue.id != big.id);
    manager.set_settings(settings);
    let list = manager.list();
    assert_eq!(list.iter().find(|item| item.id == big_c).unwrap().queue, 0);
    assert_eq!(
        status(&list, big_c),
        Status::Queued,
        "the main queue is full"
    );
    manager.shutdown().await;

    let reopened = open(db.path(), dir.path(), 1);
    let list = reopened.list();
    assert_eq!(
        list.iter().find(|item| item.id == main_b).unwrap().queue,
        night.id
    );
    assert_eq!(list.iter().find(|item| item.id == big_a).unwrap().queue, 0);
    reopened.shutdown().await;
}
