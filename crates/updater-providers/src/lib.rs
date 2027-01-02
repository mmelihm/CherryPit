use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, Semaphore};
use updater_core::{
    AppDetailMetadata, AppSearchResult, AppSourceOption, PrivilegedCommand, ProviderError,
    RiskLevel, UpdateItem, UpdateProgress, UpdateProvider,
};
pub mod github_updates;
mod providers;

pub use github_updates::{
    add_github_app, check_cherrypit_update, check_github_apps, github_apps, pick_github_app_file,
    remove_github_app, update_cherrypit, update_github_app, GithubApp, GithubAppUpdate,
    GithubAppsCheck,
};
pub use providers::{is_nixos_host, NixOSProvider, RpmOstreeProvider};

async fn read_command_stream<R>(
    stream: R,
    log_tx: Option<mpsc::Sender<String>>,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
{
    let mut collected = String::new();
    let mut reader = BufReader::new(stream).lines();
    while let Some(line) = reader
        .next_line()
        .await
        .map_err(|error| error.to_string())?
    {
        collected.push_str(&line);
        collected.push('\n');
        if let Some(tx) = &log_tx {
            let _ = tx.send(line).await;
        }
    }
    Ok(collected)
}

pub async fn cmd_exists(cmd: &str) -> bool {
    Command::new("which")
        .arg(cmd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false)
}

async fn get_running_processes() -> HashSet<String> {
    let mut running = HashSet::new();
    if let Ok(output) = Command::new("ps").args(["-eo", "comm="]).output().await {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let proc_name = line.trim().to_lowercase();
            if proc_name.len() >= 3 {
                running.insert(proc_name);
            }
        }
    }
    running
}

fn is_pkg_running(pkg_name: &str, running: &HashSet<String>) -> bool {
    let base = pkg_name
        .split('.')
        .last()
        .unwrap_or(pkg_name)
        .to_lowercase();
    let clean = base.trim_end_matches("-bin").trim_end_matches("-git");
    if clean.len() < 3 {
        return false;
    }
    running.contains(clean)
}

fn estimate_risk(pkg_name: &str) -> RiskLevel {
    let lower = pkg_name.to_lowercase();
    if lower.starts_with("linux-image")
        || lower == "linux"
        || lower == "linux-lts"
        || lower == "linux-zen"
        || lower.starts_with("kernel")
        || lower.starts_with("systemd")
        || lower.contains("nvidia-driver")
        || lower == "nvidia"
        || lower.starts_with("mesa")
        || lower.starts_with("glibc")
    {
        RiskLevel::RequiresReboot
    } else {
        RiskLevel::Normal
    }
}

pub fn cherrypit_icon_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".local/share/icons/hicolor/scalable/apps/cherrypit.svg")
}

fn icon_cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let dir = PathBuf::from(home).join(".cache/cherrypit/icons");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn screenshot_cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let dir = PathBuf::from(home).join(".cache/cherrypit/screenshots");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn catalog_cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let dir = PathBuf::from(home).join(".cache/cherrypit/catalog");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn strip_html_tags(input: &str) -> String {
    let with_newlines = input
        .replace("</p>", "\n\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<li>", "• ")
        .replace("</li>", "\n");

    let mut out = String::with_capacity(with_newlines.len());
    let mut inside_tag = false;
    for ch in with_newlines.chars() {
        if ch == '<' {
            inside_tag = true;
        } else if ch == '>' {
            inside_tag = false;
        } else if !inside_tag {
            out.push(ch);
        }
    }

    let cleaned = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");

    cleaned
        .lines()
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join("\n")
        .replace("\n\n\n", "\n\n")
        .trim()
        .to_string()
}

fn find_local_icon(icon_name: &str) -> Option<String> {
    if icon_name.is_empty() {
        return None;
    }
    let p = Path::new(icon_name);
    if p.is_absolute() && p.exists() {
        return Some(icon_name.to_string());
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let search_dirs = [
        "/var/lib/flatpak/exports/share/icons/hicolor/128x128/apps".to_string(),
        "/var/lib/flatpak/exports/share/icons/hicolor/scalable/apps".to_string(),
        format!(
            "{}/.local/share/flatpak/exports/share/icons/hicolor/128x128/apps",
            home
        ),
        format!(
            "{}/.local/share/flatpak/exports/share/icons/hicolor/scalable/apps",
            home
        ),
        "/usr/share/icons/hicolor/128x128/apps".to_string(),
        "/usr/share/icons/hicolor/64x64/apps".to_string(),
        "/usr/share/icons/hicolor/48x48/apps".to_string(),
        "/usr/share/icons/hicolor/scalable/apps".to_string(),
        "/usr/share/pixmaps".to_string(),
        "/var/lib/snapd/desktop/icons".to_string(),
    ];

    for dir in &search_dirs {
        for ext in ["png", "svg", "xpm"] {
            let candidate = format!("{}/{}.{}", dir, icon_name, ext);
            if Path::new(&candidate).exists() {
                return Some(candidate);
            }
        }
    }
    None
}

async fn download_binary_to_cache(
    client: &Client,
    dir: &Path,
    id: &str,
    url: &str,
) -> Option<String> {
    let safe_id: String = id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ext = if url.ends_with(".svg") {
        "svg"
    } else if url.ends_with(".jpg") || url.ends_with(".jpeg") {
        "jpg"
    } else {
        "png"
    };
    let dest = dir.join(format!("{}.{}", safe_id, ext));

    if dest.exists() {
        return Some(dest.to_string_lossy().to_string());
    }

    if let Ok(resp) = client.get(url).send().await {
        if resp.status().is_success() {
            if let Ok(bytes) = resp.bytes().await {
                if bytes.len() > 64 && tokio::fs::write(&dest, &bytes).await.is_ok() {
                    return Some(dest.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

pub async fn fetch_app_detail_metadata(app: &AppSearchResult) -> AppDetailMetadata {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(7))
        .user_agent("CherryPit/2.0 (Linux App Center)")
        .build()
        .unwrap_or_default();

    let mut full_desc = strip_html_tags(&app.description);
    let mut license = "Açık Kaynak / Özgür Yazılım".to_string();
    let mut homepage = String::new();
    let mut size_info = String::new();
    let mut is_verified = app.is_verified;
    let mut screenshot_paths = Vec::new();

    if app.provider_name == "Flatpak" {
        let url = format!("https://flathub.org/api/v2/appstream/{}", app.pkg_name);
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(json) = resp.json::<Value>().await {
                if let Some(d) = json.get("description").and_then(|v| v.as_str()) {
                    let clean = strip_html_tags(d);
                    if !clean.is_empty() {
                        full_desc = clean;
                    }
                }
                if let Some(lic) = json.get("project_license").and_then(|v| v.as_str()) {
                    if !lic.is_empty() {
                        license = lic.to_string();
                    }
                }
                if let Ok(out) = Command::new("flatpak")
                    .args(["remote-info", "flathub", &app.pkg_name])
                    .output()
                    .await
                {
                    for line in String::from_utf8_lossy(&out.stdout).lines() {
                        let t = line.trim();
                        if t.starts_with("Download:") || t.starts_with("İndirme:") {
                            if let Some((_, val)) = t.split_once(':') {
                                license = format!("{}  •  İndirme: {}", license, val.trim());
                            }
                        }
                    }
                }
                if let Some(urls) = json.get("urls").and_then(|v| v.as_object()) {
                    if let Some(hp) = urls.get("homepage").and_then(|v| v.as_str()) {
                        homepage = hp.to_string();
                    }
                }
                if let Some(ver) = json
                    .get("metadata")
                    .and_then(|m| m.get("flathub::verification::verified"))
                    .and_then(|v| v.as_bool())
                {
                    is_verified = ver;
                }

                if let Some(shots) = json.get("screenshots").and_then(|v| v.as_array()) {
                    let sdir = screenshot_cache_dir();
                    for (i, shot) in shots.iter().take(3).enumerate() {
                        let img_url = shot
                            .get("sizes")
                            .and_then(|s| s.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|obj| obj.get("src"))
                            .and_then(|u| u.as_str())
                            .or_else(|| shot.get("default").and_then(|u| u.as_str()));

                        if let Some(u) = img_url {
                            let shot_id = format!("{}_shot_{}", app.pkg_name, i);
                            if let Some(path) =
                                download_binary_to_cache(&client, &sdir, &shot_id, u).await
                            {
                                screenshot_paths.push(path);
                            }
                        }
                    }
                }
            }
        }
    } else if app.provider_name == "APT" {
        if let Ok(out) = Command::new("apt-cache")
            .args(["show", &app.pkg_name])
            .output()
            .await
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut desc_lines = Vec::new();
            let mut in_desc = false;
            for line in text.lines() {
                if let Some(hp) = line.strip_prefix("Homepage: ") {
                    homepage = hp.trim().to_string();
                } else if let Some(d) = line
                    .strip_prefix("Description-en: ")
                    .or_else(|| line.strip_prefix("Description: "))
                {
                    in_desc = true;
                    desc_lines.push(d.trim().to_string());
                } else if in_desc && line.starts_with(' ') {
                    let trimmed = line.trim();
                    if trimmed == "." {
                        desc_lines.push(String::new());
                    } else {
                        desc_lines.push(trimmed.to_string());
                    }
                } else if in_desc {
                    break;
                }
            }
            for line in text.lines() {
                if let Some(sz) = line.strip_prefix("Installed-Size: ") {
                    if let Ok(kb) = sz.trim().parse::<u64>() {
                        size_info = format!("Kurulum Boyutu: ~{:.1} MB", kb as f64 / 1024.0);
                    }
                    break;
                }
            }
            if !desc_lines.is_empty() {
                full_desc = desc_lines.join("\n");
            }
            license = if size_info.is_empty() {
                "Resmi Dağıtım Deposu Paketi".into()
            } else {
                format!("Resmi Depo  •  {}", size_info)
            };
        }
    }

    if full_desc.is_empty() {
        full_desc = app.summary.clone();
    }

    AppDetailMetadata {
        full_description: full_desc,
        license,
        homepage,
        is_verified,
        screenshot_paths,
    }
}

pub async fn pick_local_package_file() -> Option<String> {
    if cmd_exists("zenity").await {
        let out = Command::new("zenity")
            .args([
                "--file-selection",
                "--title=Kurulacak Linux Paketini Seçin (.deb, .rpm, .pkg.tar.zst, .flatpakref)",
                "--file-filter=Linux Paketleri | *.deb *.rpm *.pkg.tar.zst *.pkg.tar.xz *.flatpakref *.flatpak",
            ])
            .output()
            .await
            .ok()?;
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
    } else if cmd_exists("kdialog").await {
        let out = Command::new("kdialog")
            .args([
                "--getopenfilename",
                ".",
                "*.deb *.rpm *.pkg.tar.zst *.flatpakref *.flatpak | Linux Paketleri",
            ])
            .output()
            .await
            .ok()?;
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
    }
    None
}

async fn stream_child_output(
    mut child: tokio::process::Child,
    log_tx: mpsc::Sender<String>,
) -> Result<std::process::ExitStatus, String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Komut stdout akışı başlatılamadı.".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Komut stderr akışı başlatılamadı.".to_string())?;
    let (stdout_result, stderr_result) = tokio::join!(
        read_command_stream(stdout, Some(log_tx.clone())),
        read_command_stream(stderr, Some(log_tx))
    );
    if let Err(error) = stdout_result {
        let _ = child.kill().await;
        return Err(error);
    }
    if let Err(error) = stderr_result {
        let _ = child.kill().await;
        return Err(error);
    }
    child.wait().await.map_err(|e| e.to_string())
}

pub async fn install_local_package_file(
    root: &RootSession,
    file_path: &str,
    log_tx: mpsc::Sender<String>,
) -> Result<String, String> {
    let lower = file_path.to_lowercase();
    if lower.ends_with(".deb") {
        let command = PrivilegedCommand::new(
            "apt-get",
            ["-o", "Dpkg::Use-Pty=0", "install", "-y", "--", file_path],
        )
        .with_env("DEBIAN_FRONTEND", "noninteractive")
        .with_env("TERM", "dumb");
        root.run_privileged_commands(&[command], Some(log_tx))
            .await?;
        Ok("Yerel .deb paketi bağımlılıklarıyla birlikte kuruldu.".into())
    } else if lower.ends_with(".rpm") {
        if cmd_exists("dnf").await {
            let command = PrivilegedCommand::new("dnf", ["install", "-y", "--", file_path]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
        } else {
            let command = PrivilegedCommand::new(
                "zypper",
                [
                    "--non-interactive",
                    "install",
                    "--allow-unsigned-rpm",
                    "--",
                    file_path,
                ],
            );
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
        }
        Ok("Yerel .rpm paketi kuruldu.".into())
    } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
        let command = PrivilegedCommand::new("pacman", ["-U", "--noconfirm", "--", file_path]);
        root.run_privileged_commands(&[command], Some(log_tx))
            .await?;
        Ok("Yerel Arch paketi kuruldu.".into())
    } else if lower.ends_with(".flatpakref") || lower.ends_with(".flatpak") {
        let mut child = Command::new("flatpak")
            .args(["install", "-y", file_path])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = log_tx.send(line).await;
            }
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Flatpak dosyası kurulamadı.".into());
        }
        Ok("Flatpak paketi kuruldu.".into())
    } else {
        Err("Desteklenmeyen dosya uzantısı.".into())
    }
}

#[derive(Clone)]
enum PrivilegeAuth {
    Root,
    SudoCached,
    SudoPassword(String),
    Polkit,
}

#[derive(Clone, Default)]
pub struct RootSession {
    auth: Arc<Mutex<Option<PrivilegeAuth>>>,
}

impl std::fmt::Debug for RootSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RootSession")
            .finish_non_exhaustive()
    }
}

impl RootSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn authenticate(&self) -> Result<(), String> {
        let mut guard = self.auth.lock().await;
        if guard.is_some() {
            return Ok(());
        }

        let is_root = Command::new("id")
            .arg("-u")
            .output()
            .await
            .map(|output| {
                output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "0"
            })
            .unwrap_or(false);
        if is_root {
            *guard = Some(PrivilegeAuth::Root);
            return Ok(());
        }

        let has_sudo = cmd_exists("sudo").await;
        if has_sudo {
            let sudo_cached = Command::new("sudo")
                .args(["-n", "true"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .map(|status| status.success())
                .unwrap_or(false);
            if sudo_cached {
                *guard = Some(PrivilegeAuth::SudoCached);
                return Ok(());
            }
        }

        if !has_sudo && cmd_exists("pkexec").await {
            let status = Command::new("pkexec")
                .arg("true")
                .status()
                .await
                .map_err(|error| error.to_string())?;
            if !status.success() {
                return Err("Polkit yetkilendirmesi iptal edildi veya başarısız oldu.".into());
            }
            *guard = Some(PrivilegeAuth::Polkit);
            return Ok(());
        }

        if !has_sudo {
            return Err("Sistem yöneticisi için sudo veya pkexec bulunamadı.".into());
        }

        let prompt = "CherryPit sistem yönetimi için yönetici şifrenizi girin:";
        let pwd = if cmd_exists("zenity").await {
            let out = Command::new("zenity")
                .args([
                    "--password",
                    "--title=CherryPit Yönetici Yetkisi",
                    &format!("--text={}", prompt),
                ])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err("Yetkilendirme kullanıcı tarafından iptal edildi.".into());
            }
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else if cmd_exists("kdialog").await {
            let out = Command::new("kdialog")
                .args([
                    "--title",
                    "CherryPit Yönetici Yetkisi",
                    "--password",
                    prompt,
                ])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err("Yetkilendirme kullanıcı tarafından iptal edildi.".into());
            }
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else if cmd_exists("pkexec").await {
            let status = Command::new("pkexec")
                .arg("true")
                .status()
                .await
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err("Polkit yetkilendirmesi iptal edildi veya başarısız oldu.".into());
            }
            *guard = Some(PrivilegeAuth::Polkit);
            return Ok(());
        } else {
            return Err("Grafik şifre penceresi (zenity/kdialog/pkexec) bulunamadı.".into());
        };

        let mut child = Command::new("sudo")
            .args(["-S", "-k", "true"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(format!("{}\n", pwd).as_bytes()).await;
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Girilen yönetici şifresi hatalı.".into());
        }

        *guard = Some(PrivilegeAuth::SudoPassword(pwd));
        Ok(())
    }

    pub async fn run_privileged_commands(
        &self,
        commands: &[PrivilegedCommand],
        log_tx: Option<mpsc::Sender<String>>,
    ) -> Result<String, String> {
        if commands.is_empty() {
            return Ok(String::new());
        }

        let auth = self.auth.lock().await.clone().ok_or_else(|| {
            "Yönetici yetkisi önceden onaylanmadı. Önce CherryPit yetki isteğini onaylayın."
                .to_string()
        })?;
        if matches!(&auth, PrivilegeAuth::Polkit) {
            return run_polkit_commands(commands, log_tx).await;
        }
        let mut collected = String::new();

        for command in commands {
            let mut runner = match &auth {
                PrivilegeAuth::Root => Command::new(&command.program),
                PrivilegeAuth::SudoCached => {
                    let mut runner = Command::new("sudo");
                    runner.args(["-n", "env"]);
                    runner
                }
                PrivilegeAuth::SudoPassword(_) => {
                    let mut runner = Command::new("sudo");
                    runner.args(["-S", "-p", "", "env"]);
                    runner
                }
                PrivilegeAuth::Polkit => unreachable!("polkit commands run as one batch"),
            };
            if !matches!(&auth, PrivilegeAuth::Root) {
                for (key, value) in &command.env {
                    runner.arg(format!("{key}={value}"));
                }
                runner.arg(&command.program);
            } else {
                for (key, value) in &command.env {
                    runner.env(key, value);
                }
            }
            runner
                .args(&command.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = runner.spawn().map_err(|error| error.to_string())?;
            if let PrivilegeAuth::SudoPassword(password) = &auth {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin
                        .write_all(format!("{password}\n").as_bytes())
                        .await
                        .map_err(|error| error.to_string())?;
                }
            }

            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| "Komut stdout akışı başlatılamadı.".to_string())?;
            let stderr = child
                .stderr
                .take()
                .ok_or_else(|| "Komut stderr akışı başlatılamadı.".to_string())?;
            let (stdout, stderr) = tokio::join!(
                read_command_stream(stdout, log_tx.clone()),
                read_command_stream(stderr, log_tx.clone())
            );
            let stdout = match stdout {
                Ok(output) => output,
                Err(error) => {
                    let _ = child.kill().await;
                    return Err(error);
                }
            };
            let stderr = match stderr {
                Ok(output) => output,
                Err(error) => {
                    let _ = child.kill().await;
                    return Err(error);
                }
            };
            collected.push_str(&stdout);
            collected.push_str(&stderr);

            let status = child.wait().await.map_err(|error| error.to_string())?;
            if !status.success() && !command.allow_failure {
                return Err(format!(
                    "Komut {} hata koduyla sonlandı ({}): {}",
                    command.program,
                    status
                        .code()
                        .map_or_else(|| "signal".into(), |code| code.to_string()),
                    collected.trim()
                ));
            }
        }

        Ok(collected)
    }
}

async fn run_polkit_commands(
    commands: &[PrivilegedCommand],
    log_tx: Option<mpsc::Sender<String>>,
) -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let payload =
        serde_json::to_vec(commands).map_err(|error| format!("Komutlar kodlanamadı: {error}"))?;
    let mut child = Command::new("pkexec")
        .arg(executable)
        .arg("--cherrypit-privileged-helper")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Polkit yardımcı işlemi başlatılamadı: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Polkit yardımcı işleminin girdisi açılamadı.".to_string())?;
    if let Err(error) = stdin.write_all(&payload).await {
        let _ = child.kill().await;
        return Err(format!(
            "Polkit yardımcı işlemine komutlar gönderilemedi: {error}"
        ));
    }
    drop(stdin);

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Polkit yardımcı işleminin çıktısı açılamadı.".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Polkit yardımcı işleminin hata çıktısı açılamadı.".to_string())?;
    let (stdout, stderr) = tokio::join!(
        read_command_stream(stdout, log_tx.clone()),
        read_command_stream(stderr, log_tx)
    );
    let stdout = stdout?;
    let stderr = stderr?;
    let status = child.wait().await.map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!(
            "Polkit komut grubu başarısız oldu ({}): {}",
            status
                .code()
                .map_or_else(|| "signal".into(), |code| code.to_string()),
            [stdout.trim(), stderr.trim()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(format!("{stdout}{stderr}"))
}

pub async fn run_privileged_helper() -> Result<(), String> {
    let uid = Command::new("id")
        .arg("-u")
        .output()
        .await
        .map_err(|error| error.to_string())?;
    if !uid.status.success() || String::from_utf8_lossy(&uid.stdout).trim() != "0" {
        return Err("Polkit yardımcı işlemi yönetici yetkisiyle çalıştırılmalı.".into());
    }

    let mut payload = Vec::new();
    tokio::io::stdin()
        .take(8 * 1024 * 1024)
        .read_to_end(&mut payload)
        .await
        .map_err(|error| format!("Komut girdisi okunamadı: {error}"))?;
    let commands: Vec<PrivilegedCommand> = serde_json::from_slice(&payload)
        .map_err(|error| format!("Komut girdisi geçersiz: {error}"))?;
    if commands.is_empty() || commands.len() > 1024 {
        return Err("Polkit komut grubu boş veya izin verilen sınırı aşıyor.".into());
    }

    for command in commands {
        let mut child = Command::new(&command.program)
            .args(&command.args)
            .envs(command.env)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| format!("{} başlatılamadı: {error}", command.program))?;
        let status = child.wait().await.map_err(|error| error.to_string())?;
        if !status.success() && !command.allow_failure {
            return Err(format!(
                "{} komutu başarısız oldu ({}).",
                command.program,
                status
                    .code()
                    .map_or_else(|| "signal".into(), |code| code.to_string())
            ));
        }
    }
    Ok(())
}

async fn get_installed_ids() -> HashSet<String> {
    let mut installed = HashSet::new();

    if let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application"])
        .output()
        .await
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let id = line.trim().to_lowercase();
            if !id.is_empty() {
                installed.insert(id.clone());
                if let Some(short) = id.split('.').last() {
                    installed.insert(short.to_string());
                }
            }
        }
    }

    if let Ok(out) = Command::new("dpkg-query")
        .args(["-W", "-f=${Package}\n"])
        .output()
        .await
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let pkg = line.trim().to_lowercase();
            if !pkg.is_empty() {
                installed.insert(pkg);
            }
        }
    }

    if let Ok(out) = Command::new("pacman").args(["-Qq"]).output().await {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let pkg = line.trim().to_lowercase();
            if !pkg.is_empty() {
                installed.insert(pkg);
            }
        }
    }

    if let Ok(out) = Command::new("rpm")
        .args(["-qa", "--qf", "%{NAME}\n"])
        .output()
        .await
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let pkg = line.trim().to_lowercase();
            if !pkg.is_empty() {
                installed.insert(pkg);
            }
        }
    }

    if let Ok(out) = Command::new("snap").args(["list"]).output().await {
        for line in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
            if let Some(name) = line.split_whitespace().next() {
                installed.insert(name.to_lowercase());
            }
        }
    }

    installed
}

async fn resolve_deb_owner(file_path: &str) -> Option<String> {
    if !cmd_exists("dpkg").await {
        return None;
    }
    let out = Command::new("dpkg")
        .args(["-S", file_path])
        .output()
        .await
        .ok()?;
    if out.status.success() {
        let line = String::from_utf8_lossy(&out.stdout);
        return line.split(':').next().map(|s| s.trim().to_string());
    }
    None
}

pub async fn get_installed_applications() -> Vec<AppSearchResult> {
    let mut apps = Vec::new();
    let mut seen_titles = HashSet::new();
    let home = std::env::var("HOME").unwrap_or_default();

    let desktop_dirs = [
        "/var/lib/flatpak/exports/share/applications".to_string(),
        format!("{}/.local/share/flatpak/exports/share/applications", home),
        "/usr/share/applications".to_string(),
        format!("{}/.local/share/applications", home),
        "/var/lib/snapd/desktop/applications".to_string(),
    ];

    for dir in &desktop_dirs {
        let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(content) = tokio::fs::read_to_string(&path).await else {
                continue;
            };

            let mut name = String::new();
            let mut comment = String::new();
            let mut icon = String::new();
            let mut exec = String::new();
            let mut no_display = false;
            let mut in_desktop_entry = false;

            for line in content.lines() {
                let l = line.trim();
                if l == "[Desktop Entry]" {
                    in_desktop_entry = true;
                    continue;
                } else if l.starts_with('[') {
                    in_desktop_entry = false;
                }
                if !in_desktop_entry {
                    continue;
                }
                if l == "NoDisplay=true" || l == "Hidden=true" {
                    no_display = true;
                } else if let Some(v) = l.strip_prefix("Name[tr]=") {
                    name = v.to_string();
                } else if name.is_empty() && l.starts_with("Name=") {
                    name = l.strip_prefix("Name=").unwrap_or("").to_string();
                } else if let Some(v) = l.strip_prefix("Comment[tr]=") {
                    comment = v.to_string();
                } else if comment.is_empty() && l.starts_with("Comment=") {
                    comment = l.strip_prefix("Comment=").unwrap_or("").to_string();
                } else if let Some(v) = l.strip_prefix("Icon=") {
                    icon = v.to_string();
                } else if let Some(v) = l.strip_prefix("Exec=") {
                    exec = v.to_string();
                }
            }

            if no_display || name.is_empty() || name.to_lowercase().contains("cherrypit") {
                continue;
            }

            let title_key = name.to_lowercase();
            if !seen_titles.insert(title_key) {
                continue;
            }

            let file_stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let (provider_name, pkg_name) = if dir.contains("flatpak") {
                ("Flatpak".to_string(), file_stem)
            } else if dir.contains("snapd") {
                let snap_pkg = file_stem
                    .split('_')
                    .next()
                    .unwrap_or(&file_stem)
                    .to_string();
                ("Snap".to_string(), snap_pkg)
            } else {
                let sys_prov = if cmd_exists("pacman").await {
                    "Pacman"
                } else if cmd_exists("dnf").await {
                    "DNF"
                } else if cmd_exists("zypper").await {
                    "Zypper"
                } else {
                    "APT"
                };

                // Yerel .deb/.rpm paketlerinin gerçek paket adını tespit et (Ubuntu App Center şikayeti çözümü)
                let resolved_pkg = if sys_prov == "APT" {
                    resolve_deb_owner(&path.to_string_lossy()).await
                } else {
                    None
                };

                let fallback_bin = exec
                    .split_whitespace()
                    .next()
                    .unwrap_or(&file_stem)
                    .split('/')
                    .last()
                    .unwrap_or(&file_stem)
                    .to_string();

                (sys_prov.to_string(), resolved_pkg.unwrap_or(fallback_bin))
            };

            let summary = if comment.is_empty() {
                "Sistemde yüklü masaüstü uygulaması".to_string()
            } else {
                comment
            };

            apps.push(AppSearchResult {
                provider_name: provider_name.clone(),
                pkg_name: pkg_name.clone(),
                title: name,
                summary: summary.clone(),
                description: summary,
                developer: "Sistem Uygulaması".into(),
                version: "Kurulu".into(),
                installed: true,
                is_verified: true,
                icon_path: find_local_icon(&icon),
                icon_url: None,
                alternatives: vec![AppSourceOption {
                    provider_name,
                    pkg_name,
                    installed: true,
                }],
            });
        }
    }

    apps.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    apps
}

async fn resolve_icons_concurrently(apps: &mut [AppSearchResult]) {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .user_agent("CherryPit/2.0 (Linux App Center)")
        .build()
        .unwrap_or_default();

    let sem = Arc::new(Semaphore::new(6));
    let mut handles = Vec::new();
    let idir = icon_cache_dir();

    for (idx, app) in apps.iter().enumerate() {
        if app.icon_path.is_some() {
            continue;
        }
        let Some(url) = app.icon_url.clone() else {
            continue;
        };
        let id = app.pkg_name.clone();
        let c = client.clone();
        let s = sem.clone();
        let d = idir.clone();

        handles.push(tokio::spawn(async move {
            let _permit = s.acquire().await;
            let path = download_binary_to_cache(&c, &d, &id, &url).await;
            (idx, path)
        }));
    }

    for h in handles {
        if let Ok((idx, Some(path))) = h.await {
            if let Some(app) = apps.get_mut(idx) {
                app.icon_path = Some(path);
            }
        }
    }
}

pub async fn get_featured_apps(category: &str) -> Vec<AppSearchResult> {
    let installed_set = get_installed_ids().await;
    let cache_key: String = category
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let cache_file = catalog_cache_dir().join(format!("{}.json", cache_key));

    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("CherryPit/2.0 (Linux App Center)")
        .build()
        .unwrap_or_default();

    let url = match category {
        "Keşfet" => "https://flathub.org/api/v2/collection/trending?page=1&per_page=18",
        "Öne çıkan" => "https://flathub.org/api/v2/collection/popular?page=1&per_page=18",
        "Üretkenlik" => "https://flathub.org/api/v2/collection/category/Office?page=1&per_page=18",
        "Geliştirme" => {
            "https://flathub.org/api/v2/collection/category/Development?page=1&per_page=18"
        }
        "Oyunlar" => "https://flathub.org/api/v2/collection/category/Game?page=1&per_page=18",
        _ => "https://flathub.org/api/v2/collection/popular?page=1&per_page=18",
    };

    let mut apps = Vec::new();
    let mut fetched_online = false;

    if let Ok(resp) = client.get(url).send().await {
        if let Ok(json) = resp.json::<Value>().await {
            if let Some(hits) = json.get("hits").and_then(|v| v.as_array()) {
                for hit in hits {
                    let app_id = hit
                        .get("app_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = hit
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&app_id)
                        .to_string();
                    let summary = hit
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let description = hit
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(strip_html_tags)
                        .unwrap_or_else(|| summary.clone());
                    let developer = hit
                        .get("developer_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Flathub Topluluğu")
                        .to_string();
                    let is_verified = hit
                        .get("verification_verified")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let icon_url = hit
                        .get("icon")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    if app_id.is_empty() {
                        continue;
                    }

                    let short_id = app_id.split('.').last().unwrap_or(&app_id).to_lowercase();
                    let is_inst = installed_set.contains(&app_id.to_lowercase())
                        || installed_set.contains(&short_id);
                    let local_icon =
                        find_local_icon(&app_id).or_else(|| find_local_icon(&short_id));

                    apps.push(AppSearchResult {
                        provider_name: "Flatpak".into(),
                        pkg_name: app_id.clone(),
                        title: name,
                        summary,
                        description,
                        developer,
                        version: "Flathub Kararlı".into(),
                        installed: is_inst,
                        is_verified,
                        icon_path: local_icon,
                        icon_url,
                        alternatives: vec![AppSourceOption {
                            provider_name: "Flatpak".into(),
                            pkg_name: app_id,
                            installed: is_inst,
                        }],
                    });
                }
                fetched_online = !apps.is_empty();
            }
        }
    }

    if fetched_online {
        resolve_icons_concurrently(&mut apps).await;
        if let Ok(serialized) = serde_json::to_string(&apps) {
            let _ = tokio::fs::write(&cache_file, serialized).await;
        }
        return apps;
    }

    if let Ok(cached_str) = tokio::fs::read_to_string(&cache_file).await {
        if let Ok(mut cached_apps) = serde_json::from_str::<Vec<AppSearchResult>>(&cached_str) {
            for app in &mut cached_apps {
                let short_id = app
                    .pkg_name
                    .split('.')
                    .last()
                    .unwrap_or(&app.pkg_name)
                    .to_lowercase();
                app.installed = installed_set.contains(&app.pkg_name.to_lowercase())
                    || installed_set.contains(&short_id);
            }
            return cached_apps;
        }
    }

    apps
}

pub async fn search_applications(query: String) -> Vec<AppSearchResult> {
    let q = query.trim();
    if q.len() < 2 {
        return Vec::new();
    }

    let q_lower = q.to_lowercase();
    let installed_set = get_installed_ids().await;
    let mut raw_results: Vec<AppSearchResult> = Vec::new();

    let is_noise_pkg = |name: &str| -> bool {
        let n = name.to_lowercase();
        n.starts_with("lib")
            || n.starts_with("python-")
            || n.starts_with("python3-")
            || n.starts_with("php-")
            || n.starts_with("perl-")
            || n.starts_with("ruby-")
            || n.starts_with("golang-")
            || n.starts_with("rust-")
            || n.starts_with("node-")
            || n.starts_with("fonts-")
            || n.starts_with("gir1.2-")
            || n.ends_with("-dev")
            || n.ends_with("-devel")
            || n.ends_with("-doc")
            || n.ends_with("-docs")
            || n.ends_with("-dbg")
            || n.ends_with("-dbgsym")
            || n.ends_with("-common")
            || n.ends_with("-data")
    };

    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(7))
        .user_agent("CherryPit/2.0 (Linux App Center)")
        .build()
        .unwrap_or_default();

    let mut flathub_hits: Vec<Value> = Vec::new();
    if let Ok(resp) = client
        .post("https://flathub.org/api/v2/search")
        .json(&serde_json::json!({ "query": q }))
        .send()
        .await
    {
        if let Ok(json) = resp.json::<Value>().await {
            if let Some(hits) = json.get("hits").and_then(|v| v.as_array()) {
                flathub_hits = hits.clone();
            }
        }
    }

    for hit in flathub_hits.iter().take(15) {
        let app_id = hit
            .get("app_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = hit
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&app_id)
            .to_string();
        let summary = hit
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let developer = hit
            .get("developer_name")
            .and_then(|v| v.as_str())
            .unwrap_or("Flathub")
            .to_string();
        let is_verified = hit
            .get("verification_verified")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let icon_url = hit
            .get("icon")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        if !app_id.is_empty() {
            let short_id = app_id.split('.').last().unwrap_or(&app_id).to_lowercase();
            let is_inst =
                installed_set.contains(&app_id.to_lowercase()) || installed_set.contains(&short_id);
            let local_icon = find_local_icon(&app_id).or_else(|| find_local_icon(&short_id));

            raw_results.push(AppSearchResult {
                provider_name: "Flatpak".into(),
                pkg_name: app_id.clone(),
                title: name,
                summary: summary.clone(),
                description: summary,
                developer,
                version: "Flathub".into(),
                installed: is_inst,
                is_verified,
                icon_path: local_icon,
                icon_url,
                alternatives: vec![AppSourceOption {
                    provider_name: "Flatpak".into(),
                    pkg_name: app_id,
                    installed: is_inst,
                }],
            });
        }
    }

    if cmd_exists("snap").await {
        if let Ok(out) = Command::new("snap").args(["find", q]).output().await {
            for line in String::from_utf8_lossy(&out.stdout)
                .lines()
                .skip(1)
                .take(10)
            {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 5 {
                    let pkg_clean = parts[0].to_string();
                    let ver = parts[1].to_string();
                    let is_ver = parts[2].ends_with('*') || parts[2].ends_with("**");
                    let publisher = parts[2].trim_end_matches('*').to_string();
                    let summary = parts[4..].join(" ");
                    let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                    raw_results.push(AppSearchResult {
                        provider_name: "Snap".into(),
                        pkg_name: pkg_clean.clone(),
                        title: pkg_clean.clone(),
                        summary: summary.clone(),
                        description: summary,
                        developer: publisher,
                        version: ver,
                        installed: is_inst,
                        is_verified: is_ver,
                        icon_path: find_local_icon(&pkg_clean),
                        icon_url: None,
                        alternatives: vec![AppSourceOption {
                            provider_name: "Snap".into(),
                            pkg_name: pkg_clean,
                            installed: is_inst,
                        }],
                    });
                }
            }
        }
    }

    if cmd_exists("apt-cache").await {
        if let Ok(out) = Command::new("apt-cache")
            .args(["search", "--names-only", q])
            .output()
            .await
        {
            for line in String::from_utf8_lossy(&out.stdout).lines().take(20) {
                if let Some((pkg, desc)) = line.split_once(" - ") {
                    let pkg_clean = pkg.trim().to_string();
                    if is_noise_pkg(&pkg_clean) {
                        continue;
                    }
                    let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                    raw_results.push(AppSearchResult {
                        provider_name: "APT".into(),
                        pkg_name: pkg_clean.clone(),
                        title: pkg_clean.clone(),
                        summary: desc.trim().to_string(),
                        description: desc.trim().to_string(),
                        developer: "Ubuntu / Debian Deposu".into(),
                        version: "APT Kararlı".into(),
                        installed: is_inst,
                        is_verified: true,
                        icon_path: find_local_icon(&pkg_clean),
                        icon_url: None,
                        alternatives: vec![AppSourceOption {
                            provider_name: "APT".into(),
                            pkg_name: pkg_clean,
                            installed: is_inst,
                        }],
                    });
                }
            }
        }
    }

    if cmd_exists("pacman").await {
        if let Ok(out) = Command::new("pacman").args(["-Ss", q]).output().await {
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text.lines().collect();
            let mut i = 0;
            while i + 1 < lines.len() && raw_results.len() < 45 {
                let header = lines[i].trim();
                let desc = lines[i + 1].trim();
                if let Some((_, rest)) = header.split_once('/') {
                    let mut parts = rest.split_whitespace();
                    let pkg_clean = parts.next().unwrap_or("").to_string();
                    let ver = parts.next().unwrap_or("Arch").to_string();
                    if !pkg_clean.is_empty() && !is_noise_pkg(&pkg_clean) {
                        let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                        raw_results.push(AppSearchResult {
                            provider_name: "Pacman".into(),
                            pkg_name: pkg_clean.clone(),
                            title: pkg_clean.clone(),
                            summary: desc.to_string(),
                            description: desc.to_string(),
                            developer: "Arch Linux Resmi Deposu".into(),
                            version: ver,
                            installed: is_inst,
                            is_verified: true,
                            icon_path: find_local_icon(&pkg_clean),
                            icon_url: None,
                            alternatives: vec![AppSourceOption {
                                provider_name: "Pacman".into(),
                                pkg_name: pkg_clean,
                                installed: is_inst,
                            }],
                        });
                    }
                }
                i += 2;
            }
        }

        let aur_helper = if cmd_exists("yay").await {
            Some("yay")
        } else if cmd_exists("paru").await {
            Some("paru")
        } else {
            None
        };

        if let Some(helper) = aur_helper {
            if let Ok(out) = Command::new(helper).args(["-Ssa", q]).output().await {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = text.lines().collect();
                let mut i = 0;
                while i + 1 < lines.len() && raw_results.len() < 55 {
                    let header = lines[i].trim();
                    let desc = lines[i + 1].trim();
                    if let Some(rest) = header.strip_prefix("aur/") {
                        let mut parts = rest.split_whitespace();
                        let pkg_clean = parts.next().unwrap_or("").to_string();
                        let ver = parts.next().unwrap_or("AUR").to_string();
                        if !pkg_clean.is_empty() && !is_noise_pkg(&pkg_clean) {
                            let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                            raw_results.push(AppSearchResult {
                                provider_name: "AUR".into(),
                                pkg_name: pkg_clean.clone(),
                                title: pkg_clean.clone(),
                                summary: desc.to_string(),
                                description: desc.to_string(),
                                developer: "Arch User Repository (AUR)".into(),
                                version: ver,
                                installed: is_inst,
                                is_verified: false,
                                icon_path: find_local_icon(&pkg_clean),
                                icon_url: None,
                                alternatives: vec![AppSourceOption {
                                    provider_name: "AUR".into(),
                                    pkg_name: pkg_clean,
                                    installed: is_inst,
                                }],
                            });
                        }
                    }
                    i += 2;
                }
            }
        }
    }

    if cmd_exists("dnf").await {
        if let Ok(out) = Command::new("dnf").args(["search", "-q", q]).output().await {
            for line in String::from_utf8_lossy(&out.stdout).lines().take(15) {
                if let Some((pkg_arch, desc)) = line.split_once(':') {
                    let pkg_clean = pkg_arch.trim().split('.').next().unwrap_or("").to_string();
                    if !pkg_clean.is_empty() && !is_noise_pkg(&pkg_clean) {
                        let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                        raw_results.push(AppSearchResult {
                            provider_name: "DNF".into(),
                            pkg_name: pkg_clean.clone(),
                            title: pkg_clean.clone(),
                            summary: desc.trim().to_string(),
                            description: desc.trim().to_string(),
                            developer: "Fedora / RPM Deposu".into(),
                            version: "DNF".into(),
                            installed: is_inst,
                            is_verified: true,
                            icon_path: find_local_icon(&pkg_clean),
                            icon_url: None,
                            alternatives: vec![AppSourceOption {
                                provider_name: "DNF".into(),
                                pkg_name: pkg_clean,
                                installed: is_inst,
                            }],
                        });
                    }
                }
            }
        }
    }

    if cmd_exists("zypper").await {
        if let Ok(out) = Command::new("zypper")
            .args(["--non-interactive", "search", q])
            .output()
            .await
        {
            for line in String::from_utf8_lossy(&out.stdout)
                .lines()
                .skip(4)
                .take(15)
            {
                let cols: Vec<&str> = line.split('|').collect();
                if cols.len() >= 4 {
                    let pkg_clean = cols[1].trim().to_string();
                    let desc = cols[2].trim().to_string();
                    if !pkg_clean.is_empty() && !is_noise_pkg(&pkg_clean) {
                        let is_inst = installed_set.contains(&pkg_clean.to_lowercase());
                        raw_results.push(AppSearchResult {
                            provider_name: "Zypper".into(),
                            pkg_name: pkg_clean.clone(),
                            title: pkg_clean.clone(),
                            summary: desc.clone(),
                            description: desc,
                            developer: "openSUSE Deposu".into(),
                            version: "Zypper".into(),
                            installed: is_inst,
                            is_verified: true,
                            icon_path: find_local_icon(&pkg_clean),
                            icon_url: None,
                            alternatives: vec![AppSourceOption {
                                provider_name: "Zypper".into(),
                                pkg_name: pkg_clean,
                                installed: is_inst,
                            }],
                        });
                    }
                }
            }
        }
    }

    let mut merged: Vec<AppSearchResult> = Vec::new();
    let mut index_by_title: HashMap<String, usize> = HashMap::new();

    for item in raw_results {
        let key = item.title.to_lowercase();
        if let Some(&existing_idx) = index_by_title.get(&key) {
            let existing = &mut merged[existing_idx];
            if !existing
                .alternatives
                .iter()
                .any(|a| a.provider_name == item.provider_name)
            {
                existing.alternatives.push(AppSourceOption {
                    provider_name: item.provider_name,
                    pkg_name: item.pkg_name,
                    installed: item.installed,
                });
            }
            if existing.icon_path.is_none() {
                existing.icon_path = item.icon_path;
            }
            if existing.icon_url.is_none() {
                existing.icon_url = item.icon_url;
            }
        } else {
            index_by_title.insert(key, merged.len());
            merged.push(item);
        }
    }

    merged.sort_by_key(|item| {
        let t = item.title.to_lowercase();
        let exact = if t == q_lower {
            0
        } else if t.starts_with(&q_lower) {
            1
        } else {
            2
        };
        let source_rank = match item.provider_name.as_str() {
            "Flatpak" => 0,
            "Snap" => 1,
            "Pacman" | "AUR" | "DNF" | "APT" | "Zypper" => 2,
            _ => 3,
        };
        (exact, source_rank)
    });

    resolve_icons_concurrently(&mut merged).await;
    merged.truncate(24);
    merged
}

pub async fn ensure_flathub_remote() {
    if !cmd_exists("flatpak").await {
        return;
    }
    let _ = Command::new("flatpak")
        .args([
            "remote-add",
            "--if-not-exists",
            "flathub",
            "https://dl.flathub.org/repo/flathub.flatpakrepo",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

pub async fn check_available_disk_bytes() -> Option<u64> {
    let out = Command::new("df").args(["-B1", "/"]).output().await.ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    cols.get(3)?.parse::<u64>().ok()
}

fn parse_human_size_to_bytes(val_str: &str, unit_str: &str) -> Option<u64> {
    let num: f64 = val_str.trim().replace(',', ".").parse().ok()?;
    let mult = match unit_str.trim().to_uppercase().as_str() {
        "B" | "BYTES" => 1.0,
        "KB" | "KIB" | "K" => 1024.0,
        "MB" | "MIB" | "M" => 1024.0 * 1024.0,
        "GB" | "GIB" | "G" => 1024.0 * 1024.0 * 1024.0,
        "TB" | "TIB" | "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult) as u64)
}

pub async fn fetch_package_download_bytes(provider: &str, pkg_name: &str) -> Option<u64> {
    match provider {
        "Flatpak" => {
            let out = Command::new("flatpak")
                .args(["remote-info", "flathub", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let t = line.trim();
                if t.starts_with("Download:") || t.starts_with("İndirme:") {
                    let val_part = t.split_once(':')?.1.trim();
                    let parts: Vec<&str> = val_part.split_whitespace().collect();
                    if parts.len() >= 2 {
                        return parse_human_size_to_bytes(parts[0], parts[1]);
                    }
                }
            }
            None
        }
        "APT" => {
            let out = Command::new("apt-cache")
                .args(["show", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(sz) = line.strip_prefix("Size: ") {
                    if let Ok(bytes) = sz.trim().parse::<u64>() {
                        return Some(bytes);
                    }
                }
            }
            None
        }
        "Pacman" | "AUR" => {
            let helper = if provider == "AUR" && cmd_exists("yay").await {
                "yay"
            } else if provider == "AUR" && cmd_exists("paru").await {
                "paru"
            } else {
                "pacman"
            };
            let out = Command::new(helper)
                .args(["-Si", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if line.starts_with("Download Size") || line.starts_with("İndirme Boyutu") {
                    let val_part = line.split_once(':')?.1.trim();
                    let parts: Vec<&str> = val_part.split_whitespace().collect();
                    if parts.len() >= 2 {
                        return parse_human_size_to_bytes(parts[0], parts[1]);
                    }
                }
            }
            None
        }
        "DNF" => {
            let out = Command::new("dnf")
                .args(["info", "-q", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if line.starts_with("Size") || line.starts_with("Boyut") {
                    let val_part = line.split_once(':')?.1.trim();
                    let parts: Vec<&str> = val_part.split_whitespace().collect();
                    if parts.len() >= 2 {
                        return parse_human_size_to_bytes(parts[0], parts[1]);
                    }
                }
            }
            None
        }
        "Zypper" => {
            let out = Command::new("zypper")
                .args(["--non-interactive", "info", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if line.starts_with("Package Size") || line.starts_with("Installed Size") {
                    let val_part = line.split_once(':')?.1.trim();
                    let parts: Vec<&str> = val_part.split_whitespace().collect();
                    if parts.len() >= 2 {
                        return parse_human_size_to_bytes(parts[0], parts[1]);
                    }
                }
            }
            None
        }
        "Snap" => {
            let out = Command::new("snap")
                .args(["info", pkg_name])
                .output()
                .await
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let t = line.trim();
                if t.contains("MB") || t.contains("GB") || t.contains("KB") {
                    for w in t.split(|c: char| c == '(' || c == ')' || c == ',') {
                        let parts: Vec<&str> = w.split_whitespace().collect();
                        if parts.len() >= 2 {
                            if let Some(b) = parse_human_size_to_bytes(parts[0], parts[1]) {
                                return Some(b);
                            }
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

pub async fn repair_package_locks_and_state(root: &RootSession) -> Result<String, String> {
    let mut actions = Vec::new();
    let mut root_steps = Vec::new();

    if cmd_exists("dpkg").await || cmd_exists("apt-get").await {
        root_steps.push(PrivilegedCommand::new(
            "rm",
            [
                "-f",
                "--",
                "/var/lib/dpkg/lock-frontend",
                "/var/lib/dpkg/lock",
                "/var/cache/apt/archives/lock",
                "/var/lib/apt/lists/lock",
            ],
        ));
        root_steps.push(PrivilegedCommand::new("dpkg", ["--configure", "-a"]));
        root_steps.push(
            PrivilegedCommand::new("apt-get", ["install", "-f", "-y"])
                .with_env("DEBIAN_FRONTEND", "noninteractive"),
        );
        actions.push("APT/dpkg kilitleri ve yarım kalan yapılandırmalar onarıldı");
    }

    if cmd_exists("pacman").await {
        root_steps.push(PrivilegedCommand::new(
            "rm",
            ["-f", "--", "/var/lib/pacman/db.lck"],
        ));
        actions.push("Pacman veritabanı kilidi (db.lck) temizlendi");
    }

    if cmd_exists("dnf").await {
        root_steps.push(PrivilegedCommand::new(
            "find",
            [
                "/var/cache/dnf",
                "-maxdepth",
                "1",
                "-type",
                "f",
                "-name",
                "*.lock",
                "-delete",
            ],
        ));
        root_steps.push(PrivilegedCommand::new("rm", ["-f", "--", "/run/dnf.pid"]));
        actions.push("DNF kilit dosyaları temizlendi");
    }

    if !root_steps.is_empty() {
        root.run_privileged_commands(&root_steps, None).await?;
    }

    if cmd_exists("flatpak").await {
        let output = Command::new("flatpak")
            .args(["repair", "--user"])
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "Flatpak deposu onarılamadı: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        actions.push("Flatpak deposu doğrulandı");
    }

    if actions.is_empty() {
        Ok("Sistem kontrol edildi; onarılacak kilit veya yarım işlem bulunamadı.".into())
    } else {
        Ok(actions.join(" • "))
    }
}

pub async fn install_application(
    root: &RootSession,
    provider: &str,
    pkg_name: &str,
    log_tx: mpsc::Sender<String>,
) -> Result<String, String> {
    match provider {
        "Flatpak" => {
            ensure_flathub_remote().await;
            let total_opt = fetch_package_download_bytes("Flatpak", pkg_name).await;
            if let Some(total) = total_opt {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
                if let Some(avail) = check_available_disk_bytes().await {
                    let needed_with_margin =
                        total.saturating_mul(2).saturating_add(256 * 1024 * 1024);
                    if avail < needed_with_margin {
                        let _ = log_tx
                            .send("[UYARI] Diskte boş alan az görünüyor; --user kurulumu deneniyor...".into())
                            .await;
                    }
                }
            }

            let child = Command::new("flatpak")
                .args(["install", "-y", "flathub", pkg_name])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut status = stream_child_output(child, log_tx.clone()).await?;

            if !status.success() {
                let _ = log_tx
                    .send("Sistem geneli kurulum başarısız oldu, kullanıcı (--user) dizinine kuruluyor...".into())
                    .await;
                let _ = Command::new("flatpak")
                    .args([
                        "remote-add",
                        "--user",
                        "--if-not-exists",
                        "flathub",
                        "https://dl.flathub.org/repo/flathub.flatpakrepo",
                    ])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
                let user_child = Command::new("flatpak")
                    .args(["install", "-y", "--user", "flathub", pkg_name])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                status = stream_child_output(user_child, log_tx).await?;
            }
            if !status.success() {
                return Err(format!("Flatpak kurulumu başarısız: {}", pkg_name));
            }
            Ok(format!("{} (Flatpak) başarıyla kuruldu.", pkg_name))
        }
        "APT" => {
            if let Some(total) = fetch_package_download_bytes("APT", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let command = PrivilegedCommand::new(
                "apt-get",
                [
                    "-o",
                    "Dpkg::Use-Pty=0",
                    "-o",
                    "APT::Status-Fd=1",
                    "install",
                    "-y",
                    "--",
                    pkg_name,
                ],
            )
            .with_env("DEBIAN_FRONTEND", "noninteractive");
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} (APT) başarıyla kuruldu.", pkg_name))
        }
        "Pacman" => {
            if let Some(total) = fetch_package_download_bytes("Pacman", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let command = PrivilegedCommand::new("pacman", ["-S", "--noconfirm", "--", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} (Pacman) başarıyla kuruldu.", pkg_name))
        }
        "AUR" => {
            if let Some(total) = fetch_package_download_bytes("AUR", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let helper = if cmd_exists("yay").await {
                "yay"
            } else {
                "paru"
            };
            let child = Command::new(helper)
                .args(["-S", "--noconfirm", "--color=never", pkg_name])
                .env("TERM", "dumb")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let status = stream_child_output(child, log_tx).await?;
            if !status.success() {
                return Err(format!("AUR kurulumu başarısız: {}", pkg_name));
            }
            Ok(format!("{} (AUR) başarıyla kuruldu.", pkg_name))
        }
        "DNF" => {
            if let Some(total) = fetch_package_download_bytes("DNF", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let command = PrivilegedCommand::new("dnf", ["install", "-y", "--", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} (DNF) başarıyla kuruldu.", pkg_name))
        }
        "Zypper" => {
            if let Some(total) = fetch_package_download_bytes("Zypper", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let command =
                PrivilegedCommand::new("zypper", ["--non-interactive", "install", "--", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} (Zypper) başarıyla kuruldu.", pkg_name))
        }
        "Snap" => {
            if let Some(total) = fetch_package_download_bytes("Snap", pkg_name).await {
                let _ = log_tx.send(format!("__TOTAL_BYTES__:{}", total)).await;
            }
            let command = PrivilegedCommand::new("snap", ["install", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} (Snap) başarıyla kuruldu.", pkg_name))
        }
        _ => Err("Desteklenmeyen kaynak.".into()),
    }
}

pub async fn remove_application(
    root: &RootSession,
    provider: &str,
    pkg_name: &str,
    log_tx: mpsc::Sender<String>,
) -> Result<String, String> {
    match provider {
        "Flatpak" => {
            let _ = log_tx.send("Uygulama, kullanıcı verileri ve kullanılmayan runtime bileşenleri temizleniyor...".into()).await;
            let child = Command::new("flatpak")
                .args([
                    "uninstall",
                    "-y",
                    "--noninteractive",
                    "--delete-data",
                    pkg_name,
                ])
                .env("TERM", "dumb")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let status = stream_child_output(child, log_tx).await?;
            if !status.success() {
                return Err(format!("Flatpak kaldırma başarısız: {}", pkg_name));
            }
            let output = Command::new("flatpak")
                .args(["uninstall", "--unused", "-y"])
                .output()
                .await
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(format!(
                    "{} kaldırıldı fakat kullanılmayan Flatpak bileşenleri temizlenemedi: {}",
                    pkg_name,
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            Ok(format!("{} ve artıkları tamamen kaldırıldı.", pkg_name))
        }
        "APT" => {
            let _ = log_tx.send("Paket, yapılandırma dosyaları (purge) ve yetim bağımlılıklar (autoremove) temizleniyor...".into()).await;
            let command = PrivilegedCommand::new(
                "apt-get",
                [
                    "-o",
                    "Dpkg::Use-Pty=0",
                    "purge",
                    "-y",
                    "--auto-remove",
                    "--",
                    pkg_name,
                ],
            )
            .with_env("DEBIAN_FRONTEND", "noninteractive")
            .with_env("TERM", "dumb");
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!(
                "{} ve kullanılmayan bağımlılıkları (APT) tamamen silindi.",
                pkg_name
            ))
        }
        "Pacman" | "AUR" => {
            let _ = log_tx
                .send(
                    "Paket, yapılandırma dosyaları ve yetim bağımlılıklar (-Rns) siliniyor..."
                        .into(),
                )
                .await;
            let command = PrivilegedCommand::new("pacman", ["-Rns", "--noconfirm", "--", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!("{} ve bağımlılıkları kaldırıldı.", pkg_name))
        }
        "DNF" => {
            let commands = [
                PrivilegedCommand::new("dnf", ["remove", "-y", "--", pkg_name]),
                PrivilegedCommand::new("dnf", ["autoremove", "-y"]),
            ];
            root.run_privileged_commands(&commands, Some(log_tx))
                .await?;
            Ok(format!(
                "{} ve yetim bağımlılıkları (DNF) kaldırıldı.",
                pkg_name
            ))
        }
        "Zypper" => {
            let command = PrivilegedCommand::new(
                "zypper",
                [
                    "--non-interactive",
                    "remove",
                    "--clean-deps",
                    "--",
                    pkg_name,
                ],
            );
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!(
                "{} ve kullanılmayan bağımlılıkları (Zypper) kaldırıldı.",
                pkg_name
            ))
        }
        "Snap" => {
            let command = PrivilegedCommand::new("snap", ["remove", "--purge", pkg_name]);
            root.run_privileged_commands(&[command], Some(log_tx))
                .await?;
            Ok(format!(
                "{} (Snap) anlık görüntü artıkları olmadan silindi.",
                pkg_name
            ))
        }
        _ => Err("Desteklenmeyen kaynak.".into()),
    }
}

pub fn launch_application(provider: &str, pkg_name: &str) {
    match provider {
        "Flatpak" => {
            let _ = std::process::Command::new("flatpak")
                .args(["run", pkg_name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
        "Snap" => {
            let _ = std::process::Command::new("snap")
                .args(["run", pkg_name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
        _ => {
            if std::process::Command::new("gtk-launch")
                .arg(pkg_name)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_err()
            {
                let _ = std::process::Command::new(pkg_name)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }
}

pub async fn sync_all_repositories(root: &RootSession) -> Result<String, String> {
    let mut cmds = Vec::new();
    if cmd_exists("apt-get").await {
        cmds.push(PrivilegedCommand::new("apt-get", ["update"]));
    }
    if cmd_exists("pacman").await {
        cmds.push(PrivilegedCommand::new("pacman", ["-Sy"]));
    }
    if cmd_exists("dnf").await && !std::path::Path::new("/run/ostree-booted").exists() {
        cmds.push(PrivilegedCommand::new("dnf", ["makecache"]));
    }
    if cmd_exists("zypper").await {
        cmds.push(PrivilegedCommand::new(
            "zypper",
            ["--non-interactive", "refresh"],
        ));
    }
    if !cmds.is_empty() {
        root.run_privileged_commands(&cmds, None).await?;
    }
    if cmd_exists("flatpak").await {
        let output = Command::new("flatpak")
            .args(["update", "--appstream"])
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
    }
    if cmd_exists("fwupdmgr").await {
        let output = Command::new("fwupdmgr")
            .args(["refresh", "--force"])
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
    }
    Ok("Tüm depo katalogları ve firmware listeleri tazelendi.".into())
}

pub async fn clean_system_caches(root: &RootSession) -> Result<String, String> {
    let mut cmds = Vec::new();
    if cmd_exists("apt-get").await {
        cmds.push(PrivilegedCommand::new("apt-get", ["autoremove", "-y"]));
        cmds.push(PrivilegedCommand::new("apt-get", ["autoclean", "-y"]));
    }
    if cmd_exists("pacman").await {
        cmds.push(PrivilegedCommand::new("pacman", ["-Sc", "--noconfirm"]));
    }
    if cmd_exists("dnf").await && !std::path::Path::new("/run/ostree-booted").exists() {
        cmds.push(PrivilegedCommand::new("dnf", ["autoremove", "-y"]));
        cmds.push(PrivilegedCommand::new("dnf", ["clean", "all"]));
    }
    if cmd_exists("zypper").await {
        cmds.push(PrivilegedCommand::new(
            "zypper",
            ["--non-interactive", "clean", "--all"],
        ));
    }
    if !cmds.is_empty() {
        root.run_privileged_commands(&cmds, None).await?;
    }
    if cmd_exists("flatpak").await {
        let output = Command::new("flatpak")
            .args(["uninstall", "--unused", "-y"])
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
    }
    Ok("Gereksiz paketler, yetim bağımlılıklar ve eski önbellekler temizlendi.".into())
}

pub async fn hold_package(
    root: &RootSession,
    provider: &str,
    pkg_name: &str,
) -> Result<String, String> {
    match provider {
        "APT" => {
            let command = PrivilegedCommand::new("apt-mark", ["hold", "--", pkg_name]);
            root.run_privileged_commands(&[command], None).await?;
            Ok(format!("{} (APT) sürümü kilitlendi.", pkg_name))
        }
        "Flatpak" => {
            let out = Command::new("flatpak")
                .args(["mask", pkg_name])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).to_string());
            }
            Ok(format!("{} (Flatpak) sürümü kilitlendi.", pkg_name))
        }
        _ => Err("Bu kaynak için kilitleme desteklenmiyor.".into()),
    }
}

pub async fn unhold_package(
    root: &RootSession,
    provider: &str,
    pkg_name: &str,
) -> Result<String, String> {
    match provider {
        "APT" => {
            let command = PrivilegedCommand::new("apt-mark", ["unhold", "--", pkg_name]);
            root.run_privileged_commands(&[command], None).await?;
            Ok(format!("{} (APT) kilidi kaldırıldı.", pkg_name))
        }
        "Flatpak" => {
            let out = Command::new("flatpak")
                .args(["mask", "--remove", pkg_name])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).to_string());
            }
            Ok(format!("{} (Flatpak) kilidi kaldırıldı.", pkg_name))
        }
        _ => Err("Bu kaynak için kilit açma desteklenmiyor.".into()),
    }
}

pub async fn list_held_packages() -> Vec<(String, String)> {
    let mut held = Vec::new();
    if cmd_exists("apt-mark").await {
        if let Ok(out) = Command::new("apt-mark").arg("showhold").output().await {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let name = line.trim();
                if !name.is_empty() {
                    held.push(("APT".to_string(), name.to_string()));
                }
            }
        }
    }
    if cmd_exists("flatpak").await {
        if let Ok(out) = Command::new("flatpak").arg("mask").output().await {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let name = line.trim();
                if !name.is_empty() {
                    held.push(("Flatpak".to_string(), name.to_string()));
                }
            }
        }
    }
    held
}

pub async fn detect_providers() -> Vec<Box<dyn UpdateProvider>> {
    let all: Vec<Box<dyn UpdateProvider>> = vec![
        Box::new(AptProvider),
        Box::new(PacmanProvider),
        Box::new(AurProvider),
        Box::new(DnfProvider),
        Box::new(ZypperProvider),
        Box::new(RpmOstreeProvider),
        Box::new(NixOSProvider),
        Box::new(FlatpakProvider),
        Box::new(SnapProvider),
        Box::new(FwupdProvider),
    ];
    let mut active = Vec::new();
    for p in all {
        if p.is_available().await {
            active.push(p);
        }
    }
    active
}

pub struct AptProvider;
#[async_trait]
impl UpdateProvider for AptProvider {
    fn name(&self) -> &'static str {
        "APT"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("apt-get").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let running = get_running_processes().await;
        let output = Command::new("apt-get")
            .args(["-s", "-o", "Debug::NoLocking=true", "dist-upgrade"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines() {
            if let Some(rest) = line.strip_prefix("Inst ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 3 {
                    let name = parts[0].to_string();
                    let current = parts[1].trim_matches(&['[', ']'][..]).to_string();
                    let new_ver = parts[2].trim_matches(&['(', ')'][..]).to_string();
                    let is_run = is_pkg_running(&name, &running);
                    items.push(UpdateItem {
                        id: format!("apt:{}", name),
                        risk: estimate_risk(&name),
                        is_currently_running: is_run,
                        is_phased: false,
                        selected: !is_run,
                        name,
                        provider_name: "APT".into(),
                        current_version: current,
                        new_version: new_ver,
                        download_size_bytes: 0,
                    });
                }
            }
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.is_empty() {
            return None;
        }
        Some(vec![PrivilegedCommand {
            program: "apt-get".into(),
            args: ["-o", "Dpkg::Use-Pty=0", "install", "-y", "--only-upgrade"]
                .into_iter()
                .map(str::to_string)
                .chain(items.iter().map(|item| item.name.clone()))
                .collect(),
            env: vec![
                ("DEBIAN_FRONTEND".into(), "noninteractive".into()),
                ("TERM".into(), "dumb".into()),
            ],
            allow_failure: false,
        }])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
    async fn get_changelog(&self, item: &UpdateItem) -> Result<String, ProviderError> {
        let out = Command::new("apt-get")
            .args(["changelog", &item.name])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !out.status.success() {
            return Err(ProviderError::CommandFailed(
                "Değişiklik günlüğü alınamadı.".into(),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .take(35)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

pub struct PacmanProvider;
#[async_trait]
impl UpdateProvider for PacmanProvider {
    fn name(&self) -> &'static str {
        "Pacman"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("pacman").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let running = get_running_processes().await;
        let output = Command::new("pacman")
            .args(["-Qu"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[2] == "->" {
                let name = parts[0].to_string();
                let is_run = is_pkg_running(&name, &running);
                items.push(UpdateItem {
                    id: format!("pacman:{}", name),
                    risk: estimate_risk(&name),
                    is_currently_running: is_run,
                    is_phased: false,
                    selected: !is_run,
                    name,
                    provider_name: "Pacman".into(),
                    current_version: parts[1].to_string(),
                    new_version: parts[3].to_string(),
                    download_size_bytes: 0,
                });
            }
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.is_empty() {
            return None;
        }
        Some(vec![PrivilegedCommand {
            program: "pacman".into(),
            args: ["-S", "--noconfirm"]
                .into_iter()
                .map(str::to_string)
                .chain(items.iter().map(|item| item.name.clone()))
                .collect(),
            env: Vec::new(),
            allow_failure: false,
        }])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub struct AurProvider;
#[async_trait]
impl UpdateProvider for AurProvider {
    fn name(&self) -> &'static str {
        "AUR"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("yay").await || cmd_exists("paru").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let helper = if cmd_exists("yay").await {
            "yay"
        } else {
            "paru"
        };
        let output = Command::new(helper)
            .args(["-Qua"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[2] == "->" {
                let name = parts[0].to_string();
                items.push(UpdateItem {
                    id: format!("aur:{}", name),
                    risk: RiskLevel::Normal,
                    is_currently_running: false,
                    is_phased: false,
                    selected: true,
                    name,
                    provider_name: "AUR".into(),
                    current_version: parts[1].to_string(),
                    new_version: parts[3].to_string(),
                    download_size_bytes: 0,
                });
            }
        }
        Ok(items)
    }
    async fn apply_updates(
        &self,
        items: &[UpdateItem],
        progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        let helper = if cmd_exists("yay").await {
            "yay"
        } else {
            "paru"
        };
        let pkgs: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
        if pkgs.is_empty() {
            return Ok(());
        }
        let mut args = vec!["-S", "--noconfirm"];
        for p in &pkgs {
            args.push(p);
        }
        let mut child = Command::new(helper)
            .args(&args)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if let Some(stdout) = child.stdout.take() {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = progress_tx.send(UpdateProgress::Log(line)).await;
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
        if !status.success() {
            return Err(ProviderError::CommandFailed(
                "AUR güncellemesi başarısız oldu.".into(),
            ));
        }
        Ok(())
    }
}

pub struct DnfProvider;
#[async_trait]
impl UpdateProvider for DnfProvider {
    fn name(&self) -> &'static str {
        "DNF"
    }
    async fn is_available(&self) -> bool {
        !std::path::Path::new("/run/ostree-booted").exists() && cmd_exists("dnf").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let running = get_running_processes().await;
        let output = Command::new("dnf")
            .args(["check-update", "-q"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() && output.status.code() != Some(100) {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 && parts[0].contains('.') {
                let name = parts[0].split('.').next().unwrap_or(parts[0]).to_string();
                let is_run = is_pkg_running(&name, &running);
                items.push(UpdateItem {
                    id: format!("dnf:{}", name),
                    risk: estimate_risk(&name),
                    is_currently_running: is_run,
                    is_phased: false,
                    selected: !is_run,
                    name,
                    provider_name: "DNF".into(),
                    current_version: "Kurulu".into(),
                    new_version: parts[1].to_string(),
                    download_size_bytes: 0,
                });
            }
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.is_empty() {
            return None;
        }
        Some(vec![PrivilegedCommand {
            program: "dnf".into(),
            args: ["upgrade", "-y"]
                .into_iter()
                .map(str::to_string)
                .chain(items.iter().map(|item| item.name.clone()))
                .collect(),
            env: Vec::new(),
            allow_failure: false,
        }])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub struct ZypperProvider;
#[async_trait]
impl UpdateProvider for ZypperProvider {
    fn name(&self) -> &'static str {
        "Zypper"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("zypper").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let output = Command::new("zypper")
            .args(["--non-interactive", "list-updates"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines().skip(4) {
            let cols: Vec<&str> = line.split('|').collect();
            if cols.len() >= 5 {
                let name = cols[2].trim().to_string();
                items.push(UpdateItem {
                    id: format!("zypper:{}", name),
                    risk: estimate_risk(&name),
                    is_currently_running: false,
                    is_phased: false,
                    selected: true,
                    name,
                    provider_name: "Zypper".into(),
                    current_version: cols[3].trim().to_string(),
                    new_version: cols[4].trim().to_string(),
                    download_size_bytes: 0,
                });
            }
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.is_empty() {
            return None;
        }
        Some(vec![PrivilegedCommand {
            program: "zypper".into(),
            args: ["--non-interactive", "update"]
                .into_iter()
                .map(str::to_string)
                .chain(items.iter().map(|item| item.name.clone()))
                .collect(),
            env: Vec::new(),
            allow_failure: false,
        }])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub struct FlatpakProvider;
#[async_trait]
impl UpdateProvider for FlatpakProvider {
    fn name(&self) -> &'static str {
        "Flatpak"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("flatpak").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let running = get_running_processes().await;
        let output = Command::new("flatpak")
            .args(["remote-ls", "--updates", "--columns=application,version"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            let app_id = parts.first().unwrap_or(&"").trim();
            if !app_id.is_empty() {
                let is_run = is_pkg_running(app_id, &running);
                items.push(UpdateItem {
                    id: format!("flatpak:{}", app_id),
                    name: app_id.to_string(),
                    provider_name: "Flatpak".into(),
                    current_version: "Kurulu".into(),
                    new_version: parts.get(1).unwrap_or(&"Yeni").trim().to_string(),
                    download_size_bytes: 0,
                    risk: RiskLevel::Normal,
                    is_currently_running: is_run,
                    is_phased: false,
                    selected: !is_run,
                });
            }
        }
        Ok(items)
    }
    async fn apply_updates(
        &self,
        items: &[UpdateItem],
        progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        for item in items {
            let mut child = Command::new("flatpak")
                .args(["update", "-y", &item.name])
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
            if let Some(stdout) = child.stdout.take() {
                let mut reader = BufReader::new(stdout).lines();
                while let Some(line) = reader
                    .next_line()
                    .await
                    .map_err(|error| ProviderError::CommandFailed(error.to_string()))?
                {
                    let _ = progress_tx.send(UpdateProgress::Log(line)).await;
                }
            }
            let status = child
                .wait()
                .await
                .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
            if !status.success() {
                return Err(ProviderError::CommandFailed(format!(
                    "Flatpak güncellemesi başarısız: {}",
                    item.name
                )));
            }
        }
        Ok(())
    }
    async fn get_changelog(&self, item: &UpdateItem) -> Result<String, ProviderError> {
        let out = Command::new("flatpak")
            .args(["remote-info", "flathub", &item.name])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .take(25)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

pub struct SnapProvider;
#[async_trait]
impl UpdateProvider for SnapProvider {
    fn name(&self) -> &'static str {
        "Snap"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("snap").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let running = get_running_processes().await;
        let output = Command::new("snap")
            .args(["refresh", "--list"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        for line in stdout.lines().skip(1) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                let name = parts[0].to_string();
                let is_run = is_pkg_running(&name, &running);
                items.push(UpdateItem {
                    id: format!("snap:{}", name),
                    is_currently_running: is_run,
                    is_phased: false,
                    selected: !is_run,
                    name,
                    provider_name: "Snap".into(),
                    current_version: "Kurulu".into(),
                    new_version: parts[1].to_string(),
                    download_size_bytes: 0,
                    risk: RiskLevel::Normal,
                });
            }
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.is_empty() {
            return None;
        }
        Some(vec![PrivilegedCommand::new(
            "snap",
            std::iter::once("refresh".to_string())
                .chain(items.iter().map(|item| item.name.clone())),
        )])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub struct FwupdProvider;
#[async_trait]
impl UpdateProvider for FwupdProvider {
    fn name(&self) -> &'static str {
        "fwupd"
    }
    async fn is_available(&self) -> bool {
        cmd_exists("fwupdmgr").await
    }
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let output = Command::new("fwupdmgr")
            .args(["get-updates", "--json"])
            .output()
            .await
            .map_err(|e| ProviderError::CommandFailed(e.to_string()))?;
        if output.status.code() == Some(2) {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut items = Vec::new();
        if stdout.contains("\"Releases\"") {
            items.push(UpdateItem {
                id: "fwupd:device".into(),
                name: "Donanım / BIOS Firmware Güncellemesi".into(),
                provider_name: "fwupd".into(),
                current_version: "Mevcut".into(),
                new_version: "Yeni Sürüm".into(),
                download_size_bytes: 0,
                risk: RiskLevel::CriticalFirmware,
                is_currently_running: false,
                is_phased: false,
                selected: true,
            });
        }
        Ok(items)
    }
    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        (!items.is_empty()).then(|| vec![PrivilegedCommand::new("fwupdmgr", ["update", "-y"])])
    }
    async fn apply_updates(
        &self,
        _items: &[UpdateItem],
        _progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub async fn manage_package_manager(
    root: &RootSession,
    manager_name: &str,
    install: bool,
    log_tx: mpsc::Sender<String>,
) -> Result<String, String> {
    let protected = [
        "APT / dpkg",
        "Pacman",
        "DNF / RPM",
        "Zypper",
        "rpm-ostree",
        "NixOS",
    ];
    if protected.contains(&manager_name) {
        return Err(format!(
            "{} sistemin çekirdek paket yöneticisidir; güvenlik nedeniyle kaldırılamaz veya değiştirilemez.",
            manager_name
        ));
    }

    let native = if std::path::Path::new("/run/ostree-booted").exists() {
        "rpm-ostree"
    } else if is_nixos_host() {
        "nix"
    } else if cmd_exists("apt-get").await {
        "apt"
    } else if cmd_exists("dnf").await {
        "dnf"
    } else if cmd_exists("pacman").await {
        "pacman"
    } else if cmd_exists("zypper").await {
        "zypper"
    } else {
        "unknown"
    };

    if manager_name == "Homebrew" {
        if install {
            let _ = log_tx
                .send("Homebrew kurulum betiği çalıştırılıyor (NONINTERACTIVE=1)...".into())
                .await;
            let child = Command::new("bash")
                .args([
                    "-c",
                    r#"NONINTERACTIVE=1 /bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)""#,
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let status = stream_child_output(child, log_tx).await?;
            if !status.success() {
                return Err("Homebrew kurulumu başarısız oldu.".into());
            }
            return Ok("Homebrew başarıyla kuruldu.".into());
        } else {
            let _ = log_tx
                .send("Homebrew kaldırma betiği çalıştırılıyor...".into())
                .await;
            let child = Command::new("bash")
                .args([
                    "-c",
                    r#"NONINTERACTIVE=1 /bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/uninstall.sh)""#,
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let status = stream_child_output(child, log_tx).await?;
            if !status.success() {
                return Err("Homebrew kaldırma işlemi başarısız oldu.".into());
            }
            return Ok("Homebrew kaldırıldı.".into());
        }
    }

    let flatpak_remote = "https://dl.flathub.org/repo/flathub.flatpakrepo";
    let commands = match (manager_name, native, install) {
        ("Flatpak", "apt", true) => vec![
            PrivilegedCommand::new("apt-get", ["update"]),
            PrivilegedCommand::new("apt-get", ["install", "-y", "--", "flatpak"])
                .with_env("DEBIAN_FRONTEND", "noninteractive"),
            PrivilegedCommand::new(
                "flatpak",
                ["remote-add", "--if-not-exists", "flathub", flatpak_remote],
            ),
        ],
        ("Flatpak", "apt", false) => {
            vec![
                PrivilegedCommand::new("apt-get", ["remove", "-y", "--", "flatpak"])
                    .with_env("DEBIAN_FRONTEND", "noninteractive"),
            ]
        }
        ("Flatpak", "dnf", true) => vec![
            PrivilegedCommand::new("dnf", ["install", "-y", "--", "flatpak"]),
            PrivilegedCommand::new(
                "flatpak",
                ["remote-add", "--if-not-exists", "flathub", flatpak_remote],
            ),
        ],
        ("Flatpak", "dnf", false) => {
            vec![PrivilegedCommand::new(
                "dnf",
                ["remove", "-y", "--", "flatpak"],
            )]
        }
        ("Flatpak", "pacman", true) => vec![
            PrivilegedCommand::new("pacman", ["-S", "--noconfirm", "--", "flatpak"]),
            PrivilegedCommand::new(
                "flatpak",
                ["remote-add", "--if-not-exists", "flathub", flatpak_remote],
            ),
        ],
        ("Flatpak", "pacman", false) => {
            vec![PrivilegedCommand::new(
                "pacman",
                ["-Rns", "--noconfirm", "--", "flatpak"],
            )]
        }
        ("Flatpak", "zypper", true) => vec![
            PrivilegedCommand::new("zypper", ["--non-interactive", "install", "--", "flatpak"]),
            PrivilegedCommand::new(
                "flatpak",
                ["remote-add", "--if-not-exists", "flathub", flatpak_remote],
            ),
        ],
        ("Flatpak", "zypper", false) => vec![PrivilegedCommand::new(
            "zypper",
            ["--non-interactive", "remove", "--", "flatpak"],
        )],
        ("Snap", "apt", true) => vec![
            PrivilegedCommand::new("apt-get", ["update"]),
            PrivilegedCommand::new("apt-get", ["install", "-y", "--", "snapd"])
                .with_env("DEBIAN_FRONTEND", "noninteractive"),
            PrivilegedCommand::new("systemctl", ["enable", "--now", "snapd.socket"]),
        ],
        ("Snap", "apt", false) => vec![
            PrivilegedCommand::new(
                "systemctl",
                ["disable", "--now", "snapd.socket", "snapd.service"],
            )
            .allow_failure(),
            PrivilegedCommand::new("apt-get", ["purge", "-y", "--", "snapd"])
                .with_env("DEBIAN_FRONTEND", "noninteractive"),
        ],
        ("Snap", "dnf", true) => vec![
            PrivilegedCommand::new("dnf", ["install", "-y", "--", "snapd"]),
            PrivilegedCommand::new("systemctl", ["enable", "--now", "snapd.socket"]),
            PrivilegedCommand::new("ln", ["-sf", "/var/lib/snapd/snap", "/snap"]),
        ],
        ("Snap", "dnf", false) => vec![
            PrivilegedCommand::new("systemctl", ["disable", "--now", "snapd.socket"])
                .allow_failure(),
            PrivilegedCommand::new("dnf", ["remove", "-y", "--", "snapd"]),
        ],
        ("Snap", "zypper", true) => vec![
            PrivilegedCommand::new("zypper", ["--non-interactive", "install", "--", "snapd"]),
            PrivilegedCommand::new("systemctl", ["enable", "--now", "snapd.socket"]),
        ],
        ("Snap", "zypper", false) => vec![
            PrivilegedCommand::new("systemctl", ["disable", "--now", "snapd.socket"])
                .allow_failure(),
            PrivilegedCommand::new("zypper", ["--non-interactive", "remove", "--", "snapd"]),
        ],
        ("fwupd", "apt", true) => vec![
            PrivilegedCommand::new("apt-get", ["update"]),
            PrivilegedCommand::new("apt-get", ["install", "-y", "--", "fwupd"])
                .with_env("DEBIAN_FRONTEND", "noninteractive"),
        ],
        ("fwupd", "apt", false) => {
            vec![
                PrivilegedCommand::new("apt-get", ["remove", "-y", "--", "fwupd"])
                    .with_env("DEBIAN_FRONTEND", "noninteractive"),
            ]
        }
        ("fwupd", "dnf", true) => {
            vec![PrivilegedCommand::new(
                "dnf",
                ["install", "-y", "--", "fwupd"],
            )]
        }
        ("fwupd", "dnf", false) => {
            vec![PrivilegedCommand::new(
                "dnf",
                ["remove", "-y", "--", "fwupd"],
            )]
        }
        ("fwupd", "pacman", true) => {
            vec![PrivilegedCommand::new(
                "pacman",
                ["-S", "--noconfirm", "--", "fwupd"],
            )]
        }
        ("fwupd", "pacman", false) => {
            vec![PrivilegedCommand::new(
                "pacman",
                ["-Rns", "--noconfirm", "--", "fwupd"],
            )]
        }
        ("fwupd", "zypper", true) => vec![PrivilegedCommand::new(
            "zypper",
            ["--non-interactive", "install", "--", "fwupd"],
        )],
        ("fwupd", "zypper", false) => vec![PrivilegedCommand::new(
            "zypper",
            ["--non-interactive", "remove", "--", "fwupd"],
        )],
        _ => {
            return Err(format!(
                "{} için bu dağıtımda ({}) otomatik {} komutu desteklenmiyor.",
                manager_name,
                native,
                if install { "kurulum" } else { "kaldırma" }
            ));
        }
    };

    root.run_privileged_commands(&commands, Some(log_tx))
        .await?;
    Ok(format!(
        "{} başarıyla {}.",
        manager_name,
        if install { "kuruldu" } else { "kaldırıldı" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update_item(name: &str) -> UpdateItem {
        UpdateItem {
            id: name.into(),
            name: name.into(),
            provider_name: String::new(),
            current_version: String::new(),
            new_version: String::new(),
            download_size_bytes: 0,
            risk: RiskLevel::Normal,
            is_currently_running: false,
            is_phased: false,
            selected: true,
        }
    }

    #[test]
    fn privileged_update_commands_keep_package_names_as_individual_arguments() {
        let package_names = vec!["pkg-one".to_string(), "pkg;not-a-shell-command".to_string()];
        let items: Vec<_> = package_names.iter().map(|name| update_item(name)).collect();
        let providers: [&dyn UpdateProvider; 4] =
            [&AptProvider, &PacmanProvider, &DnfProvider, &ZypperProvider];

        for provider in providers {
            let commands = provider
                .privileged_update_commands(&items)
                .expect("provider should expose its privileged update command");
            let command = &commands[0];
            assert!(!command.program.is_empty());
            assert!(
                command.args.ends_with(&package_names),
                "{} did not preserve package arguments",
                provider.name()
            );
        }
    }

    #[test]
    fn privileged_update_commands_are_absent_for_empty_selections() {
        let providers: [&dyn UpdateProvider; 6] = [
            &AptProvider,
            &PacmanProvider,
            &DnfProvider,
            &ZypperProvider,
            &SnapProvider,
            &FwupdProvider,
        ];
        for provider in providers {
            assert!(provider.privileged_update_commands(&[]).is_none());
        }
    }

    #[test]
    fn snap_and_firmware_updates_use_the_authorized_command_runner() {
        let snap_items = [update_item("snap-one"), update_item("snap-two")];
        let snap_commands = SnapProvider
            .privileged_update_commands(&snap_items)
            .expect("Snap updates should use the authorized command runner");
        assert_eq!(snap_commands[0].program, "snap");
        assert_eq!(snap_commands[0].args, ["refresh", "snap-one", "snap-two"]);

        let firmware_item = [update_item("firmware")];
        let firmware_commands = FwupdProvider
            .privileged_update_commands(&firmware_item)
            .expect("firmware updates should use the authorized command runner");
        assert_eq!(firmware_commands[0].program, "fwupdmgr");
        assert_eq!(firmware_commands[0].args, ["update", "-y"]);
    }

    #[tokio::test]
    async fn privileged_commands_require_authorization_before_execution() {
        let root = RootSession::new();
        let error = root
            .run_privileged_commands(
                &[PrivilegedCommand::new("true", std::iter::empty::<&str>())],
                None,
            )
            .await
            .expect_err("commands must not trigger an implicit authorization prompt");
        assert!(error.contains("önceden onaylanmadı"));
    }
}
