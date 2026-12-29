//! Updates: look for a newer GitHub release every few minutes and, on request,
//! download its DMG, check it against the SHA-256 in the release notes and the app in it
//! against CoShell's signing certificate, swap it in for the running app bundle and relaunch.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::i18n::{tf, tr};

/// Where releases are published.
const LATEST: &str = "https://api.github.com/repos/softkr/CoShell/releases/latest";
/// How often to look.
pub const CHECK_EVERY: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// What the app in a DMG must be signed as: CoShell's own certificate, by its SHA-1. The hash
/// comes from the release itself, so it only tells a broken download; this also tells a release
/// that someone else put up. A release signed with a new certificate installs only from a
/// version that already lists it here.
const SIGNED_BY_US: &str = r#"=identifier "app.coshell.CoShell" and certificate leaf = H"09d017ba6c4ecc3e992dd0250a43ca8c245fc6e6""#;
/// End of the DMG built for this CPU; a release carries one per Mac CPU.
const DMG_SUFFIX: &str = if cfg!(target_arch = "x86_64") { "-macos-x86_64.dmg" } else { "-macos-arm64.dmg" };

/// A release newer than this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// Release page (shown when it cannot be installed in place).
    pub page: String,
    /// This CPU's `.dmg` asset.
    pub dmg: Option<String>,
    /// `SHA-256 (`….dmg`): `…`` line of the notes.
    pub sha256: Option<String>,
    /// `….dmg.sha256` asset (`<hash>  <file>`), used when the notes have no hash.
    pub sha256_url: Option<String>,
}

fn parts(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.trim().trim_start_matches('v').split('-').next()?.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

/// `candidate` is a later version than `current` (`v` prefix and pre-release suffix ignored).
pub fn is_newer(current: &str, candidate: &str) -> bool {
    matches!((parts(current), parts(candidate)), (Some(a), Some(b)) if b > a)
}

/// The hash the notes give for `file`.
fn notes_sha256(notes: &str, file: &str) -> Option<String> {
    notes.lines().filter(|l| l.contains("SHA-256") && l.contains(file)).find_map(|l| {
        l.split('`').map(str::trim).find(|w| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_ascii_lowercase)
    })
}

/// A GitHub "latest release" response, if it is newer than `current`.
pub fn parse_latest(v: &Value, current: &str) -> Option<Release> {
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let version = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    if !is_newer(current, &version) {
        return None;
    }
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(DMG_SUFFIX)));
    let name = asset.and_then(|a| a["name"].as_str()).unwrap_or_default();
    let hash_file = format!("{name}.sha256");
    let sha256_url = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| !name.is_empty() && a["name"].as_str() == Some(hash_file.as_str()))
        .and_then(|a| a["browser_download_url"].as_str())
        .map(String::from);
    let installable = asset.is_some() && (sha256_url.is_some() || notes_sha256(v["body"].as_str().unwrap_or_default(), name).is_some());
    if cfg!(target_os = "macos") && !installable {
        // Published before its DMG (or hash) is attached: still being built. Ask again later
        // rather than offer an update that cannot be installed yet.
        return None;
    }
    Some(Release {
        sha256_url,
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        dmg: asset.and_then(|a| a["browser_download_url"].as_str()).map(String::from),
        sha256: notes_sha256(v["body"].as_str().unwrap_or_default(), name),
        version,
    })
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("CoShell/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())
}

/// Ask GitHub for the latest release. `Ok(None)` = up to date.
pub async fn check() -> Result<Option<Release>, String> {
    let resp = client(TIMEOUT)?
        .get(LATEST)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Err(tr("릴리스를 찾을 수 없습니다 (저장소가 비공개이거나 릴리스가 없음)").into()),
        s => return Err(tf("업데이트 서버 응답 {0}", &[&s])),
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(parse_latest(&v, env!("CARGO_PKG_VERSION")))
}

/// The `.app` bundle this process runs from (`None` for `cargo run` builds).
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.parent()?.parent()?.parent()?; // …/CoShell.app/Contents/MacOS/coshell
    (app.extension().and_then(|e| e.to_str()) == Some("app")).then(|| app.to_path_buf())
}

/// Lower-case hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The hash in a `sha256sum`/`shasum` style file.
fn parse_hash_file(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
}

async fn hash_file(url: &str) -> Result<String, String> {
    let text = client(TIMEOUT)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.without_url().to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    parse_hash_file(&text).ok_or_else(|| tr("릴리스에 SHA-256이 없어 설치하지 않았습니다").into())
}

/// Download, verify and put the new bundle in place of `target`. Returns the bundle to relaunch.
pub async fn install(release: Release, target: PathBuf) -> Result<PathBuf, String> {
    let url = release.dmg.ok_or_else(|| tr("이 릴리스에는 설치 파일(.dmg)이 없습니다").to_string())?;
    let want = match (release.sha256, release.sha256_url) {
        (Some(h), _) => h,
        (None, Some(u)) => hash_file(&u).await?,
        (None, None) => return Err(tr("릴리스에 SHA-256이 없어 설치하지 않았습니다").into()),
    };
    let bytes = client(DOWNLOAD_TIMEOUT)?
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.without_url().to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    if sha256_hex(&bytes) != want {
        return Err(tr("내려받은 파일의 SHA-256이 릴리스 노트와 다릅니다. 설치하지 않았습니다.").into());
    }
    let work = std::env::temp_dir().join(format!("coshell-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let dmg = work.join("CoShell.dmg");
    std::fs::write(&dmg, &bytes).map_err(|e| e.to_string())?;
    let result = swap_in(&dmg, &work.join("mnt"), &target, &release.version);
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| target)
}

fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = std::process::Command::new(cmd).args(args).output().map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("{cmd}: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// `app` is CoShell `version`, whole and signed by us.
fn check_app(app: &Path, version: &str) -> Result<(), String> {
    let bad = || tr("내려받은 앱의 서명이 CoShell의 것이 아닙니다. 설치하지 않았습니다.").to_string();
    run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), "-R".as_ref(), SIGNED_BY_US.as_ref(), app.as_os_str()]).map_err(|_| bad())?;
    // An older CoShell of ours offered as a new one.
    let plist = app.join("Contents/Info.plist");
    let out = std::process::Command::new("/usr/bin/plutil").args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"]).arg(plist).output().map_err(|e| e.to_string())?;
    if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == version {
        Ok(())
    } else {
        Err(tf("내려받은 앱의 버전이 {0}이(가) 아닙니다. 설치하지 않았습니다.", &[&version]))
    }
}

/// Mount the DMG, copy its app next to `target`, check the copy, then exchange them.
fn swap_in(dmg: &Path, mount: &Path, target: &Path, version: &str) -> Result<(), String> {
    let os = |p: &Path| p.as_os_str().to_owned();
    run("hdiutil", &[ "attach".as_ref(), "-nobrowse".as_ref(), "-readonly".as_ref(), "-mountpoint".as_ref(), &os(mount), &os(dmg)])?;
    let parent = target.parent().ok_or("no parent folder")?;
    let staged = parent.join(".CoShell-update.app");
    let old = parent.join(".CoShell-old.app");
    let _ = std::fs::remove_dir_all(&staged);
    let copied = run("ditto", &[&os(&mount.join("CoShell.app")), &os(&staged)]); // ditto keeps the signature
    let _ = run("hdiutil", &["detach".as_ref(), "-quiet".as_ref(), &os(mount)]);
    if let Err(e) = copied.and_then(|()| check_app(&staged, version)) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(target, &old).map_err(|e| tf("앱을 바꾸지 못했습니다 ({0}): {1}", &[&target.display(), &e]))?;
    if let Err(e) = std::fs::rename(&staged, target) {
        let _ = std::fs::rename(&old, target); // put the running version back
        return Err(tf("앱을 바꾸지 못했습니다 ({0}): {1}", &[&target.display(), &e]));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Start the freshly installed bundle once this process has quit (the caller then exits).
///
/// Launched while the old one still runs (`open -n`), the new one would be a second instance
/// with a Dock tile of its own, left beside the pinned one after the old quits. So a small
/// helper waits for this process to be gone, then opens the bundle as usual.
#[cfg(unix)]
pub fn relaunch(bundle: &Path) -> Result<(), String> {
    relaunch_after("/usr/bin/open", std::process::id(), bundle, RELAUNCH_GRACE_TICKS).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// How long (in 0.2 s ticks) the old process gets to quit before it is killed: 10 s.
#[cfg(unix)]
const RELAUNCH_GRACE_TICKS: u32 = 50;

/// Only a macOS bundle is installed in place.
#[cfg(not(unix))]
pub fn relaunch(_bundle: &Path) -> Result<(), String> {
    Err("relaunch: macOS only".into())
}

/// `opener bundle`, run once process `pid` has exited, detached from this one. A process still
/// there after `grace` ticks of 0.2 s is killed: opening the bundle while the old version runs
/// would only bring that one to the front.
#[cfg(unix)]
fn relaunch_after(opener: &str, pid: u32, bundle: &Path, grace: u32) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    // Then a moment for the system to see it gone before the app is opened again.
    const SCRIPT: &str = r#"i=0; while kill -0 "$1" 2>/dev/null; do i=$((i+1)); [ $i -gt "$3" ] && kill -9 "$1" 2>/dev/null; [ $i -gt $(($3 + 10)) ] && break; sleep 0.2; done; sleep 0.3; exec "$0" "$2""#;
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.arg("-c").arg(SCRIPT).arg(opener).arg(pid.to_string()).arg(bundle).arg(grace.to_string());
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.process_group(0); // not taken down with the app
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer("0.3.0", "0.4.0"));
        assert!(is_newer("0.3.0", "v0.10.0"));
        assert!(is_newer("0.9.9", "1.0"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("0.3.0", "0.2.9"));
        assert!(!is_newer("0.3.0", "nightly"));
    }

    #[test]
    fn latest_release_with_dmg_and_hash() {
        let hash = "394429f6f45ccf2b51a83c4456b15418dd602c7932019d1dfc5ef3aacea6835f";
        let v = serde_json::json!({
            "tag_name": "v0.4.0",
            "html_url": "https://github.com/softkr/CoShell/releases/tag/v0.4.0",
            "draft": false,
            "prerelease": false,
            "body": format!("## 설치\n…\nSHA-256 (`CoShell-0.4.0{DMG_SUFFIX}`): `{hash}`"),
            "assets": [{"name": format!("CoShell-0.4.0{DMG_SUFFIX}"), "browser_download_url": "https://example.com/CoShell-0.4.0.dmg"}],
        });
        let r = parse_latest(&v, "0.3.0").expect("newer");
        assert_eq!(r.version, "0.4.0");
        assert_eq!(r.dmg.as_deref(), Some("https://example.com/CoShell-0.4.0.dmg"));
        assert_eq!(r.sha256.as_deref(), Some(hash));
        assert_eq!(parse_latest(&v, "0.4.0"), None, "same version");
        // Built by CI: the hash comes as a `.sha256` file next to the DMG.
        let ci = serde_json::json!({
            "tag_name": "v0.5.0", "html_url": "", "body": "",
            "assets": [
                {"name": "CoShell-0.5.0-windows-x86_64.zip", "browser_download_url": "https://example.com/w.zip"},
                {"name": format!("CoShell-0.5.0{DMG_SUFFIX}"), "browser_download_url": "https://example.com/m.dmg"},
                {"name": format!("CoShell-0.5.0{DMG_SUFFIX}.sha256"), "browser_download_url": "https://example.com/m.dmg.sha256"},
            ],
        });
        // Files still being built: not offered yet.
        let mut building = ci.clone();
        building["assets"] = serde_json::json!([]);
        assert_eq!(parse_latest(&building, "0.4.1"), None);
        let mut no_hash = ci.clone();
        no_hash["assets"].as_array_mut().unwrap().pop();
        assert_eq!(parse_latest(&no_hash, "0.4.1"), None, "a DMG without its hash is not ready either");
        let r = parse_latest(&ci, "0.4.1").unwrap();
        assert_eq!((r.dmg.as_deref(), r.sha256.as_deref()), (Some("https://example.com/m.dmg"), None));
        assert_eq!(r.sha256_url.as_deref(), Some("https://example.com/m.dmg.sha256"));
        assert_eq!(parse_hash_file(&format!("{hash}  CoShell-0.5.0-macos-arm64.dmg\n")).as_deref(), Some(hash));
        assert_eq!(parse_hash_file("not a hash"), None);
        let mut pre = v.clone();
        pre["prerelease"] = true.into();
        assert_eq!(parse_latest(&pre, "0.3.0"), None, "pre-releases are not offered");
    }

    #[test]
    fn takes_the_dmg_for_this_cpu() {
        let (own, other) = if cfg!(target_arch = "x86_64") { ("x86_64", "arm64") } else { ("arm64", "x86_64") };
        let asset = |n: String| serde_json::json!({"name": n, "browser_download_url": format!("https://example.com/{n}")});
        let mut v = serde_json::json!({ "tag_name": "v0.6.0", "html_url": "", "body": "", "assets": [] });
        for arch in [other, own] {
            let dmg = format!("CoShell-0.6.0-macos-{arch}.dmg");
            v["assets"].as_array_mut().unwrap().extend([asset(format!("{dmg}.sha256")), asset(dmg)]);
        }
        let r = parse_latest(&v, "0.5.0").unwrap();
        assert_eq!(r.dmg, Some(format!("https://example.com/CoShell-0.6.0-macos-{own}.dmg")));
        assert_eq!(r.sha256_url, Some(format!("https://example.com/CoShell-0.6.0-macos-{own}.dmg.sha256")));
        // Only the other CPU's DMG: nothing to install.
        v["assets"].as_array_mut().unwrap().truncate(2);
        assert_eq!(parse_latest(&v, "0.5.0").and_then(|r| r.dmg), None);
    }

    /// Real DMG, throwaway target:
    /// `COSHELL_TEST_DMG=… COSHELL_TEST_VERSION=… cargo test -p coshell-app swaps -- --ignored`.
    #[test]
    #[ignore = "mounts a DMG"]
    fn swaps_the_bundle_from_a_dmg() {
        let (Ok(dmg), Ok(version)) = (std::env::var("COSHELL_TEST_DMG"), std::env::var("COSHELL_TEST_VERSION")) else { return };
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("CoShell.app");
        std::fs::create_dir_all(target.join("Contents")).unwrap();
        std::fs::write(target.join("Contents/old-marker"), "").unwrap();
        let left = || dir.path().join(".CoShell-old.app").exists() || dir.path().join(".CoShell-update.app").exists();
        assert!(swap_in(Path::new(&dmg), &dir.path().join("mnt"), &target, "999.0.0").is_err(), "not the version offered");
        assert!(target.join("Contents/old-marker").exists() && !left(), "the old one stays");
        swap_in(Path::new(&dmg), &dir.path().join("mnt"), &target, &version).unwrap();
        assert!(target.join("Contents/MacOS/coshell").exists(), "new bundle in place");
        assert!(!target.join("Contents/old-marker").exists(), "old one gone");
        assert!(!left());
        let sig = std::process::Command::new("codesign").arg("-v").arg(&target).status().unwrap();
        assert!(sig.success(), "signature intact after the copy");
        // Changed after it was signed.
        std::fs::write(target.join("Contents/Resources/extra"), "x").unwrap();
        assert!(check_app(&target, &version).is_err());
    }

    /// An app that anyone could have made: signed, but not with our certificate.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_app_signed_by_someone_else_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("CoShell.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/CoShell")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>app.coshell.CoShell</string><key>CFBundleExecutable</key><string>CoShell</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleShortVersionString</key><string>9.9.9</string></dict></plist>"#,
        )
        .unwrap();
        run("/usr/bin/codesign", &["--force".as_ref(), "--sign".as_ref(), "-".as_ref(), app.as_os_str()]).unwrap();
        run("/usr/bin/codesign", &["--verify".as_ref(), "--strict".as_ref(), app.as_os_str()]).expect("a valid signature of its own");
        assert!(check_app(&app, "9.9.9").is_err());
    }

    /// The new app is opened only after the old process is gone, so it is one app in the Dock.
    #[test]
    #[cfg(unix)]
    fn relaunch_waits_for_the_old_process_to_exit() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("opened");
        let mut old = std::process::Command::new("/bin/sleep").arg("0.6").spawn().unwrap();
        let mut helper = relaunch_after("/usr/bin/touch", old.id(), &marker, RELAUNCH_GRACE_TICKS).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "opened while the old one still runs");
        old.wait().unwrap();
        helper.wait().unwrap();
        assert!(marker.exists(), "opened once it quit");
    }

    /// An old process that does not quit is killed, so the new version still opens.
    #[test]
    #[cfg(unix)]
    fn relaunch_kills_an_old_process_that_hangs() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("opened");
        let mut old = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let started = std::time::Instant::now();
        let mut helper = relaunch_after("/usr/bin/touch", old.id(), &marker, 3).spawn().unwrap();
        let status = old.wait().unwrap(); // reaped here, as launchd reaps the app
        helper.wait().unwrap();
        assert!(!status.success(), "killed, not finished");
        assert!(marker.exists(), "opened after the kill");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[test]
    fn digest() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
