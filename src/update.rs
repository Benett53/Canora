//! Updates from GitHub releases.
//!
//! Update checks. It asks GitHub for the latest release
//! at most once a day (switchable in the settings) and otherwise only when the
//! user presses the button.
//!
//! Nothing is installed unless three checks pass: `SHA256SUMS` must carry a valid
//! minisign signature from the key compiled into this program, that signature
//! must have been made for the announced version, and the downloaded file must
//! match its line in the list. A checksum on its own only catches broken
//! downloads; the signature stops a replaced release, and the version in it
//! stops an old release passed off as a new one.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

const REPO: &str = "Benett53/Canora";
/// minisign public key of the release pipeline (`MINISIGN_SECRET_KEY` secret).
const PUBLIC_KEY: &str = "RWRCAfIU7Fcq5UoBv0xK8jjah7k2iQgVmOl+/MAb6Q53GsCG457T/Oms";
const SUMS: &str = "SHA256SUMS";
const SIGNATURE: &str = "SHA256SUMS.minisig";
/// How long a check counts as recent.
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Far more than any release needs.
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub assets: Vec<Asset>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

#[derive(Debug, Clone, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// Bytes received and expected size, if known.
    Downloading(u64, Option<u64>),
    /// The new version is being installed; the program is about to quit.
    Installing,
    Failed(String),
}

/// Shared between the UI and the worker threads.
#[derive(Clone)]
pub struct Updater {
    status: Arc<Mutex<Status>>,
    /// Unix time of the last successful check, `0` if never.
    last_check: Arc<Mutex<u64>>,
    automatic: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    /// Set once an installer or replacement has been started.
    restart: Arc<AtomicBool>,
}

impl Updater {
    /// Starts the background loop that checks once a day while `automatic` is on.
    pub fn new<F>(automatic: bool, last_check: u64, wake: F) -> Self
    where
        F: Fn() + Send + Clone + 'static,
    {
        cleanup_downloads();

        let updater = Self {
            status: Arc::default(),
            last_check: Arc::new(Mutex::new(last_check)),
            automatic: Arc::new(AtomicBool::new(automatic)),
            busy: Arc::default(),
            restart: Arc::default(),
        };

        let background = updater.clone();
        let _ = std::thread::Builder::new()
            .name("canora-update-timer".into())
            .spawn(move || {
                // A short delay keeps the check away from startup work.
                std::thread::sleep(Duration::from_secs(20));
                loop {
                    if background.automatic.load(Ordering::Relaxed) && background.check_due() {
                        background.check(wake.clone());
                    }
                    std::thread::sleep(Duration::from_secs(60 * 60));
                }
            });

        updater
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn last_check(&self) -> u64 {
        self.last_check.lock().map(|t| *t).unwrap_or(0)
    }

    pub fn set_automatic(&self, on: bool) {
        self.automatic.store(on, Ordering::Relaxed);
    }

    /// The newer release, if one was found.
    pub fn available(&self) -> Option<Release> {
        match self.status() {
            Status::Available(release) => Some(release),
            _ => None,
        }
    }

    /// An installer was started and the program should quit.
    pub fn wants_exit(&self) -> bool {
        self.restart.load(Ordering::Relaxed)
    }

    fn check_due(&self) -> bool {
        now().saturating_sub(self.last_check()) >= CHECK_INTERVAL.as_secs()
    }

    fn set(&self, status: Status) {
        if let Ok(mut current) = self.status.lock() {
            *current = status;
        }
    }

    /// Ask GitHub for the latest release on a worker thread.
    pub fn check<F: Fn() + Send + 'static>(&self, wake: F) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.clone();
        self.set(Status::Checking);
        wake();
        std::thread::spawn(move || {
            let status = match latest_release() {
                Ok(release) if is_newer(&release.version, CURRENT_VERSION) => {
                    Status::Available(release)
                }
                Ok(_) => Status::UpToDate,
                Err(error) => Status::Failed(format!("Update check failed: {error}")),
            };
            if !matches!(status, Status::Failed(_))
                && let Ok(mut last) = this.last_check.lock()
            {
                *last = now();
            }
            this.set(status);
            this.busy.store(false, Ordering::Release);
            wake();
        });
    }

    /// Download, verify and start installing `release` on a worker thread.
    pub fn install<F: Fn() + Send + Clone + 'static>(&self, release: Release, wake: F) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.clone();
        self.set(Status::Downloading(0, None));
        wake();
        std::thread::spawn(move || {
            let progress = {
                let this = this.clone();
                let wake = wake.clone();
                move |received, total| {
                    this.set(Status::Downloading(received, total));
                    wake();
                }
            };
            match download_and_install(&release, progress) {
                Ok(()) => {
                    this.set(Status::Installing);
                    this.restart.store(true, Ordering::Release);
                }
                Err(error) => this.set(Status::Failed(format!("Update failed: {error}"))),
            }
            this.busy.store(false, Ordering::Release);
            wake();
        });
    }
}

type Result<T> = std::result::Result<T, String>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn agent() -> ureq::Agent {
    crate::source::agent(true)
}

fn latest_release() -> Result<Release> {
    #[derive(serde::Deserialize)]
    struct ApiAsset {
        name: String,
        browser_download_url: String,
    }
    #[derive(serde::Deserialize)]
    struct ApiRelease {
        tag_name: String,
        assets: Vec<ApiAsset>,
    }

    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let text = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let api: ApiRelease = serde_json::from_str(&text).map_err(|e| e.to_string())?;

    let version = api.tag_name.trim_start_matches('v').to_string();
    if !is_plain_version(&version) {
        return Err(format!("unexpected version \u{201c}{version}\u{201d}"));
    }
    Ok(Release {
        version,
        assets: api
            .assets
            .into_iter()
            .map(|a| Asset {
                name: a.name,
                url: a.browser_download_url,
            })
            .collect(),
    })
}

/// Three numbers and nothing else. The version becomes part of a path.
fn is_plain_version(version: &str) -> bool {
    version.split('.').count() == 3
        && version
            .split('.')
            .all(|n| (1..=6).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `1.10.0` is newer than `1.9.3`. Anything that does not parse is not newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fn parse(version: &str) -> Option<(u64, u64, u64)> {
        let core = version.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
        Some((
            parts.next()??,
            parts.next()??,
            parts.next().unwrap_or(Some(0))?,
        ))
    }
    match (parse(candidate), parse(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn fetch_text(url: &str) -> Result<String> {
    agent()
        .get(url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// The checksum list, but only if its signature is valid.
fn verified_sums(release: &Release) -> Result<String> {
    let sums_asset = release
        .asset(SUMS)
        .ok_or("the release has no checksum list")?;
    let sig_asset = release
        .asset(SIGNATURE)
        .ok_or("the release is not signed")?;
    let sums = fetch_text(&sums_asset.url)?;
    let signature = fetch_text(&sig_asset.url)?;
    verify_signature(sums.as_bytes(), &signature, &release.version)?;
    Ok(sums)
}

/// The release pipeline signs "Canora v1.2.3" along with the list.
fn verify_signature(data: &[u8], signature: &str, version: &str) -> Result<()> {
    let key = minisign_verify::PublicKey::from_base64(PUBLIC_KEY).map_err(|e| e.to_string())?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| e.to_string())?;
    key.verify(data, &signature, false)
        .map_err(|_| "the signature of the checksum list is not valid".to_string())?;
    if signature.trusted_comment() != format!("Canora v{version}") {
        return Err("the release was signed for another version".into());
    }
    Ok(())
}

/// The expected SHA-256 of `name` in a `sha256sum` style list.
fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name).then(|| hash.to_ascii_lowercase())
    })
}

/// A new folder in the temporary directory that only this user can open.
///
/// `/tmp` is writable by every account. With a fixed name another user could
/// prepare the folder and swap the download between the checksum check and
/// the installation. The folder must not exist yet, so one prepared by
/// someone else is never used.
fn private_temp_dir(prefix: &str) -> std::io::Result<std::path::PathBuf> {
    use std::hash::{BuildHasher as _, Hasher as _};

    let base = std::env::temp_dir();
    for attempt in 0..8u32 {
        // Each `RandomState` is seeded by the system. The name only has to be
        // unlikely to exist: creating the folder fails if it does.
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(attempt);
        let dir = base.join(format!("{prefix}{:016x}", hasher.finish()));
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

/// Stream `url` into `dest`, returning the SHA-256 of what was written.
fn download(url: &str, dest: &Path, progress: &impl Fn(u64, Option<u64>)) -> Result<String> {
    let response = agent().get(url).call().map_err(|e| e.to_string())?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create_new(dest).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut received = 0u64;
    let mut reported = 0u64;
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        received += n as u64;
        if received > MAX_DOWNLOAD {
            return Err("the download is larger than expected".into());
        }
        if received - reported > 256 * 1024 {
            reported = received;
            progress(received, total);
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download the right file for this copy, check it, and hand over to it.
fn download_and_install(release: &Release, progress: impl Fn(u64, Option<u64>)) -> Result<()> {
    let asset = release
        .asset(LINUX_ASSET)
        .ok_or_else(|| format!("{LINUX_ASSET} is missing from the release"))?;
    let sums = verified_sums(release)?;
    let expected = expected_hash(&sums, LINUX_ASSET)
        .ok_or_else(|| format!("{LINUX_ASSET} is not in the checksum list"))?;

    // A private, newly created folder: nobody else can swap the download
    // between the checksum check and the installation.
    let dir = private_temp_dir(&format!("canora-update-{}-", release.version))
        .map_err(|e| e.to_string())?;
    let file = dir.join(LINUX_ASSET);
    let actual = download(&asset.url, &file, &progress)?;
    if actual != expected {
        let _ = std::fs::remove_file(&file);
        return Err("the downloaded file does not match its checksum".into());
    }

    replace_executable(&file)
}

// --- Canora specifics ---------------------------------------------------------

/// Release asset with the bare executable, used for updates. The tarball
/// next to it is for first installs.
pub const LINUX_ASSET: &str = "canora-linux-x86_64";

fn current_exe() -> Result<PathBuf> {
    std::env::current_exe().map_err(|e| e.to_string())
}

/// Swap the running executable for `new` and start the new one.
///
/// Linux allows replacing a running executable by renaming over it: the
/// process keeps the old file open. The new file is first copied next to the
/// old one, so the rename stays on one file system. Without write access to
/// the folder (a system-wide install) `pkexec` asks for the password.
fn replace_executable(new: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let exe = current_exe()?;
    let staged = exe.with_file_name(".canora.new");
    let local = std::fs::copy(new, &staged)
        .and_then(|_| std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)))
        .and_then(|_| std::fs::rename(&staged, &exe));

    if local.is_err() {
        let _ = std::fs::remove_file(&staged);
        let status = std::process::Command::new("pkexec")
            .arg("install")
            .arg("-m")
            .arg("755")
            .arg(new)
            .arg(&exe)
            .status()
            .map_err(|e| format!("pkexec: {e}"))?;
        if !status.success() {
            return Err("installation was not authorised".into());
        }
    }

    std::process::Command::new(&exe)
        .args(["--updated", "--show"])
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

const MENU_ENTRY: &str = include_str!("../packaging/linux/canora.desktop");

/// An update replaces the program only. This brings the menu entry the
/// installer made up to date, so that it offers what the new version can do.
pub fn refresh_menu_entry() {
    if let Ok(exe) = current_exe()
        && let Some(applications) = refresh_menu_entry_of(&exe)
    {
        // Missing on some systems; the entry still works, only later.
        let _ = std::process::Command::new("update-desktop-database")
            .arg("-q")
            .arg(applications)
            .status();
    }
}

/// The folder of the menu entry if it was changed.
fn refresh_menu_entry_of(exe: &Path) -> Option<PathBuf> {
    let applications = exe.parent()?.parent()?.join("share/applications");
    let entry = applications.join("canora.desktop");
    // One made by a package manager or by hand is left alone.
    let meta = std::fs::symlink_metadata(&entry).ok()?;
    let installed = applications.parent()?.join("canora/uninstall.sh");
    if !meta.is_file() || !installed.is_file() {
        return None;
    }
    if std::fs::read_to_string(&entry).ok()? == MENU_ENTRY {
        return None;
    }
    std::fs::write(&entry, MENU_ENTRY).ok()?;
    Some(applications)
}

/// Removes the downloaded files an earlier update left in the temp folder.
fn cleanup_downloads() {
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("canora-update-")
            {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_folder_is_new_and_private() {
        let first = private_temp_dir("update-test-").unwrap();
        let second = private_temp_dir("update-test-").unwrap();
        assert_ne!(first, second);
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&first).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = std::fs::remove_dir(&first);
        let _ = std::fs::remove_dir(&second);
    }

    #[test]
    fn the_menu_entry_follows_an_update() {
        let name = format!("canora-entry-{}", crate::config::random_hex(12));
        let root = std::env::temp_dir().join(name);
        let exe = root.join("bin/canora");
        let entry = root.join("share/applications/canora.desktop");
        for dir in ["bin", "share/applications", "share/canora"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        assert!(refresh_menu_entry_of(&exe).is_none());
        std::fs::write(&entry, "[Desktop Entry]\nExec=canora\n").unwrap();
        // Not from the installer.
        assert!(refresh_menu_entry_of(&exe).is_none());
        std::fs::write(root.join("share/canora/uninstall.sh"), "").unwrap();
        assert!(refresh_menu_entry_of(&exe).is_some());
        assert_eq!(std::fs::read_to_string(&entry).unwrap(), MENU_ENTRY);
        assert!(refresh_menu_entry_of(&exe).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.0"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("0.2.9", "0.3.0"));
        assert!(!is_newer("garbage", "0.3.0"));
        assert!(is_newer("0.3.1-rc1", "0.3.0"));
    }

    #[test]
    fn finds_hashes_in_both_sha256sum_formats() {
        let sums = "abc123  canora-linux-x86_64\nDEF456 *canora-linux-x86_64.tar.gz\n";
        assert_eq!(
            expected_hash(sums, "canora-linux-x86_64").as_deref(),
            Some("abc123")
        );
        assert_eq!(
            expected_hash(sums, "canora-linux-x86_64.tar.gz").as_deref(),
            Some("def456")
        );
        assert_eq!(expected_hash(sums, "other"), None);
    }

    /// From a published release, so this also proves `PUBLIC_KEY` matches.
    const SIGNED: &[u8] = b"9a604e6f07d4019a72038f93c85afe8b48d3964cb2f16424dbd1207939e7f871  canora-linux-x86_64.tar.gz\n\
        164604252af3da232d34f249f8cc1bedd7fe9bdabf5503653845039dd0e144d8  canora-linux-x86_64\n";
    const SIGNATURE_OF_SIGNED: &str = "untrusted comment: signature from rsign secret key
RURCAfIU7Fcq5bb2GPzT2Zlu9MjN5QPqBe3oZd9VHbxkECpjS7fC/s+XxaXPwqRO4BtAmSMJHE8zGjACtfojSCPyp5SvNzOeTAk=
trusted comment: Canora v0.6.0
24Lcsqt97jvLqeC98gO+g2OjiVsY7NTRXRxW3S/D0SKwwtGO4KHcxdzZQFJV7a3p/2yEuVx9KrgPTK45BWPIAA==
";

    #[test]
    fn accepts_a_release_signature() {
        assert!(verify_signature(SIGNED, SIGNATURE_OF_SIGNED, "0.6.0").is_ok());
    }

    #[test]
    fn rejects_an_old_release_under_a_new_version() {
        let error = verify_signature(SIGNED, SIGNATURE_OF_SIGNED, "9.0.0").unwrap_err();
        assert!(error.contains("another version"), "{error}");
    }

    #[test]
    fn versions_are_three_numbers() {
        assert!(is_plain_version("0.10.2"));
        for bad in ["1.2", "1.2.3-rc1", "1.2.3-/../../x", "1..3", "v1.2.3", ""] {
            assert!(!is_plain_version(bad), "{bad}");
        }
    }

    #[test]
    fn rejects_a_changed_list() {
        let changed = SIGNED.iter().map(|b| b ^ 1).collect::<Vec<u8>>();
        assert!(verify_signature(&changed, SIGNATURE_OF_SIGNED, "0.6.0").is_err());
    }

    #[test]
    fn rejects_a_signature_from_another_key() {
        let foreign = "untrusted comment: x\nRUQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3+ZpzLzK9U4NtGtZ8M5V6mK4Vq8UkXcX4XyF/0QSJ2wE=\ntrusted comment: x\nAAAA\n";
        assert!(verify_signature(b"data", foreign, "x").is_err());
    }
}
