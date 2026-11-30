//! Headless updater tests. Fixtures are inert bytes; no test calls spawn_installer.
use super::*;
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("videoscan updater test {}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn manager_fixture() -> (TestDir, Arc<UpdaterManager>) {
    let dir = TestDir::new();
    let store = Arc::new(AppStore::open(&dir.0).unwrap());
    let manager = UpdaterManager::new(store, None);
    (dir, manager)
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn assert_no_temporary_files(manager: &UpdaterManager) {
    for entry in fs::read_dir(manager.store.data_dir().join("updates")).unwrap() {
        let path = entry.unwrap().path();
        assert_ne!(
            path.extension().and_then(|s| s.to_str()),
            Some("tmp"),
            "leaked temporary file: {path:?}"
        );
    }
}

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Arc<Vec<u8>>,
    chunk_size: usize,
    delay: Duration,
}
impl Reply {
    fn bytes(bytes: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: vec![],
            body: Arc::new(bytes),
            chunk_size: 64 * 1024,
            delay: Duration::ZERO,
        }
    }
    fn json(value: serde_json::Value) -> Self {
        Self::bytes(serde_json::to_vec(&value).unwrap())
    }
    fn redirect(location: &str) -> Self {
        let mut reply = Self::bytes(vec![]);
        reply.status = 302;
        reply.headers.push(("Location".into(), location.into()));
        reply
    }
    fn slow(bytes: Vec<u8>) -> Self {
        let mut reply = Self::bytes(bytes);
        reply.delay = Duration::from_millis(60);
        reply
    }
}
struct LocalServer {
    base: String,
    hits: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}
impl LocalServer {
    async fn start(routes: HashMap<String, Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let task_hits = hits.clone();
        let routes = Arc::new(routes);
        let task = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    incoming = listener.accept() => {
                        let Ok((socket, _)) = incoming else { break; };
                        clients.spawn(serve_client(socket, routes.clone(), task_hits.clone()));
                    },
                    _ = clients.join_next(), if !clients.is_empty() => {},
                }
            }
        });
        Self { base, hits, task }
    }
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
    fn count(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }
}
impl Drop for LocalServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn serve_client(
    mut socket: TcpStream,
    routes: Arc<HashMap<String, Reply>>,
    hits: Arc<AtomicUsize>,
) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_secs(3), socket.read(&mut buffer)).await
        else {
            return;
        };
        if n == 0 || request.len() + n > 8192 {
            return;
        }
        request.extend_from_slice(&buffer[..n]);
    }
    hits.fetch_add(1, Ordering::Relaxed);
    let line = String::from_utf8_lossy(&request);
    let path = line
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .unwrap_or("/");
    let fallback = Reply {
        status: 404,
        ..Reply::bytes(b"not released".to_vec())
    };
    let reply = routes.get(path).unwrap_or(&fallback);
    let mut header = format!(
        "HTTP/1.1 {} test\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (key, value) in &reply.headers {
        header.push_str(&format!("{key}: {value}\r\n"));
    }
    header.push_str("\r\n");
    if socket.write_all(header.as_bytes()).await.is_err() {
        return;
    }
    for chunk in reply.body.chunks(reply.chunk_size) {
        if socket.write_all(chunk).await.is_err() {
            return;
        }
        if !reply.delay.is_zero() {
            tokio::time::sleep(reply.delay).await;
        }
    }
    let _ = socket.shutdown().await;
}

#[test]
fn settings_default_and_camel_case_are_backward_compatible() {
    let settings: UpdaterSettings = serde_json::from_str("{}").unwrap();
    assert!(settings.auto_check_on_startup);
    assert_eq!(settings.mirror_mode, "gh-proxy");
    assert_eq!(settings.repo, DEFAULT_REPO);
    assert!(!settings.silent_install);
    let value = serde_json::to_value(&settings).unwrap();
    assert_eq!(value["customManifestUrl"], "");
    assert_eq!(value["autoCheckOnStartup"], true);
}

#[test]
fn semver_order_not_lexicographic_and_build_does_not_change_precedence() {
    assert!(parse_version("1.0.0")
        .unwrap()
        .cmp_precedence(&parse_version("1.1.0").unwrap())
        .is_lt());
    assert!(parse_version("1.1.0")
        .unwrap()
        .cmp_precedence(&parse_version("1.1.0").unwrap())
        .is_eq());
    assert!(parse_version("1.10.0")
        .unwrap()
        .cmp_precedence(&parse_version("1.2.0").unwrap())
        .is_gt());
    assert!(parse_version("v1.2.0-rc.1")
        .unwrap()
        .cmp_precedence(&parse_version("1.2.0").unwrap())
        .is_lt());
    assert!(parse_version("1.2.0+build.1")
        .unwrap()
        .cmp_precedence(&parse_version("1.2.0+build.9").unwrap())
        .is_eq());
    for bad in [
        "../1.2.3",
        "1.2.3/evil",
        "1.2",
        "1.2.3 ",
        "1.2.3:evil",
        "v",
        "",
    ] {
        assert!(
            parse_version(bad).is_err(),
            "accepted invalid version {bad}"
        );
    }
    assert_eq!(
        safe_filename(&parse_version("1.2.3+build.7").unwrap(), InstallerKind::Msi),
        "VideoScan_1.2.3_build.7_setup.msi"
    );
}

#[test]
fn mirrors_are_idempotent_and_switch_without_double_wrapping() {
    let official = "https://github.com/acme/video/releases/download/v1.2.3/VideoScan_x64-setup.exe";
    let proxy = format!("https://gh-proxy.com/{official}");
    let net = format!("https://ghproxy.net/{official}");
    assert_eq!(mirror_url(official, "gh-proxy").unwrap(), proxy);
    assert_eq!(mirror_url(&proxy, "gh-proxy").unwrap(), proxy);
    assert_eq!(mirror_url(&proxy, "ghproxy-net").unwrap(), net);
    assert_eq!(mirror_url(&net, "official").unwrap(), official);
    assert_eq!(
        mirror_url(&format!("https://gh-proxy.com/{net}"), "ghproxy-net").unwrap(),
        net
    );
    assert_eq!(mirror_url(&net, "custom").unwrap(), net);
    assert_eq!(
        mirror_url(&format!("https://gh-proxy.com/{net}"), "custom").unwrap(),
        proxy
    );
    let custom = "https://updates.example.com/VideoScan.msi?channel=stable";
    for mode in ["official", "gh-proxy", "ghproxy-net", "custom"] {
        assert_eq!(mirror_url(custom, mode).unwrap(), custom);
    }
    assert_eq!(
        mirror_url(
            "https://api.github.com/repos/acme/video/releases/latest",
            "gh-proxy"
        )
        .unwrap(),
        "https://api.github.com/repos/acme/video/releases/latest"
    );
    assert!(mirror_url(official, "unknown").is_err());
    assert!(mirror_url(
        "https://gh-proxy.com/http://example.com/setup.exe",
        "official"
    )
    .is_err());
    assert!(mirror_url(
        "https://ghproxy.net/https://user:pass@github.com/setup.exe",
        "custom"
    )
    .is_err());
}

#[test]
fn unsafe_urls_and_numeric_loopback_aliases_are_rejected() {
    for good in [
        "https://example.com/latest.json",
        "http://127.0.0.1:7788/latest.json",
        "http://localhost/latest.json",
        "http://[::1]:7788/setup.msi",
    ] {
        assert!(
            validate_update_url(good).is_ok(),
            "rejected safe URL {good}"
        );
    }
    for bad in [
        "http://example.com/latest.json",
        "http://127.0.0.2/setup.exe",
        "http://127.1/setup.exe",
        "http://2130706433/setup.exe",
        "http://0x7f000001/setup.exe",
        "http://0177.0.0.1/setup.exe",
        "http://localhost.evil.test/setup.exe",
        "http://localhost./setup.exe",
        "http://[::ffff:127.0.0.1]/setup.exe",
        "https://user:pass@example.com/setup.exe",
        "https://@example.com/setup.exe",
        "http://localhost@evil.test/setup.exe",
        "https://example.com\\@localhost/setup.exe",
        "file:///C:/setup.exe",
        "ftp://example.com/setup.exe",
        "data:application/json,{}",
        "https://example.com/#secret",
        " https://example.com/",
        "https://example.com/\n",
    ] {
        assert!(
            validate_update_url(bad).is_err(),
            "accepted unsafe URL {bad}"
        );
    }
    let current = Url::parse("http://127.0.0.1:1122/manifest.json").unwrap();
    assert!(redirect_url(&current, "http://127.1:1122/setup.exe").is_err());
    assert!(redirect_url(&current, "http:127.1:1122/setup.exe").is_err());
    assert!(redirect_url(&current, "//2130706433:1122/setup.exe").is_err());
    assert!(redirect_url(&current, "//user:pass@localhost/setup.exe").is_err());
    assert_eq!(
        redirect_url(&current, "/safe/setup.exe").unwrap().path(),
        "/safe/setup.exe"
    );
}

#[test]
fn strict_repo_and_manifest_validation() {
    for repo in ["acme/video-scan", "a/.github", "acme/VideoScan_1.1"] {
        validate_repo(repo).unwrap();
    }
    for bad in [
        "https://github.com/a/b",
        "a/b/c",
        "a/..",
        "../b",
        "a/b?token=1",
        "a/b#latest",
        "a/",
        "/b",
        "-a/b",
        "a--b/c",
        "a/b ",
        "a/b%2fc",
    ] {
        assert!(validate_repo(bad).is_err(), "{bad}");
    }
    let manifest = json!({"version":"v1.10.0", "pubDate":"2026-12-01T12:00:00Z", "notes":"real release notes",
        "windowsX64":{"url":"https://example.com/VideoScan.msi", "sha256":"AB".repeat(32), "sizeBytes":123}});
    let release = parse_release(&serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(release.version, "1.10.0");
    assert_eq!(release.sha256, Some("ab".repeat(32)));
    assert_eq!(release.size_bytes, Some(123));
    for sha in [
        String::new(),
        "optional-64-hex-sha256".to_owned(),
        "z".repeat(64),
    ] {
        assert!(normalize_sha256(Some(&sha)).is_err());
    }
    assert!(parse_release(
        br#"{"version":"1.2.3","windowsX64":{"url":"http://remote.test/setup.exe"}}"#
    )
    .is_err());
    assert!(parse_release(
        br#"{"version":"1.2.3","windowsX64":{"url":"https://safe.test/setup.zip"}}"#
    )
    .is_err());
}

#[test]
fn github_releases_select_x64_exe_or_msi_and_api_digest() {
    let sha = "12".repeat(32);
    let release = json!({"tag_name":"v1.10.0", "body":"GitHub notes", "published_at":"2026-12-01T00:00:00Z",
    "assets":[
        {"name":"VideoScan_arm64-setup.exe", "browser_download_url":"https://example.com/arm-setup.exe"},
        {"name":"VideoScan_x64.msi", "browser_download_url":"https://example.com/x64.msi", "size":44},
        {"name":"VideoScan_x64-setup.exe.sig", "browser_download_url":"https://example.com/setup.exe.sig"},
        {"name":"VideoScan_x64-setup.exe", "browser_download_url":"https://example.com/x64-setup.exe", "size":42, "digest":format!("sha256:{sha}")}
    ]});
    let parsed = parse_release(&serde_json::to_vec(&release).unwrap()).unwrap();
    assert!(parsed.url.ends_with("x64-setup.exe"));
    assert_eq!(parsed.sha256.as_deref(), Some(sha.as_str()));
    let msi = json!({"tag_name":"v1.2.3", "assets":[
        {"name":"VideoScan_x64.msi", "browser_download_url":"https://example.com/update.msi", "size":88}
    ]});
    assert!(parse_release(&serde_json::to_vec(&msi).unwrap())
        .unwrap()
        .url
        .ends_with(".msi"));
    let no_windows = json!({"tag_name":"v1.2.3", "assets":[
        {"name":"video.tar.gz", "browser_download_url":"https://example.com/video.tar.gz"}
    ]});
    assert!(parse_release(&serde_json::to_vec(&no_windows).unwrap())
        .unwrap_err()
        .to_string()
        .contains("尚未提供"));
}

#[tokio::test]
async fn local_http_manifest_and_relative_redirect_are_supported() {
    let (_dir, manager) = manager_fixture();
    let manifest = json!({"version":"1.10.0", "notes":"local fixture, not an executed installer",
        "windowsX64":{"url":"https://cdn.example.com/VideoScan_1.10.0_x64-setup.exe", "sha256":"ab".repeat(32), "sizeBytes":456}});
    let server = LocalServer::start(HashMap::from([
        ("/start".into(), Reply::redirect("/latest.json")),
        ("/latest.json".into(), Reply::json(manifest)),
    ]))
    .await;
    let result = manager
        .check(Some("custom".into()), Some(server.url("/start")))
        .await
        .unwrap();
    assert_eq!(result.latest_version, "1.10.0");
    assert!(result.has_update);
    assert_eq!(result.current_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(result.mirror_url, result.download_url);
    assert_eq!(result.size_bytes, Some(456));
    assert!(result.downloaded_path.is_none());
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn placeholder_and_404_are_not_reported_as_latest() {
    let (_dir, manager) = manager_fixture();
    // The placeholder repo is a SILENT not_configured result — never an error that
    // would land in the diagnostic error_logs and fake-pollute the report.
    let placeholder = manager.check(None, None).await.unwrap();
    assert_eq!(placeholder.status, "not_configured");
    assert!(!placeholder.has_update);
    let logged = manager
        .store
        .with_connection(|conn| {
            Ok(conn.query_row("SELECT COUNT(*) FROM error_logs", [], |row| {
                row.get::<_, i64>(0)
            })?)
        })
        .unwrap();
    assert_eq!(logged, 0, "占位仓库静默跳过绝不写入 error_logs");
    let server = LocalServer::start(HashMap::new()).await;
    let not_found = manager
        .check(Some("official".into()), Some(server.url("/missing.json")))
        .await
        .unwrap_err();
    let message = format!("{not_found:#}");
    assert!(message.contains("404"));
    assert!(message.contains("不代表已是最新"));
}

#[tokio::test]
async fn each_redirect_is_checked_and_unsafe_hop_is_never_requested() {
    let (_dir, manager) = manager_fixture();
    let server = LocalServer::start(HashMap::from([
        (
            "/latest.json".into(),
            Reply::redirect("http://example.com/not-safe.json"),
        ),
        (
            "/setup.exe".into(),
            Reply::redirect("http://user:pass@localhost/evil.exe"),
        ),
        ("/loop.json".into(), Reply::redirect("/loop.json")),
    ]))
    .await;
    assert!(manager
        .check(Some("custom".into()), Some(server.url("/latest.json")))
        .await
        .is_err());
    assert_eq!(server.count(), 1);
    assert!(manager
        .download(server.url("/setup.exe"), "1.2.3".into(), None)
        .await
        .is_err());
    assert_eq!(server.count(), 2);
    assert_no_temporary_files(&manager);
    let error = manager
        .check(Some("custom".into()), Some(server.url("/loop.json")))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("重定向"));
    assert_eq!(server.count(), 2 + MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn stream_download_progress_cache_and_prepare_are_receipt_bound() {
    let (_dir, manager) = manager_fixture();
    let bytes = vec![0x5au8; 768 * 1024];
    let sha = digest(&bytes);
    let server = LocalServer::start(HashMap::from([(
        "/VideoScan_x64-setup.exe".into(),
        Reply::bytes(bytes.clone()),
    )]))
    .await;
    let events = Arc::new(Mutex::new(Vec::<UpdateDownloadProgress>::new()));
    let observed = events.clone();
    manager.set_progress_callback(Some(Arc::new(move |event| {
        observed.lock().unwrap().push(event);
    })));
    let url = server.url("/VideoScan_x64-setup.exe");
    let path = manager
        .download(url.clone(), "1.10.0".into(), Some(sha.clone()))
        .await
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        Path::new(&path).parent(),
        Some(manager.store.data_dir().join("updates").as_path())
    );
    assert!(path.ends_with("VideoScan_1.10.0_setup.exe"));
    assert_eq!(server.count(), 1);
    let prepared = manager.prepare_install(&path).await.unwrap();
    assert_eq!(prepared.path(), Path::new(&path));
    assert_eq!(prepared.receipt.computed_sha256, sha);
    assert_eq!(
        prepared.receipt.expected_sha256.as_deref(),
        Some(sha.as_str())
    );
    drop(prepared); // release the intentionally non-sharing Windows file lock
    let reused = manager
        .download(url, "1.10.0".into(), Some(sha))
        .await
        .unwrap();
    assert_eq!(reused, path);
    assert_eq!(server.count(), 1, "verified cache must not re-download");
    assert_no_temporary_files(&manager);
    assert!(!manager.has_active());
    assert!(!manager.cancel_download());
    let events = events.lock().unwrap();
    assert!(events.iter().any(|e| e.stage == "downloading"));
    assert!(events.iter().any(|e| e.stage == "verifying"));
    let ready = events.iter().find(|e| e.stage == "ready").unwrap();
    assert_eq!(ready.downloaded_bytes, bytes.len() as u64);
    assert_eq!(ready.percent, 100.0);
    assert!(ready.speed_bps.is_finite());
}

#[tokio::test]
async fn hash_mismatch_deletes_tmp_never_publishes_and_reports_diagnostic_error() {
    let (_dir, manager) = manager_fixture();
    let server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(b"inert bytes, not an installer".to_vec()),
    )]))
    .await;
    let errors = Arc::new(Mutex::new(Vec::new()));
    let recorded = errors.clone();
    manager.set_error_callback(Some(Arc::new(move |error| {
        recorded.lock().unwrap().push(error);
    })));
    let error = manager
        .download(
            server.url("/setup.exe"),
            "1.2.3".into(),
            Some("00".repeat(32)),
        )
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("SHA-256 不匹配"));
    assert_no_temporary_files(&manager);
    assert_eq!(
        fs::read_dir(manager.store.data_dir().join("updates"))
            .unwrap()
            .count(),
        0
    );
    assert!(manager.receipts.lock().unwrap().is_empty());
    assert!(errors.lock().unwrap().iter().any(|e| e.contains("SHA-256")));
    assert!(!manager.has_active());
}

#[tokio::test]
async fn local_stream_cancel_cleans_tmp_and_a_new_download_can_start() {
    let (_dir, manager) = manager_fixture();
    let server = LocalServer::start(HashMap::from([
        (
            "/slow-setup.exe".into(),
            Reply::slow(vec![0x31; 2 * 1024 * 1024]),
        ),
        (
            "/quick-setup.exe".into(),
            Reply::bytes(b"safe inert fixture".to_vec()),
        ),
    ]))
    .await;
    let weak = Arc::downgrade(&manager);
    let did_cancel = Arc::new(AtomicBool::new(false));
    let cancelled = did_cancel.clone();
    manager.set_progress_callback(Some(Arc::new(move |event| {
        if event.stage == "downloading" && event.downloaded_bytes >= PROGRESS_BYTES {
            let manager = weak.upgrade().unwrap();
            assert!(manager.has_active());
            assert!(manager.cancel_download());
            cancelled.store(true, Ordering::Release);
        }
    })));
    let result = tokio::time::timeout(
        Duration::from_secs(6),
        manager.download(server.url("/slow-setup.exe"), "1.2.3".into(), None),
    )
    .await
    .unwrap();
    assert!(format!("{:#}", result.unwrap_err()).contains("取消"));
    assert!(did_cancel.load(Ordering::Acquire));
    assert_no_temporary_files(&manager);
    assert!(manager.receipts.lock().unwrap().is_empty());
    assert_eq!(
        fs::read_dir(manager.store.data_dir().join("updates"))
            .unwrap()
            .count(),
        0
    );
    manager.set_progress_callback(None);
    assert!(!manager.has_active());
    assert!(!manager.cancel_download());
    let path = manager
        .download(server.url("/quick-setup.exe"), "1.2.4".into(), None)
        .await
        .unwrap();
    assert!(manager.prepare_install(&path).await.is_ok());
}

#[tokio::test]
async fn arbitrary_installer_paths_and_forged_disk_receipts_are_rejected() {
    let (dir, manager) = manager_fixture();
    let area = UpdateArea::open(&manager.store.data_dir()).unwrap();
    let placed = area.path("VideoScan_1.2.3_setup.exe").unwrap();
    fs::write(&placed, b"placed here without a successful download").unwrap();
    fs::write(
        area.path("VideoScan_1.2.3_setup.exe.receipt.json").unwrap(),
        br#"{"computedSha256":"forged","expectedSha256":null}"#,
    )
    .unwrap();
    let error = manager
        .prepare_install(placed.to_str().unwrap())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("receipt"));
    let outside = dir.0.join("arbitrary.exe");
    fs::write(&outside, b"never launch this").unwrap();
    for path in [
        outside,
        PathBuf::from("VideoScan_1.2.3_setup.exe"),
        area.root
            .join("sub")
            .join("..")
            .join("VideoScan_1.2.3_setup.exe"),
    ] {
        assert!(manager
            .prepare_install(path.to_str().unwrap())
            .await
            .is_err());
    }
}

#[tokio::test]
async fn no_manifest_hash_still_requires_receipt_and_rejects_same_size_tampering() {
    let (_dir, manager) = manager_fixture();
    let original = b"original inert payload".to_vec();
    let server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(original.clone()),
    )]))
    .await;
    let path = manager
        .download(server.url("/setup.exe"), "1.2.3".into(), None)
        .await
        .unwrap();
    let verified = manager.prepare_install(&path).await.unwrap();
    assert!(verified.receipt.expected_sha256.is_none());
    assert_eq!(verified.receipt.computed_sha256, digest(&original));
    drop(verified);
    fs::write(&path, vec![b'X'; original.len()]).unwrap();
    let error = manager.prepare_install(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("receipt 不一致"));
    assert!(manager.receipts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn corrupted_cached_download_is_rehashed_and_fetched_again() {
    let (_dir, manager) = manager_fixture();
    let original = b"verified fixture bytes".to_vec();
    let server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(original.clone()),
    )]))
    .await;
    let url = server.url("/setup.exe");
    let path = manager
        .download(url.clone(), "1.2.3".into(), Some(digest(&original)))
        .await
        .unwrap();
    assert_eq!(server.count(), 1);
    fs::write(&path, vec![b'!'; original.len()]).unwrap();
    let second = manager
        .download(url, "1.2.3".into(), Some(digest(&original)))
        .await
        .unwrap();
    assert_eq!(second, path);
    assert_eq!(server.count(), 2, "tampered cache was incorrectly reused");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(manager.prepare_install(&path).await.is_ok());
    assert_no_temporary_files(&manager);
}

#[tokio::test]
async fn check_only_advertises_cache_after_rehash_and_rejects_tampering() {
    let (_dir, manager) = manager_fixture();
    let bytes = b"local HTTP cached fixture".to_vec();
    let installer_server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(bytes.clone()),
    )]))
    .await;
    let installer_url = installer_server.url("/setup.exe");
    let manifest = Reply::json(json!({"version":"1.10.0", "windowsX64":{
        "url":installer_url, "sha256":digest(&bytes), "sizeBytes":bytes.len()}}));
    let manifest_server =
        LocalServer::start(HashMap::from([("/latest.json".into(), manifest)])).await;
    let path = manager
        .download(installer_url, "1.10.0".into(), Some(digest(&bytes)))
        .await
        .unwrap();
    let checked = manager
        .check(
            Some("custom".into()),
            Some(manifest_server.url("/latest.json")),
        )
        .await
        .unwrap();
    assert_eq!(checked.downloaded_path.as_deref(), Some(path.as_str()));
    fs::write(&path, vec![0x42; bytes.len()]).unwrap();
    let error = manager
        .check(
            Some("custom".into()),
            Some(manifest_server.url("/latest.json")),
        )
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("安全校验失败"));
    assert!(manager.prepare_install(&path).await.is_err());
}

#[tokio::test]
async fn restart_cannot_turn_a_disk_file_into_a_trusted_receipt() {
    let (_dir, manager) = manager_fixture();
    let bytes = b"requires session receipt".to_vec();
    let server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(bytes.clone()),
    )]))
    .await;
    let url = server.url("/setup.exe");
    let path = manager
        .download(url.clone(), "1.2.3".into(), Some(digest(&bytes)))
        .await
        .unwrap();
    let next_manager = UpdaterManager::new(manager.store.clone(), None);
    assert!(next_manager.prepare_install(&path).await.is_err());
    let redownloaded = next_manager
        .download(url, "1.2.3".into(), Some(digest(&bytes)))
        .await
        .unwrap();
    assert_eq!(redownloaded, path);
    assert_eq!(server.count(), 2);
    assert!(next_manager.prepare_install(&path).await.is_ok());
}

#[tokio::test]
async fn local_msi_cache_upgrades_expected_sha_and_rejects_a_changed_manifest_hash() {
    let (_dir, manager) = manager_fixture();
    let bytes = b"inert MSI fixture - never executed".to_vec();
    let sha = digest(&bytes);
    let server = LocalServer::start(HashMap::from([(
        "/package.msi".into(),
        Reply::bytes(bytes.clone()),
    )]))
    .await;
    let url = server.url("/package.msi");
    let path = manager
        .download(url.clone(), "1.2.3".into(), None)
        .await
        .unwrap();
    assert!(path.ends_with("VideoScan_1.2.3_setup.msi"));
    let cached = manager
        .download(url.clone(), "1.2.3".into(), Some(sha.clone()))
        .await
        .unwrap();
    assert_eq!(cached, path);
    assert_eq!(server.count(), 1);
    let prepared = manager.prepare_install(&path).await.unwrap();
    assert_eq!(prepared.receipt.kind, InstallerKind::Msi);
    assert_eq!(
        prepared.receipt.expected_sha256.as_deref(),
        Some(sha.as_str())
    );
    drop(prepared);
    let mismatch = manager
        .download(url, "1.2.3".into(), Some("00".repeat(32)))
        .await
        .unwrap_err();
    assert!(format!("{mismatch:#}").contains("SHA-256"));
    assert_eq!(server.count(), 2);
    assert_no_temporary_files(&manager);
    assert!(
        manager.prepare_install(&path).await.is_err(),
        "stale cache receipt must be invalidated"
    );
}

#[test]
fn msi_and_nsis_arguments_are_separate_safe_argv_without_shell_execution() {
    let path = Path::new(r"C:\data updates\VideoScan & test.msi");
    let display = |args: Vec<std::ffi::OsString>| {
        args.into_iter()
            .map(|s| s.into_string().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        display(installer_arguments(InstallerKind::Exe, path, false)),
        Vec::<String>::new()
    );
    assert_eq!(
        display(installer_arguments(InstallerKind::Exe, path, true)),
        ["/S"]
    );
    assert_eq!(
        display(installer_arguments(InstallerKind::Msi, path, false)),
        vec!["/i", path.to_str().unwrap(), "/norestart"]
    );
    assert_eq!(
        display(installer_arguments(InstallerKind::Msi, path, true)),
        vec!["/i", path.to_str().unwrap(), "/norestart", "/qn"]
    );
}

#[tokio::test]
async fn has_active_reports_operation_and_download_but_does_not_cancel_idle() {
    let (_dir, manager) = manager_fixture();
    assert!(!manager.has_active());
    let operation = manager.operation.lock().await;
    assert!(manager.has_active());
    assert!(!manager.cancel_download());
    drop(operation);
    assert!(!manager.has_active());
    *manager.active_download.lock().unwrap() = Some(CancellationToken::new());
    assert!(manager.has_active());
    assert!(manager.cancel_download());
    *manager.active_download.lock().unwrap() = None;
    assert!(!manager.has_active());
}

#[tokio::test]
async fn hardlinked_installer_is_rejected_even_when_hash_matches_receipt() {
    let (dir, manager) = manager_fixture();
    let bytes = b"matching bytes do not authorize hardlinks".to_vec();
    let server = LocalServer::start(HashMap::from([(
        "/setup.exe".into(),
        Reply::bytes(bytes.clone()),
    )]))
    .await;
    let path = manager
        .download(
            server.url("/setup.exe"),
            "1.2.3".into(),
            Some(digest(&bytes)),
        )
        .await
        .unwrap();
    let outside = dir.0.join("outside.exe");
    fs::write(&outside, &bytes).unwrap();
    fs::remove_file(&path).unwrap();
    fs::hard_link(&outside, &path).unwrap();
    let error = manager.prepare_install(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("硬链接"));
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_updates_directory_never_writes_outside_data_root() {
    use std::os::unix::fs::symlink;
    let (_dir, manager) = manager_fixture();
    let outside = TestDir::new();
    symlink(&outside.0, manager.store.data_dir().join("updates")).unwrap();
    let server = LocalServer::start(HashMap::new()).await;
    let error = manager
        .download(server.url("/setup.exe"), "1.2.3".into(), None)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("符号链接"));
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
    assert_eq!(server.count(), 0);
}

#[cfg(windows)]
#[tokio::test]
async fn junction_updates_directory_never_writes_outside_data_root() {
    // mklink /J is a directory-junction fixture, not an installer, and needs no
    // developer-mode symlink privilege. No test invokes VerifiedInstaller::spawn_installer.
    let (_dir, manager) = manager_fixture();
    let outside = TestDir::new();
    let link = manager.store.data_dir().join("updates");
    let shell_path = |path: &Path| {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    let result = Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(shell_path(&link))
        .arg(shell_path(&outside.0))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "junction fixture failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let server = LocalServer::start(HashMap::new()).await;
    let error = manager
        .download(server.url("/setup.exe"), "1.2.3".into(), None)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("reparse"));
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
    assert_eq!(server.count(), 0);
    fs::remove_dir(&link).unwrap();
}
