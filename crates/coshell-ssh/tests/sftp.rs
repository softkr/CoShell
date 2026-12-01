//! File listing, transfers and management over a real SSH session's SFTP subsystem.

mod common;

use common::sftp_server::start_sftp;
use common::*;
use coshell_ssh::{Connection, FileKind, HostKeyPolicy, SshError, TransferProgress, connect_chain};

async fn connect(root: &std::path::Path, enabled: bool) -> (Connection, tempfile::TempDir) {
    let (port, key) = start_sftp(root, enabled).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    trust(&kh, port, &key);
    (connect_chain(&[hop(TARGET_USER, port)], &opts(&kh, HostKeyPolicy::Strict)).await.unwrap(), dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_folders_first_and_follows_links() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("logs")).unwrap();
    std::fs::write(root.path().join("app.conf"), b"port=80\n").unwrap();
    std::fs::write(root.path().join("Zeta.txt"), b"z").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path().join("logs"), root.path().join("current")).unwrap();
    let (conn, _kh) = connect(root.path(), true).await;
    let sftp = tokio::time::timeout(IO_TIMEOUT, conn.sftp()).await.expect("sftp timed out").unwrap();

    assert_eq!(sftp.resolve(".").await.unwrap(), "/");
    let list = sftp.list("/").await.unwrap();
    let names: Vec<_> = list.iter().map(|e| (e.name.as_str(), e.kind, e.link)).collect();
    #[cfg(unix)]
    assert_eq!(
        names,
        [("current", FileKind::Dir, true), ("logs", FileKind::Dir, false), ("app.conf", FileKind::File, false), ("Zeta.txt", FileKind::File, false)]
    );
    let conf = list.iter().find(|e| e.name == "app.conf").unwrap();
    assert_eq!(conf.size, 8);
    assert!(conf.modified.is_some());
    assert!(matches!(sftp.list("/missing").await, Err(SshError::Sftp(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn transfers_report_progress_and_leave_no_partial_files() {
    let root = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    // Bigger than one chunk, so progress moves in steps.
    let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(local.path().join("up.bin"), &body).unwrap();
    let (conn, _kh) = connect(root.path(), true).await;
    let sftp = conn.sftp().await.unwrap();

    let p = TransferProgress::default();
    sftp.upload(&local.path().join("up.bin"), "/up.bin", &p).await.unwrap();
    assert_eq!((p.done(), p.total()), (body.len() as u64, body.len() as u64));
    assert_eq!(std::fs::read(root.path().join("up.bin")).unwrap(), body);

    let p = TransferProgress::default();
    sftp.download("/up.bin", &local.path().join("down.bin"), &p).await.unwrap();
    assert_eq!(p.done(), body.len() as u64);
    assert_eq!(std::fs::read(local.path().join("down.bin")).unwrap(), body);

    // Cancelled before it starts: nothing appears on either side.
    let p = TransferProgress::default();
    p.cancel();
    assert!(matches!(sftp.download("/up.bin", &local.path().join("never.bin"), &p).await, Err(SshError::Cancelled(_))));
    assert!(matches!(sftp.upload(&local.path().join("up.bin"), "/never.bin", &p).await, Err(SshError::Cancelled(_))));
    let leftovers = |d: &std::path::Path| std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.contains("never")).count();
    assert_eq!((leftovers(local.path()), leftovers(root.path())), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_replaces_a_file_and_keeps_its_permissions() {
    let root = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("run.sh"), b"old").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path().join("run.sh"), std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    std::fs::write(local.path().join("run.sh"), b"new content").unwrap();
    let (conn, _kh) = connect(root.path(), true).await;
    let sftp = conn.sftp().await.unwrap();

    sftp.upload(&local.path().join("run.sh"), "/run.sh", &TransferProgress::default()).await.unwrap();
    assert_eq!(std::fs::read(root.path().join("run.sh")).unwrap(), b"new content");
    #[cfg(unix)]
    assert_eq!(sftp.list("/").await.unwrap()[0].permissions, Some(0o750));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1, "no temporary file left");
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_a_folder_into_one_already_there() {
    let root = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    let site = local.path().join("site");
    std::fs::create_dir_all(site.join("assets/img")).unwrap();
    std::fs::create_dir(site.join("empty")).unwrap();
    std::fs::write(site.join("index.html"), b"<p>new").unwrap();
    std::fs::write(site.join("assets/a.css"), b"a{}").unwrap();
    std::fs::write(site.join("assets/img/logo.png"), vec![7u8; 100_000]).unwrap();
    #[cfg(unix)]
    {
        // A link to a file brings its content; a link to a folder could loop and is left out.
        std::os::unix::fs::symlink(site.join("index.html"), site.join("home.html")).unwrap();
        std::os::unix::fs::symlink(&site, site.join("assets/loop")).unwrap();
    }
    // The server already has the folder: its other files stay, same names are replaced.
    std::fs::create_dir(root.path().join("site")).unwrap();
    std::fs::write(root.path().join("site/index.html"), b"old").unwrap();
    std::fs::write(root.path().join("site/keep.txt"), b"keep").unwrap();
    let (conn, _kh) = connect(root.path(), true).await;
    let sftp = conn.sftp().await.unwrap();

    let p = TransferProgress::default();
    sftp.upload_dir(&site, "/site", &p).await.unwrap();
    let r = root.path().join("site");
    assert_eq!(std::fs::read(r.join("index.html")).unwrap(), b"<p>new");
    assert_eq!(std::fs::read(r.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(std::fs::read(r.join("assets/a.css")).unwrap(), b"a{}");
    assert_eq!(std::fs::read(r.join("assets/img/logo.png")).unwrap().len(), 100_000);
    assert!(r.join("empty").is_dir());
    let mut expected = 6 + 3 + 100_000;
    #[cfg(unix)]
    {
        assert_eq!(std::fs::read(r.join("home.html")).unwrap(), b"<p>new");
        assert!(!r.join("assets/loop").exists());
        expected += 6;
    }
    assert_eq!((p.done(), p.total()), (expected, expected), "progress counts the whole folder");

    // Cancelled: stops with nothing half-written.
    let p = TransferProgress::default();
    p.cancel();
    assert!(matches!(sftp.upload_dir(&site, "/copy", &p).await, Err(SshError::Cancelled(_))));
    assert!(!root.path().join("copy/index.html").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn manages_files_and_removes_folders_without_following_links() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep.txt"), b"keep").unwrap();
    let (conn, _kh) = connect(root.path(), true).await;
    let sftp = conn.sftp().await.unwrap();

    sftp.mkdir("/site").await.unwrap();
    sftp.mkdir("/site/assets").await.unwrap();
    std::fs::write(root.path().join("site/index.html"), b"<p>").unwrap();
    std::fs::write(root.path().join("site/assets/a.css"), b"a{}").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.path().join("site/assets/out")).unwrap();

    sftp.rename("/site/index.html", "/site/home.html").await.unwrap();
    assert!(root.path().join("site/home.html").exists());
    #[cfg(unix)]
    {
        sftp.chmod("/site/home.html", 0o600).await.unwrap();
        let e = sftp.list("/site").await.unwrap().into_iter().find(|e| e.name == "home.html").unwrap();
        assert_eq!(e.permissions, Some(0o600));
    }

    sftp.remove("/site/home.html").await.unwrap();
    sftp.remove("/site").await.unwrap();
    assert!(!root.path().join("site").exists());
    assert!(outside.path().join("keep.txt").exists(), "the link's target is untouched");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_sftp_says_so() {
    let root = tempfile::tempdir().unwrap();
    let (conn, _kh) = connect(root.path(), false).await;
    let r = tokio::time::timeout(IO_TIMEOUT, conn.sftp()).await.expect("sftp timed out");
    assert!(r.is_err());
}

/// A TCP relay to `port` that holds every byte back `one_way` in each direction:
/// network latency without a bandwidth limit.
async fn laggy_relay(port: u16, one_way: std::time::Duration) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn pipe(mut from: tokio::net::tcp::OwnedReadHalf, mut to: tokio::net::tcp::OwnedWriteHalf, delay: std::time::Duration) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
        tokio::spawn(async move {
            while let Some((at, bytes)) = rx.recv().await {
                tokio::time::sleep_until(at).await;
                if to.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            if tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec())).is_err() {
                return;
            }
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            let ((cr, cw), (sr, sw)) = (client.into_split(), server.into_split());
            tokio::spawn(pipe(cr, sw, one_way));
            tokio::spawn(pipe(sr, cw, one_way));
        }
    });
    relay
}

/// Throughput over a 50 ms round trip: `cargo test -p coshell-ssh --test sftp transfer_speed -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark"]
async fn transfer_speed() {
    const MB: usize = 1024 * 1024;
    const BIG: usize = 32 * MB;
    const SMALL_FILES: usize = 60;
    let root = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    let body: Vec<u8> = (0..BIG as u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(local.path().join("big.bin"), &body).unwrap();
    let many = local.path().join("many");
    std::fs::create_dir(&many).unwrap();
    for i in 0..SMALL_FILES {
        std::fs::write(many.join(format!("f{i}.txt")), vec![b'x'; 4096]).unwrap();
    }

    let (port, key) = start_sftp(root.path(), true).await;
    let relay = laggy_relay(port, std::time::Duration::from_millis(25)).await;
    let kh_dir = tempfile::tempdir().unwrap();
    let kh = kh_dir.path().join("known_hosts");
    trust(&kh, relay, &key);
    let conn = connect_chain(&[hop(TARGET_USER, relay)], &opts(&kh, HostKeyPolicy::Strict)).await.unwrap();
    let sftp = conn.sftp().await.unwrap();

    let mbps = |secs: f64| BIG as f64 / MB as f64 / secs;
    let t = std::time::Instant::now();
    sftp.upload(&local.path().join("big.bin"), "/big.bin", &TransferProgress::default()).await.unwrap();
    let up = t.elapsed().as_secs_f64();
    let t = std::time::Instant::now();
    sftp.download("/big.bin", &local.path().join("back.bin"), &TransferProgress::default()).await.unwrap();
    let down = t.elapsed().as_secs_f64();
    let t = std::time::Instant::now();
    sftp.upload_dir(&many, "/many", &TransferProgress::default()).await.unwrap();
    let folder = t.elapsed().as_secs_f64();
    assert_eq!(std::fs::read(local.path().join("back.bin")).unwrap(), body);
    assert_eq!(std::fs::read_dir(root.path().join("many")).unwrap().count(), SMALL_FILES);
    println!("RTT 50 ms | upload {:.1} MB/s | download {:.1} MB/s | {SMALL_FILES} small files {folder:.2} s", mbps(up), mbps(down));
}
