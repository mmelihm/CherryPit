use crate::RootSession;
use reqwest::Client;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use updater_core::{PrivilegedCommand, RiskLevel, UpdateItem};

const CHERRYPIT_REPOSITORY: &str = "mmelihm/CherryPit";
const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubApp {
    pub repository: String,
    pub path: String,
    pub current_version: String,
    pub asset_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubAppUpdate {
    pub app: GithubApp,
    pub latest_version: String,
    pub asset_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubAppsCheck {
    pub updates: Vec<GithubAppUpdate>,
    pub errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    prerelease: bool,
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

fn data_file() -> Result<PathBuf, String> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| "HOME veya XDG_DATA_HOME tanımlı değil.".to_string())?;
    if !data_home.is_absolute() {
        return Err("XDG_DATA_HOME mutlak bir yol olmalı.".into());
    }
    Ok(data_home.join("cherrypit/github-apps.json"))
}

fn valid_repository(repository: &str) -> bool {
    let mut parts = repository.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(name) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && !owner.is_empty()
        && !name.is_empty()
        && name != "."
        && name != ".."
        && owner
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || character == '-'
                || character == '_'
                || character == '.'
        })
}

fn parse_release_version(tag: &str) -> Result<Version, String> {
    let normalized = tag.strip_prefix('v').unwrap_or(tag);
    Version::parse(normalized).map_err(|_| format!("Sürüm etiketi SemVer biçiminde değil: {tag}"))
}

fn architecture_label() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "x86_64"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "aarch64"
    }
    #[cfg(all(target_arch = "arm", target_abi = "eabihf"))]
    {
        "armv7"
    }
    #[cfg(all(target_arch = "powerpc64", target_endian = "little"))]
    {
        "powerpc64le"
    }
    #[cfg(target_arch = "s390x")]
    {
        "s390x"
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "arm", target_abi = "eabihf"),
        all(target_arch = "powerpc64", target_endian = "little"),
        target_arch = "s390x"
    )))]
    {
        std::env::consts::ARCH
    }
}

fn render_asset_name(template: &str, version: &str) -> Result<String, String> {
    let name = template
        .replace("{version}", version)
        .replace("{arch}", architecture_label());
    if name.is_empty()
        || name == template && (template.contains("{version}") || template.contains("{arch}"))
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err("GitHub varlık adı geçersiz.".into());
    }
    Ok(name)
}

fn client(timeout: std::time::Duration) -> Result<Client, String> {
    Client::builder()
        .user_agent(concat!("CherryPit/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
        .map_err(|error| error.to_string())
}

async fn latest_release(repository: &str) -> Result<GithubRelease, String> {
    if !valid_repository(repository) {
        return Err("Depo adresi owner/repo biçiminde olmalı.".into());
    }
    let response = client(std::time::Duration::from_secs(20))?
        .get(format!(
            "https://api.github.com/repos/{repository}/releases/latest"
        ))
        .send()
        .await
        .map_err(|error| format!("GitHub Releases'a bağlanılamadı: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "GitHub Releases isteği başarısız oldu: HTTP {}",
            response.status()
        ));
    }
    response
        .json::<GithubRelease>()
        .await
        .map_err(|error| format!("GitHub release yanıtı okunamadı: {error}"))
}

fn find_asset<'a>(
    release: &'a GithubRelease,
    asset_name: &str,
) -> Result<&'a GithubReleaseAsset, String> {
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| format!("Release içinde beklenen dosya bulunamadı: {asset_name}"))?;
    if asset.size == 0 || asset.size > MAX_ASSET_BYTES {
        return Err(format!(
            "Release dosyasının boyutu desteklenmiyor: {asset_name}"
        ));
    }
    let digest = asset
        .digest
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    if digest.is_none() {
        return Err(format!(
            "GitHub bu dosya için geçerli SHA-256 özeti sunmadı: {asset_name}"
        ));
    }
    if !asset
        .browser_download_url
        .starts_with("https://github.com/")
    {
        return Err("Release dosyasının indirme adresi GitHub HTTPS adresi değil.".into());
    }
    Ok(asset)
}

fn validate_asset_format(target: &Path, asset_name: &str) -> Result<(), String> {
    let target_is_appimage = target
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("appimage"));
    let lower_name = asset_name.to_ascii_lowercase();
    if target_is_appimage && !lower_name.ends_with(".appimage") {
        return Err("AppImage uygulaması için release varlığı .AppImage olmalı.".into());
    }
    if target_is_appimage {
        return Ok(());
    }
    if [
        ".appimage",
        ".tar",
        ".tar.gz",
        ".tgz",
        ".tar.xz",
        ".tar.zst",
        ".zip",
        ".7z",
        ".gz",
        ".xz",
        ".zst",
        ".bz2",
        ".deb",
        ".rpm",
        ".flatpak",
        ".exe",
        ".msi",
        ".dmg",
        ".pkg",
        ".app",
    ]
    .iter()
    .any(|extension| lower_name.ends_with(extension))
    {
        return Err(
            "Arşiv/paket dosyası tek bir çalıştırılabilir dosyanın yerine kullanılamaz.".into(),
        );
    }
    Ok(())
}

async fn verified_download(asset: &GithubReleaseAsset) -> Result<PathBuf, String> {
    let response = client(std::time::Duration::from_secs(300))?
        .get(&asset.browser_download_url)
        .send()
        .await
        .map_err(|error| format!("Release dosyası indirilemedi: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Release dosyası indirilemedi: HTTP {}",
            response.status()
        ));
    }
    let final_url = response.url();
    if final_url.scheme() != "https"
        || !matches!(
            final_url.host_str(),
            Some("github.com")
                | Some("githubusercontent.com")
                | Some("objects.githubusercontent.com")
                | Some("release-assets.githubusercontent.com")
        )
    {
        return Err("GitHub indirmesi güvenilmeyen bir adrese yönlendirildi.".into());
    }
    if response
        .content_length()
        .is_some_and(|size| size != asset.size)
    {
        return Err("İndirilen dosyanın boyutu release bilgisiyle uyuşmuyor.".into());
    }
    let expected = asset
        .digest
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .ok_or_else(|| "Release dosyası SHA-256 özeti içermiyor.".to_string())?;
    let path = std::env::temp_dir().join(format!(
        "cherrypit-update-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos()
    ));
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|error| format!("Güncelleme geçici dosyası oluşturulamadı: {error}"))?;

    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut response = response;
    while let Some(chunk) = match response.chunk().await {
        Ok(chunk) => chunk,
        Err(error) => {
            let _ = fs::remove_file(&path);
            return Err(format!("Release dosyası okunamadı: {error}"));
        }
    } {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > asset.size || downloaded > MAX_ASSET_BYTES {
            let _ = fs::remove_file(&path);
            return Err("İndirilen dosya release boyut sınırını aştı.".into());
        }
        hasher.update(&chunk);
        if let Err(error) = file.write_all(&chunk).await {
            let _ = fs::remove_file(&path);
            return Err(format!("Güncelleme geçici dosyası yazılamadı: {error}"));
        }
    }
    if downloaded != asset.size {
        let _ = fs::remove_file(&path);
        return Err("İndirilen dosyanın boyutu release bilgisiyle uyuşmuyor.".into());
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected) {
        let _ = fs::remove_file(&path);
        return Err("İndirilen dosyanın SHA-256 doğrulaması başarısız oldu.".into());
    }
    if let Err(error) = file.sync_all().await {
        let _ = fs::remove_file(&path);
        return Err(format!("Güncelleme geçici dosyası eşitlenemedi: {error}"));
    }
    drop(file);
    Ok(path)
}

fn canonical_target(path: &str) -> Result<PathBuf, String> {
    let target = Path::new(path)
        .canonicalize()
        .map_err(|error| format!("Uygulama dosyasına erişilemiyor: {error}"))?;
    let metadata = fs::symlink_metadata(&target).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Güncellenecek hedef normal bir dosya olmalı.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err("Seçilen uygulama dosyası çalıştırılabilir değil.".into());
        }
    }
    Ok(target)
}

fn install_user_file(source: &Path, target: &Path) -> Result<(), std::io::Error> {
    let parent = target
        .parent()
        .ok_or_else(|| std::io::Error::other("Hedef dizin bulunamadı."))?;
    let stage = parent.join(format!(
        ".cherrypit-update-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)?;
    let result = (|| {
        std::io::copy(&mut fs::File::open(source)?, &mut file)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&stage, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&stage);
    }
    result
}

async fn install_verified_file(
    root: &RootSession,
    source: &Path,
    target: &Path,
) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "Uygulamanın hedef dizini bulunamadı.".to_string())?;
    match install_user_file(source, target) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
        Err(error) => return Err(format!("Uygulama güncellenemedi: {error}")),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(parent)
            .map_err(|error| format!("Hedef dizine erişilemiyor: {error}"))?
            .permissions()
            .mode();
        if mode & 0o022 != 0 {
            return Err(
                "Yönetici yetkisiyle güncelleme için hedef dizin grup/genel yazılabilir olmamalı."
                    .into(),
            );
        }
    }

    let stage = parent.join(format!(
        ".cherrypit-update-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos()
    ));
    let commands = [
        PrivilegedCommand::new(
            "install",
            [
                "-m",
                "0755",
                "--",
                source.to_string_lossy().as_ref(),
                stage.to_string_lossy().as_ref(),
            ],
        ),
        PrivilegedCommand::new(
            "mv",
            [
                "-f",
                "--",
                stage.to_string_lossy().as_ref(),
                target.to_string_lossy().as_ref(),
            ],
        ),
    ];
    if let Err(error) = root.run_privileged_commands(&commands, None).await {
        let _ = root
            .run_privileged_commands(
                &[PrivilegedCommand::new(
                    "rm",
                    ["-f", "--", stage.to_string_lossy().as_ref()],
                )],
                None,
            )
            .await;
        return Err(error);
    }
    Ok(())
}

fn cherrypit_asset_name(is_appimage: bool) -> Result<&'static str, String> {
    #[cfg(target_arch = "x86_64")]
    if is_appimage {
        return Ok("CherryPit-x86_64.AppImage");
    }
    #[cfg(not(target_arch = "x86_64"))]
    if is_appimage {
        return Err(
            "CherryPit AppImage güncellemeleri şu anda yalnızca x86_64 için yayınlanıyor.".into(),
        );
    }
    #[cfg(target_arch = "x86_64")]
    return Ok("CherryPit-x86_64-unknown-linux-gnu");
    #[cfg(target_arch = "aarch64")]
    return Ok("CherryPit-aarch64-unknown-linux-gnu");
    #[cfg(all(target_arch = "arm", target_abi = "eabihf"))]
    return Ok("CherryPit-armv7-unknown-linux-gnueabihf");
    #[cfg(all(target_arch = "powerpc64", target_endian = "little"))]
    return Ok("CherryPit-powerpc64le-unknown-linux-gnu");
    #[cfg(target_arch = "s390x")]
    return Ok("CherryPit-s390x-unknown-linux-gnu");
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        all(target_arch = "arm", target_abi = "eabihf"),
        all(target_arch = "powerpc64", target_endian = "little"),
        target_arch = "s390x"
    )))]
    return Err("Bu mimari için CherryPit güncellemesi yayınlanmıyor.".into());
}

fn current_cherrypit_target() -> Result<(PathBuf, String), String> {
    let appimage = std::env::var_os("APPIMAGE");
    let target = cherrypit_asset_name(appimage.is_some())?;
    let path = appimage
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(std::env::current_exe)
        .map_err(|error| format!("CherryPit çalıştırılabilir dosyası bulunamadı: {error}"))?;
    Ok((canonical_target(&path.to_string_lossy())?, target.into()))
}

pub async fn check_cherrypit_update() -> Result<Option<UpdateItem>, String> {
    let release = latest_release(CHERRYPIT_REPOSITORY).await?;
    if release.prerelease {
        return Ok(None);
    }
    let latest = parse_release_version(&release.tag_name)?;
    let current = parse_release_version(env!("CARGO_PKG_VERSION"))?;
    if latest <= current {
        return Ok(None);
    }
    let (_, asset_name) = current_cherrypit_target()?;
    let asset = find_asset(&release, &asset_name)?;
    let download_size_bytes = asset.size;
    Ok(Some(UpdateItem {
        id: "github:cherrypit".into(),
        name: "CherryPit".into(),
        provider_name: "GitHub".into(),
        current_version: format!("v{current}"),
        new_version: release.tag_name,
        download_size_bytes,
        risk: RiskLevel::Normal,
        is_currently_running: false,
        is_phased: false,
        selected: true,
    }))
}

pub async fn update_cherrypit(root: &RootSession) -> Result<String, String> {
    let release = latest_release(CHERRYPIT_REPOSITORY).await?;
    let latest = parse_release_version(&release.tag_name)?;
    let current = parse_release_version(env!("CARGO_PKG_VERSION"))?;
    if latest <= current {
        return Err("CherryPit için daha yeni bir kararlı sürüm bulunamadı.".into());
    }
    let (target, asset_name) = current_cherrypit_target()?;
    let asset = find_asset(&release, &asset_name)?;
    let downloaded = verified_download(asset).await?;
    let result = install_verified_file(root, &downloaded, &target).await;
    let _ = fs::remove_file(downloaded);
    result?;
    Ok(format!("CherryPit {} sürümüne güncellendi. Değişikliğin uygulanması için uygulamayı yeniden başlatın.", release.tag_name))
}

pub fn github_apps() -> Result<Vec<GithubApp>, String> {
    let path = data_file()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let contents = fs::read_to_string(path)
        .map_err(|error| format!("GitHub uygulama listesi okunamadı: {error}"))?;
    serde_json::from_str(&contents)
        .map_err(|error| format!("GitHub uygulama listesi bozuk: {error}"))
}

pub fn add_github_app(app: GithubApp) -> Result<(), String> {
    if !valid_repository(&app.repository) {
        return Err("GitHub deposu owner/repo biçiminde olmalı.".into());
    }
    parse_release_version(&app.current_version)?;
    let template = render_asset_name(&app.asset_template, &app.current_version)?;
    if template.trim() != template {
        return Err("Release dosya adı başında/sonunda boşluk içeremez.".into());
    }
    let target = canonical_target(&app.path)?;
    if let Some(extension) = target.extension().and_then(|value| value.to_str()) {
        if extension.eq_ignore_ascii_case("deb")
            || extension.eq_ignore_ascii_case("rpm")
            || extension.eq_ignore_ascii_case("flatpak")
        {
            return Err(
                "Paket yöneticisiyle kurulan dosyalar GitHub Release takipçisiyle güncellenemez."
                    .into(),
            );
        }
    }
    let mut apps = github_apps()?;
    if apps
        .iter()
        .any(|existing| existing.path == target.to_string_lossy())
    {
        return Err("Bu uygulama dosyası zaten takip ediliyor.".into());
    }
    apps.push(GithubApp {
        path: target.to_string_lossy().into_owned(),
        ..app
    });
    save_apps(&apps)
}

pub fn remove_github_app(repository: &str, path: &str) -> Result<(), String> {
    let mut apps = github_apps()?;
    let original_len = apps.len();
    apps.retain(|app| app.repository != repository || app.path != path);
    if apps.len() == original_len {
        return Err("Takip edilen GitHub uygulaması bulunamadı.".into());
    }
    save_apps(&apps)
}

fn save_apps(apps: &[GithubApp]) -> Result<(), String> {
    let path = data_file()?;
    let parent = path
        .parent()
        .ok_or_else(|| "Uygulama verisi dizini bulunamadı.".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Uygulama verisi dizini oluşturulamadı: {error}"))?;
    let bytes = serde_json::to_vec_pretty(apps)
        .map_err(|error| format!("GitHub uygulama listesi kodlanamadı: {error}"))?;
    let stage = parent.join(format!(
        "github-apps-{}-{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)
        .map_err(|error| format!("Geçici uygulama listesi oluşturulamadı: {error}"))?;
    if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&stage);
        return Err(format!("GitHub uygulama listesi yazılamadı: {error}"));
    }
    if let Err(error) = fs::rename(&stage, &path) {
        let _ = fs::remove_file(&stage);
        return Err(format!("GitHub uygulama listesi kaydedilemedi: {error}"));
    }
    Ok(())
}

pub async fn check_github_apps() -> Result<GithubAppsCheck, String> {
    let apps = github_apps()?;
    let mut result = GithubAppsCheck::default();
    for app in apps {
        let release = match latest_release(&app.repository).await {
            Ok(release) => release,
            Err(error) => {
                result.errors.push(format!("{}: {error}", app.repository));
                continue;
            }
        };
        if release.prerelease {
            continue;
        }
        let current = match parse_release_version(&app.current_version) {
            Ok(version) => version,
            Err(error) => {
                result.errors.push(format!("{}: {error}", app.repository));
                continue;
            }
        };
        let latest = match parse_release_version(&release.tag_name) {
            Ok(version) => version,
            Err(error) => {
                result.errors.push(format!("{}: {error}", app.repository));
                continue;
            }
        };
        if latest <= current {
            continue;
        }
        let asset_name = match render_asset_name(&app.asset_template, &release.tag_name) {
            Ok(asset_name) => asset_name,
            Err(error) => {
                result.errors.push(format!("{}: {error}", app.repository));
                continue;
            }
        };
        if let Err(error) = find_asset(&release, &asset_name) {
            result.errors.push(format!("{}: {error}", app.repository));
            continue;
        }
        if let Err(error) = validate_asset_format(Path::new(&app.path), &asset_name) {
            result.errors.push(format!("{}: {error}", app.repository));
            continue;
        }
        result.updates.push(GithubAppUpdate {
            app,
            latest_version: release.tag_name,
            asset_name,
        });
    }
    Ok(result)
}

pub async fn update_github_app(
    root: &RootSession,
    repository: &str,
    path: &str,
) -> Result<String, String> {
    let apps = github_apps()?;
    let app = apps
        .into_iter()
        .find(|app| app.repository == repository && app.path == path)
        .ok_or_else(|| "GitHub uygulaması artık takip listesinde değil.".to_string())?;
    let target = canonical_target(&app.path)?;
    let release = latest_release(&app.repository).await?;
    let current = parse_release_version(&app.current_version)?;
    let latest = parse_release_version(&release.tag_name)?;
    if latest <= current {
        return Err("Bu uygulama için daha yeni bir kararlı sürüm bulunamadı.".into());
    }
    let asset_name = render_asset_name(&app.asset_template, &release.tag_name)?;
    let asset = find_asset(&release, &asset_name)?;
    validate_asset_format(&target, &asset_name)?;
    let downloaded = verified_download(asset).await?;
    let result = install_verified_file(root, &downloaded, &target).await;
    let _ = fs::remove_file(downloaded);
    result?;

    let mut apps = github_apps()?;
    let installed = apps
        .iter_mut()
        .find(|item| item.repository == app.repository && item.path == app.path)
        .ok_or_else(|| "Güncelleme sonrası uygulama takip kaydı bulunamadı.".to_string())?;
    installed.current_version = release.tag_name.clone();
    save_apps(&apps)?;
    Ok(format!(
        "{} {} sürümüne güncellendi.",
        app.repository, release.tag_name
    ))
}

pub async fn pick_github_app_file() -> Option<String> {
    if crate::cmd_exists("zenity").await {
        let output = tokio::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--title=GitHub uygulama dosyasını seçin",
            ])
            .output()
            .await
            .ok()?;
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
    } else if crate::cmd_exists("kdialog").await {
        let output = tokio::process::Command::new("kdialog")
            .args(["--getopenfilename", ".", "All files | *"])
            .output()
            .await
            .ok()?;
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_must_be_a_single_owner_and_repo_pair() {
        assert!(valid_repository("owner/project"));
        assert!(!valid_repository("https://github.com/owner/project"));
        assert!(!valid_repository("owner/project/extra"));
        assert!(!valid_repository("../project"));
    }

    #[test]
    fn versioned_asset_template_uses_tag_and_architecture() {
        assert_eq!(
            render_asset_name("App-{version}-{arch}.AppImage", "v2.1.0").unwrap(),
            format!("App-v2.1.0-{}.AppImage", architecture_label())
        );
        assert!(render_asset_name("../{version}", "v1.0.0").is_err());
    }

    #[test]
    fn release_versions_reject_non_semver_and_compare_semantically() {
        assert_eq!(
            parse_release_version("v1.2.0").unwrap(),
            parse_release_version("1.2.0").unwrap()
        );
        assert!(parse_release_version("latest").is_err());
        assert!(
            parse_release_version("1.2.0-rc.1").unwrap() < parse_release_version("1.2.0").unwrap()
        );
    }

    #[test]
    fn release_assets_without_sha256_are_rejected() {
        let release = GithubRelease {
            tag_name: "v1.0.0".into(),
            prerelease: false,
            assets: vec![GithubReleaseAsset {
                name: "App.AppImage".into(),
                browser_download_url:
                    "https://github.com/owner/repo/releases/download/v1.0.0/App.AppImage".into(),
                size: 12,
                digest: None,
            }],
        };
        assert!(find_asset(&release, "App.AppImage").is_err());
    }

    #[test]
    fn archive_assets_cannot_replace_single_binary_targets() {
        assert!(
            validate_asset_format(Path::new("/home/user/app"), "app-linux-x86_64.tar.gz").is_err()
        );
        assert!(validate_asset_format(
            Path::new("/home/user/app.AppImage"),
            "app-linux-x86_64.AppImage"
        )
        .is_ok());
        assert!(validate_asset_format(
            Path::new("/home/user/app.AppImage"),
            "app-linux-x86_64.tar.gz"
        )
        .is_err());
    }
}
