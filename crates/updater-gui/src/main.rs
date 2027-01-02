mod i18n;
use futures::sink::SinkExt;
use iced::stream;
use iced::theme::Palette;
use iced::widget::{
    button, checkbox, column, container, horizontal_rule, image, row, scrollable, svg, text_input,
    vertical_rule, Space,
};
use iced::{window, Alignment, Color, Element, Length, Subscription, Task, Theme};
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::process::Command;
use tokio::sync::mpsc;
use updater_core::{
    AppDetailMetadata, AppSearchResult, PrivilegedCommand, RiskLevel, UpdateItem, UpdateProgress,
};
use updater_providers::{
    add_github_app, check_cherrypit_update, check_github_apps, cherrypit_icon_path,
    clean_system_caches, detect_providers, fetch_app_detail_metadata, get_featured_apps,
    get_installed_applications, github_apps, hold_package, install_application,
    install_local_package_file, launch_application, list_held_packages, manage_package_manager,
    pick_github_app_file, pick_local_package_file, remove_application, remove_github_app,
    repair_package_locks_and_state, run_privileged_helper, search_applications,
    sync_all_repositories, unhold_package, update_cherrypit, update_github_app, GithubApp,
    GithubAppUpdate, GithubAppsCheck, RootSession,
};

const CHERRY_PRIMARY: Color = Color::from_rgb(0.58, 0.09, 0.22);
const CHERRY_HOVER: Color = Color::from_rgb(0.72, 0.12, 0.27);
const CHERRY_DARK: Color = Color::from_rgb(0.38, 0.05, 0.14);
const BG_DARK: Color = Color::from_rgb(0.11, 0.10, 0.12);
const SIDEBAR_BG: Color = Color::from_rgb(0.08, 0.07, 0.09);
const CARD_BG: Color = Color::from_rgb(0.15, 0.14, 0.17);
const CARD_BORDER: Color = Color::from_rgb(0.24, 0.19, 0.22);

fn sanitize_terminal_line(raw: &str) -> String {
    let last_segment = raw
        .split('\r')
        .rev()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("");

    let mut clean = String::with_capacity(last_segment.len());
    let mut chars = last_segment.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some(&'[') => {
                    let _ = chars.next();
                    while let Some(&nc) = chars.peek() {
                        let _ = chars.next();
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(&']') => {
                    let _ = chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' || nc == '\\' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\x08' {
            clean.pop();
        } else if c == '\t' {
            clean.push_str("    ");
        } else if ('\u{2500}'..='\u{259F}').contains(&c) {
            match c {
                '\u{2580}'..='\u{259F}' => clean.push('#'),
                '\u{2514}' | '\u{251C}' => clean.push_str("|-"),
                _ => clean.push('-'),
            }
        } else if c == '\u{FFFD}' {
        } else if !c.is_control() {
            clean.push(c);
        }
    }
    clean.trim_end().to_string()
}

#[derive(Debug, Clone, Default)]
struct DownloadProgressState {
    downloaded_bytes: Option<u64>,
    total_bytes: Option<u64>,
    percent: Option<f32>,
    phase: String,
}

fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

fn format_ratio_human(downloaded: u64, total: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let t = total as f64;
    let d = downloaded as f64;
    if t >= TB {
        format!("{:.2} / {:.2} TB", d / TB, t / TB)
    } else if t >= GB {
        format!("{:.2} / {:.2} GB", d / GB, t / GB)
    } else if t >= MB {
        format!("{:.1} / {:.1} MB", d / MB, t / MB)
    } else if t >= KB {
        format!("{:.0} / {:.0} KB", d / KB, t / KB)
    } else {
        format!("{} / {} B", downloaded, total)
    }
}

fn parse_size_token(num_str: &str, unit_str: &str) -> Option<u64> {
    let clean_num = num_str.replace(',', ".");
    let val: f64 = clean_num.parse().ok()?;
    let u = unit_str.trim().to_uppercase();
    let mult = match u.as_str() {
        "B" | "BYTES" => 1.0,
        "KB" | "KIB" | "K" => 1024.0,
        "MB" | "MIB" | "M" => 1024.0 * 1024.0,
        "GB" | "GIB" | "G" => 1024.0 * 1024.0 * 1024.0,
        "TB" | "TIB" | "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((val * mult) as u64)
}

fn update_download_progress_from_line(line: &str, state: &mut DownloadProgressState) {
    if let Some(raw_total) = line.strip_prefix("__TOTAL_BYTES__:") {
        if let Ok(t) = raw_total.trim().parse::<u64>() {
            state.total_bytes = Some(t);
            state.downloaded_bytes = Some(0);
            state.percent = Some(0.0);
        }
        return;
    }

    // APT Status-Fd çıktısı: dlstatus:1:45.20:Downloading... veya pmstatus:pkg:80.00:Installing...
    if line.starts_with("dlstatus:") || line.starts_with("pmstatus:") {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 3 {
            if let Ok(pct) = parts[2].trim().parse::<f32>() {
                let clamped = pct.clamp(0.0, 100.0);
                state.percent = Some(clamped);
                if let Some(total) = state.total_bytes {
                    state.downloaded_bytes =
                        Some(((total as f64) * (clamped as f64 / 100.0)) as u64);
                }
            }
        }
        return;
    }
    let lower = line.to_lowercase();
    if lower.contains("unpacking")
        || lower.contains("setting up")
        || lower.contains(i18n::tr(
            i18n::Lang::load_saved_or_system(),
            i18n::MsgKey::AutoMsg1,
        ))
        || lower.contains("kuruluyor")
    {
        state.phase = i18n::tr(
            i18n::Lang::load_saved_or_system(),
            i18n::MsgKey::InstallingPhase,
        )
        .into();
        if state.percent.unwrap_or(0.0) < 75.0 {
            state.percent = Some(75.0);
            if let Some(t) = state.total_bytes {
                state.downloaded_bytes = Some(((t as f64) * 0.75) as u64);
            }
        }
    } else if lower.contains("downloading")
        || lower.contains("get:")
        || lower.contains("indiriliyor")
    {
        state.phase = i18n::tr_fmt(
            i18n::Lang::load_saved_or_system(),
            i18n::MsgKey::DownloadProgress,
            &["", ""],
        );
        let next_pct = state.percent.unwrap_or(0.0) + 4.0;
        let clamped = next_pct.min(70.0);
        state.percent = Some(clamped);
        if let Some(t) = state.total_bytes {
            state.downloaded_bytes = Some(((t as f64) * (clamped as f64 / 100.0)) as u64);
        }
    }

    // Yüzde ayrıştır (ör. "42%" veya "%42" veya "42.5%")
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for (idx, tok) in tokens.iter().enumerate() {
        let trimmed = tok.trim_matches(&['(', ')', '[', ']', ',', ';'][..]);
        if let Some(num) = trimmed
            .strip_suffix('%')
            .or_else(|| trimmed.strip_prefix('%'))
        {
            if let Ok(pct) = num.replace(',', ".").parse::<f32>() {
                if (0.0..=100.0).contains(&pct) {
                    state.percent = Some(pct);
                }
            }
        }

        // "45.2 MB / 161.8 MB" veya "45.2MB/161.8MB" kalıplarını yakala
        if *tok == "/" && idx >= 2 && idx + 2 < tokens.len() {
            if let (Some(d_bytes), Some(t_bytes)) = (
                parse_size_token(tokens[idx - 2], tokens[idx - 1]),
                parse_size_token(tokens[idx + 1], tokens[idx + 2]),
            ) {
                if t_bytes > 0 {
                    state.downloaded_bytes = Some(d_bytes);
                    state.total_bytes = Some(t_bytes);
                    state.percent =
                        Some(((d_bytes as f64 / t_bytes as f64) * 100.0).min(100.0) as f32);
                }
            }
        } else if let Some((left, right)) = trimmed.split_once('/') {
            // "12.4MB/80.0MB" birleşik formatı
            let split_val_unit = |s: &str| -> Option<(String, String)> {
                let pos = s.find(|c: char| c.is_alphabetic())?;
                Some((s[..pos].to_string(), s[pos..].to_string()))
            };
            if let (Some((ln, lu)), Some((rn, ru))) = (split_val_unit(left), split_val_unit(right))
            {
                if let (Some(d_bytes), Some(t_bytes)) =
                    (parse_size_token(&ln, &lu), parse_size_token(&rn, &ru))
                {
                    if t_bytes > 0 {
                        state.downloaded_bytes = Some(d_bytes);
                        state.total_bytes = Some(t_bytes);
                        state.percent =
                            Some(((d_bytes as f64 / t_bytes as f64) * 100.0).min(100.0) as f32);
                    }
                }
            }
        }

        // Flatpak bilgi satırındaki toplam boyutu yakala (ör. "161,8 MB")
        if state.total_bytes.is_none() && idx >= 1 {
            if let Some(t_bytes) =
                parse_size_token(tokens[idx - 1].trim_start_matches('<'), trimmed)
            {
                if t_bytes >= 1024 && !lower.contains("/s") {
                    state.total_bytes = Some(t_bytes);
                }
            }
        }
    }

    // Toplam boyut ve yüzde biliniyorsa ama inen bayt henüz ayrı yazılmadıysa hesapla
    if let (Some(total), Some(pct)) = (state.total_bytes, state.percent) {
        if state.downloaded_bytes.is_none() || pct > 0.0 {
            state.downloaded_bytes = Some(((total as f64) * (pct as f64 / 100.0)) as u64);
        }
    }
}

fn build_progress_ring_svg(progress: Option<f32>, _spinner_deg: f32) -> String {
    let r = 42.0_f32;
    let circumference = std::f32::consts::TAU * r; // ~263.89
    let pct = progress.unwrap_or(0.0).clamp(0.0, 100.0);
    let filled = (pct / 100.0) * circumference;
    let remaining = (circumference - filled).max(0.0);

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <circle cx="50" cy="50" r="42" fill="none" stroke="#38222B" stroke-width="8" />
            <circle cx="50" cy="50" r="42" fill="none" stroke="#C91F4A" stroke-width="8"
                    stroke-linecap="round"
                    stroke-dasharray="{:.2} {:.2}"
                    transform="rotate(-90 50 50)" />
        </svg>"##,
        filled, remaining
    )
}

fn cherry_theme() -> Theme {
    Theme::custom(
        "CherryPit".to_string(),
        Palette {
            background: BG_DARK,
            text: Color::from_rgb(0.94, 0.92, 0.93),
            primary: CHERRY_PRIMARY,
            success: Color::from_rgb(0.22, 0.75, 0.48),
            danger: Color::from_rgb(0.85, 0.22, 0.28),
        },
    )
}

fn cherry_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let base = button::Style {
        background: Some(CHERRY_PRIMARY.into()),
        text_color: Color::WHITE,
        border: iced::Border {
            radius: 8.0.into(),
            width: 1.0,
            color: CHERRY_HOVER,
        },
        ..Default::default()
    };

    match status {
        button::Status::Active => base,
        button::Status::Hovered => button::Style {
            background: Some(CHERRY_HOVER.into()),
            ..base
        },
        button::Status::Pressed => button::Style {
            background: Some(CHERRY_DARK.into()),
            ..base
        },
        button::Status::Disabled => button::Style {
            background: Some(Color::from_rgb(0.22, 0.14, 0.17).into()),
            text_color: Color::from_rgb(0.55, 0.50, 0.52),
            border: iced::Border {
                radius: 8.0.into(),
                width: 1.0,
                color: Color::from_rgb(0.28, 0.18, 0.21),
            },
            ..base
        },
    }
}

fn subtle_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let base = button::Style {
        background: Some(Color::from_rgb(0.19, 0.16, 0.19).into()),
        text_color: Color::from_rgb(0.90, 0.86, 0.88),
        border: iced::Border {
            radius: 8.0.into(),
            width: 1.0,
            color: Color::from_rgb(0.32, 0.20, 0.25),
        },
        ..Default::default()
    };

    match status {
        button::Status::Hovered => button::Style {
            background: Some(CHERRY_PRIMARY.into()),
            text_color: Color::WHITE,
            ..base
        },
        _ => base,
    }
}

fn card_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(
            if matches!(status, button::Status::Hovered) {
                Color::from_rgb(0.18, 0.15, 0.20)
            } else {
                CARD_BG
            }
            .into(),
        ),
        text_color: Color::from_rgb(0.94, 0.92, 0.93),
        border: iced::Border {
            radius: 12.0.into(),
            width: 1.0,
            color: if matches!(status, button::Status::Hovered) {
                CHERRY_HOVER
            } else {
                CARD_BORDER
            },
        },
        ..Default::default()
    }
}

fn sidebar_nav_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let bg = if active {
            Some(Color::from_rgb(0.28, 0.10, 0.16).into())
        } else if matches!(status, button::Status::Hovered) {
            Some(Color::from_rgb(0.16, 0.13, 0.16).into())
        } else {
            None
        };

        button::Style {
            background: bg,
            text_color: if active {
                Color::WHITE
            } else {
                Color::from_rgb(0.80, 0.76, 0.78)
            },
            border: iced::Border {
                radius: 8.0.into(),
                width: if active { 1.0 } else { 0.0 },
                color: CHERRY_PRIMARY,
            },
            ..Default::default()
        }
    }
}

fn ensure_single_instance() -> bool {
    let pid_file = "/tmp/cherrypit.pid";
    if let Ok(existing_pid) = fs::read_to_string(pid_file) {
        let pid = existing_pid.trim();
        if !pid.is_empty() && Path::new(&format!("/proc/{}", pid)).exists() {
            let _ = std::process::Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.gnome.Shell",
                    "--object-path",
                    "/org/gnome/Shell",
                    "--method",
                    "org.gnome.Shell.Eval",
                    "global.get_window_actors().forEach(a => { let w = a.get_meta_window(); if (w && w.get_title().includes('CherryPit')) w.activate(global.get_current_time()); })",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            return false;
        }
    }
    let _ = fs::write(pid_file, std::process::id().to_string());
    true
}

pub fn main() -> iced::Result {
    if std::env::args().nth(1).as_deref() == Some("--cherrypit-privileged-helper") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|error| {
                eprintln!("Yetkili yardımcı çalışma zamanı başlatılamadı: {error}");
                std::process::exit(1);
            });
        if let Err(error) = runtime.block_on(run_privileged_helper()) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }

    if !ensure_single_instance() {
        return Ok(());
    }

    let mut win_settings = window::Settings::default();
    win_settings.size = iced::Size::new(1280.0, 820.0);
    #[cfg(target_os = "linux")]
    {
        win_settings.platform_specific.application_id = "cherrypit".to_string();
    }

    let res = iced::application(
        i18n::tr(i18n::Lang::load_saved_or_system(), i18n::MsgKey::AppTitle),
        App::update,
        App::view,
    )
    .theme(|_| cherry_theme())
    .subscription(App::subscription)
    .window(win_settings)
    .font(std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").expect("font okunamadi"))
    .font(
        std::fs::read("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")
            .expect("font okunamadi"),
    )
    .font(
        std::fs::read("/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf")
            .expect("font okunamadi"),
    )
    .font(
        std::fs::read("/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf")
            .expect("font okunamadi"),
    )
    .default_font(iced::Font::with_name("DejaVu Sans"))
    .run_with(App::new);

    let _ = fs::remove_file("/tmp/cherrypit.pid");
    res
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Page {
    Discover(String),
    InstalledApps,
    SearchResults,
    AppDetail,
    Updates,
    GithubApps,
    HeldPackages,
    Maintenance,
    Managers,
}

#[derive(Debug, Clone)]
enum JobKind {
    Updates {
        items: Vec<UpdateItem>,
        take_snapshot: bool,
    },
    InstallApp {
        provider: String,
        name: String,
    },
    RemoveApp {
        provider: String,
        name: String,
    },
    InstallLocalFile {
        file_path: String,
    },
    ManageManager {
        name: String,
        install: bool,
    },
    GithubAppUpdate {
        repository: String,
        path: String,
    },
}

#[derive(Debug, Clone)]
struct ActiveJob {
    id: u64,
    kind: JobKind,
    root: RootSession,
    cancel_flag: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
enum Message {
    LanguageChanged(i18n::Lang),
    ToggleLangPicker,
    LangSearchChanged(String),
    SelectPage(Page),
    OpenAppDetail(AppSearchResult),
    DetailMetadataLoaded(AppDetailMetadata),
    ZoomScreenshot(Option<String>),
    SelectDetailSource(String, String, bool),
    PickLocalPackage,
    LocalPackagePicked(Option<String>),
    FeaturedLoaded(Vec<AppSearchResult>),
    InstalledLoaded(Vec<AppSearchResult>),
    GithubAppsLoaded(Result<Vec<GithubApp>, String>),
    GithubAppsChecked(Result<GithubAppsCheck, String>),
    GithubRepositoryChanged(String),
    GithubPathChanged(String),
    GithubVersionChanged(String),
    GithubAssetChanged(String),
    PickGithubAppFile,
    GithubAppFilePicked(Option<String>),
    AddGithubApp,
    GithubAppAdded(Result<(), String>),
    UpdateGithubApp(String, String),
    RemoveGithubApp(String, String),
    GithubAppRemoved(Result<(), String>),
    AuthCompleted(Result<(), String>),
    RequestAuth,
    ScanStarted,
    SyncRepos,
    SyncFinished(Result<String, String>),
    ScanCompleted(
        Vec<UpdateItem>,
        Vec<(String, String)>,
        Vec<String>,
        Vec<String>,
        bool,
        bool,
    ),
    ToggleItem(usize, bool),
    ToggleSelectAll(bool),
    SelectAllPacman,
    ToggleSnapshot(bool),
    ToggleTimer,
    TimerToggled(bool),
    ToggleConsole,
    StartUpdates,
    ManagersLoaded((Vec<ManagerInfo>, usize, usize)),
    InstallManager(String),
    RemoveManager(String),
    RequestCancel,
    StreamLog(String),
    TickSpinner,
    StreamFinished(Result<(), String>),
    FetchChangelog(usize),
    ChangelogLoaded(String, Result<String, String>),
    RunRepair,
    RepairFinished(Result<String, String>),
    RunCleanup,
    CleanupFinished(Result<String, String>),
    HoldItem(usize),
    HoldFinished(Result<String, String>),
    UnholdItem(String, String),
    UnholdFinished(Result<String, String>),
    SearchQueryChanged(String),
    RunAppSearch,
    CancelAppSearch,
    AppSearchCompleted(u64, Vec<AppSearchResult>),
    InstallApp(String, String),
    RemoveApp(String, String),
    LaunchApp(String, String),
}

struct App {
    lang: i18n::Lang,
    lang_search_query: String,
    lang_picker_open: bool,
    current_page: Page,
    previous_page: Page,
    selected_app: Option<AppSearchResult>,
    detail_metadata: Option<AppDetailMetadata>,
    is_loading_detail: bool,
    zoomed_screenshot: Option<String>,
    root_session: RootSession,
    is_authenticated: bool,
    featured_apps: Vec<AppSearchResult>,
    is_loading_featured: bool,
    installed_apps: Vec<AppSearchResult>,
    is_loading_installed: bool,
    github_apps: Vec<GithubApp>,
    github_app_updates: Vec<GithubAppUpdate>,
    github_repository_input: String,
    github_path_input: String,
    github_version_input: String,
    github_asset_input: String,
    github_apps_error: Option<String>,
    is_checking_github_apps: bool,
    items: Vec<UpdateItem>,
    held_items: Vec<(String, String)>,
    active_providers: Vec<String>,
    errors: Vec<String>,
    maintainer_notes: Vec<String>,
    logs: Vec<String>,
    show_console: bool,
    is_scanning: bool,
    is_syncing: bool,
    is_unpacking: bool,
    active_job: Option<ActiveJob>,
    download_progress: DownloadProgressState,
    spinner_angle: f32,
    job_counter: u64,
    has_timeshift: bool,
    take_snapshot: bool,
    timer_enabled: bool,
    managers_cache: Vec<ManagerInfo>,
    appimage_store_count: usize,
    tarball_store_count: usize,
    search_query: String,
    search_results: Vec<AppSearchResult>,
    is_searching_apps: bool,
    search_gen: u64,
}

fn remap_discover_category(cat: &str, old_lang: i18n::Lang, new_lang: i18n::Lang) -> String {
    let keys = [
        i18n::MsgKey::CatDiscover,
        i18n::MsgKey::CatFeatured,
        i18n::MsgKey::CatProductivity,
        i18n::MsgKey::CatDevelopment,
        i18n::MsgKey::CatGames,
    ];
    for key in keys {
        if cat == i18n::tr(old_lang, key) {
            return i18n::tr(new_lang, key).to_string();
        }
    }
    cat.to_string()
}

impl App {
    fn ltxt<'a>(
        &self,
        content: impl iced::widget::text::IntoFragment<'a>,
    ) -> iced::widget::Text<'a> {
        iced::widget::text(content).font(self.lang.latin_font())
    }

    fn txt<'a>(
        &self,
        content: impl iced::widget::text::IntoFragment<'a>,
    ) -> iced::widget::Text<'a> {
        iced::widget::text(content)
            .font(self.lang.font())
            .shaping(iced::widget::text::Shaping::Advanced)
    }

    fn new() -> (Self, Task<Message>) {
        let lang = i18n::Lang::load_saved_or_system();
        let root_session = RootSession::new();
        let auth_session = root_session.clone();

        let app = Self {
            lang: i18n::Lang::load_saved_or_system(),
            lang_search_query: String::new(),
            lang_picker_open: false,
            current_page: Page::Discover(i18n::tr(lang, i18n::MsgKey::CatDiscover).into()),
            previous_page: Page::Discover(i18n::tr(lang, i18n::MsgKey::CatDiscover).into()),
            selected_app: None,
            detail_metadata: None,
            is_loading_detail: false,
            zoomed_screenshot: None,
            root_session,
            is_authenticated: false,
            featured_apps: Vec::new(),
            is_loading_featured: true,
            installed_apps: Vec::new(),
            is_loading_installed: true,
            github_apps: Vec::new(),
            github_app_updates: Vec::new(),
            github_repository_input: String::new(),
            github_path_input: String::new(),
            github_version_input: String::new(),
            github_asset_input: String::new(),
            github_apps_error: None,
            is_checking_github_apps: false,
            items: Vec::new(),
            held_items: Vec::new(),
            active_providers: Vec::new(),
            errors: Vec::new(),
            maintainer_notes: Vec::new(),
            logs: Vec::new(),
            show_console: false,
            is_scanning: true,
            is_syncing: false,
            is_unpacking: false,
            active_job: None,
            download_progress: DownloadProgressState::default(),
            spinner_angle: 0.0,
            job_counter: 0,
            has_timeshift: false,
            take_snapshot: false,
            timer_enabled: false,
            managers_cache: Vec::new(),
            appimage_store_count: 0,
            tarball_store_count: 0,
            search_query: String::new(),
            search_results: Vec::new(),
            is_searching_apps: false,
            search_gen: 0,
        };

        (
            app,
            Task::batch([
                window::get_latest().and_then(|id| window::maximize(id, true)),
                Task::perform(
                    async move { auth_session.authenticate().await },
                    Message::AuthCompleted,
                ),
                Task::perform(
                    get_featured_apps(i18n::tr(lang, i18n::MsgKey::CatDiscover)),
                    Message::FeaturedLoaded,
                ),
                Task::perform(get_installed_applications(), Message::InstalledLoaded),
                Task::perform(scan_all_sources(), |(items, held, provs, errs, ts, tmr)| {
                    Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                }),
            ]),
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        if let Some(job) = &self.active_job {
            let job_clone = job.clone();
            let job_sub = Subscription::run_with_id(
                job.id,
                stream::channel(128, move |mut output| async move {
                    let res = execute_live_job(job_clone, &mut output).await;
                    let _ = output.send(Message::StreamFinished(res)).await;
                }),
            );
            let anim_sub = iced::time::every(std::time::Duration::from_millis(50))
                .map(|_| Message::TickSpinner);
            Subscription::batch([job_sub, anim_sub])
        } else {
            Subscription::none()
        }
    }

    fn update_app_installed_in_place(&mut self, pkg: &str, state: bool) {
        if let Some(app) = &mut self.selected_app {
            if app.pkg_name == pkg {
                app.installed = state;
            }
            for alt in &mut app.alternatives {
                if alt.pkg_name == pkg {
                    alt.installed = state;
                }
            }
        }
        for app in &mut self.featured_apps {
            if app.pkg_name == pkg {
                app.installed = state;
            }
        }
        for app in &mut self.search_results {
            if app.pkg_name == pkg {
                app.installed = state;
            }
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LanguageChanged(lang) => {
                let old_lang = self.lang;
                if let Page::Discover(ref mut cat) = self.current_page {
                    *cat = remap_discover_category(cat, old_lang, lang);
                }
                if let Page::Discover(ref mut cat) = self.previous_page {
                    *cat = remap_discover_category(cat, old_lang, lang);
                }
                self.lang = lang;
                self.lang.save_preference();
                self.lang_picker_open = false;
                self.lang_search_query.clear();
                Task::none()
            }
            Message::ToggleLangPicker => {
                self.lang_picker_open = !self.lang_picker_open;
                if !self.lang_picker_open {
                    self.lang_search_query.clear();
                }
                Task::none()
            }
            Message::LangSearchChanged(q) => {
                self.lang_search_query = q;
                Task::none()
            }
            Message::SelectPage(page) => {
                self.zoomed_screenshot = None;
                self.current_page = page.clone();
                match page {
                    Page::Discover(cat) => {
                        self.is_loading_featured = true;
                        return Task::perform(
                            async move { get_featured_apps(&cat).await },
                            Message::FeaturedLoaded,
                        );
                    }
                    Page::InstalledApps => {
                        self.is_loading_installed = true;
                        return Task::perform(
                            get_installed_applications(),
                            Message::InstalledLoaded,
                        );
                    }
                    Page::GithubApps => {
                        self.is_checking_github_apps = true;
                        self.github_apps_error = None;
                        return Task::batch([
                            Task::perform(async { github_apps() }, Message::GithubAppsLoaded),
                            Task::perform(check_github_apps(), Message::GithubAppsChecked),
                        ]);
                    }
                    Page::Managers => {
                        return Task::perform(collect_managers_overview(), Message::ManagersLoaded);
                    }
                    _ => {}
                }
                Task::none()
            }
            Message::OpenAppDetail(app) => {
                if self.current_page != Page::AppDetail {
                    self.previous_page = self.current_page.clone();
                }
                self.zoomed_screenshot = None;
                self.detail_metadata = None;
                self.is_loading_detail = true;
                self.selected_app = Some(app.clone());
                self.current_page = Page::AppDetail;
                Task::perform(
                    async move { fetch_app_detail_metadata(&app).await },
                    Message::DetailMetadataLoaded,
                )
            }
            Message::DetailMetadataLoaded(meta) => {
                self.is_loading_detail = false;
                if let Some(app) = &mut self.selected_app {
                    app.is_verified = meta.is_verified;
                }
                self.detail_metadata = Some(meta);
                Task::none()
            }
            Message::ZoomScreenshot(path) => {
                self.zoomed_screenshot = path;
                Task::none()
            }
            Message::SelectDetailSource(prov, pkg, inst) => {
                if let Some(app) = &mut self.selected_app {
                    app.provider_name = prov;
                    app.pkg_name = pkg;
                    app.installed = inst;
                }
                Task::none()
            }
            Message::PickLocalPackage => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                Task::perform(pick_local_package_file(), Message::LocalPackagePicked)
            }
            Message::LocalPackagePicked(Some(path)) => {
                self.job_counter += 1;
                self.show_console = true;
                self.logs.clear();
                self.logs.push(format!("Yerel paket kuruluyor: {}", path));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::InstallLocalFile { file_path: path },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::LocalPackagePicked(None) => Task::none(),
            Message::FeaturedLoaded(apps) => {
                self.is_loading_featured = false;
                self.featured_apps = apps;
                Task::none()
            }
            Message::InstalledLoaded(apps) => {
                self.is_loading_installed = false;
                self.installed_apps = apps;
                Task::none()
            }
            Message::GithubAppsLoaded(result) => {
                match result {
                    Ok(apps) => self.github_apps = apps,
                    Err(error) => self.github_apps_error = Some(error),
                }
                Task::none()
            }
            Message::GithubAppsChecked(result) => {
                self.is_checking_github_apps = false;
                match result {
                    Ok(check) => {
                        self.github_app_updates = check.updates;
                        if !check.errors.is_empty() {
                            self.github_apps_error = Some(check.errors.join("\n"));
                        } else {
                            self.github_apps_error = None;
                        }
                    }
                    Err(error) => self.github_apps_error = Some(error),
                }
                Task::none()
            }
            Message::GithubRepositoryChanged(value) => {
                self.github_repository_input = value;
                Task::none()
            }
            Message::GithubPathChanged(value) => {
                self.github_path_input = value;
                Task::none()
            }
            Message::GithubVersionChanged(value) => {
                self.github_version_input = value;
                Task::none()
            }
            Message::GithubAssetChanged(value) => {
                self.github_asset_input = value;
                Task::none()
            }
            Message::PickGithubAppFile => {
                Task::perform(pick_github_app_file(), Message::GithubAppFilePicked)
            }
            Message::GithubAppFilePicked(path) => {
                if let Some(path) = path {
                    self.github_path_input = path;
                }
                Task::none()
            }
            Message::AddGithubApp => {
                let app = GithubApp {
                    repository: self.github_repository_input.trim().to_string(),
                    path: self.github_path_input.trim().to_string(),
                    current_version: self.github_version_input.trim().to_string(),
                    asset_template: self.github_asset_input.trim().to_string(),
                };
                if app.repository.is_empty()
                    || app.path.is_empty()
                    || app.current_version.is_empty()
                    || app.asset_template.is_empty()
                {
                    self.github_apps_error = Some(
                        "Depo, dosya yolu, kurulu sürüm ve release dosya adı gereklidir.".into(),
                    );
                    return Task::none();
                }
                Task::perform(async move { add_github_app(app) }, Message::GithubAppAdded)
            }
            Message::GithubAppAdded(result) => match result {
                Ok(()) => {
                    self.github_repository_input.clear();
                    self.github_path_input.clear();
                    self.github_version_input.clear();
                    self.github_asset_input.clear();
                    self.github_apps_error = None;
                    self.is_checking_github_apps = true;
                    Task::batch([
                        Task::perform(async { github_apps() }, Message::GithubAppsLoaded),
                        Task::perform(check_github_apps(), Message::GithubAppsChecked),
                    ])
                }
                Err(error) => {
                    self.github_apps_error = Some(error);
                    Task::none()
                }
            },
            Message::UpdateGithubApp(repository, path) => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                self.job_counter += 1;
                self.show_console = true;
                self.logs.clear();
                self.logs.push(format!(
                    "{} için GitHub Release güncellemesi hazırlanıyor...",
                    repository
                ));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::GithubAppUpdate { repository, path },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::RemoveGithubApp(repository, path) => Task::perform(
                async move { remove_github_app(&repository, &path) },
                Message::GithubAppRemoved,
            ),
            Message::GithubAppRemoved(result) => match result {
                Ok(()) => {
                    self.github_apps_error = None;
                    Task::perform(async { github_apps() }, Message::GithubAppsLoaded)
                }
                Err(error) => {
                    self.github_apps_error = Some(error);
                    Task::none()
                }
            },
            Message::ToggleConsole => {
                self.show_console = !self.show_console;
                Task::none()
            }
            Message::RequestAuth => {
                let rs = self.root_session.clone();
                Task::perform(
                    async move { rs.authenticate().await },
                    Message::AuthCompleted,
                )
            }
            Message::AuthCompleted(res) => {
                match res {
                    Ok(()) => {
                        self.is_authenticated = true;
                        self.logs
                            .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg2).into());
                    }
                    Err(e) => {
                        self.is_authenticated = false;
                        self.logs.push(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg3,
                            &[&(e).to_string()],
                        ));
                    }
                }
                Task::none()
            }
            Message::SyncRepos => {
                self.is_syncing = true;
                self.show_console = true;
                self.logs
                    .push(i18n::tr(self.lang, i18n::MsgKey::RefreshingRepos).into());
                let rs = self.root_session.clone();
                Task::perform(
                    async move { sync_all_repositories(&rs).await },
                    Message::SyncFinished,
                )
            }
            Message::SyncFinished(res) => {
                self.is_syncing = false;
                match res {
                    Ok(msg) => {
                        self.is_authenticated = true;
                        self.logs.push(format!("[SYNC] {}", msg));
                        self.is_scanning = true;
                        return Task::perform(
                            scan_all_sources(),
                            |(items, held, provs, errs, ts, tmr)| {
                                Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                            },
                        );
                    }
                    Err(e) => self.errors.push(e),
                }
                Task::none()
            }
            Message::ScanStarted => {
                self.is_scanning = true;
                self.errors.clear();
                Task::batch([
                    Task::perform(scan_all_sources(), |(items, held, provs, errs, ts, tmr)| {
                        Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                    }),
                    Task::perform(get_installed_applications(), Message::InstalledLoaded),
                ])
            }
            Message::ScanCompleted(items, held, provs, errors, has_timeshift, timer_enabled) => {
                self.is_scanning = false;
                self.items = items;
                self.held_items = held;
                self.active_providers = provs;
                self.errors = errors;
                self.has_timeshift = has_timeshift;
                self.timer_enabled = timer_enabled;
                Task::none()
            }
            Message::ToggleItem(idx, checked) => {
                if let Some(item) = self.items.get_mut(idx) {
                    item.selected = checked;
                }
                Task::none()
            }
            Message::ToggleSelectAll(checked) => {
                for item in &mut self.items {
                    item.selected = checked;
                }
                Task::none()
            }
            Message::SelectAllPacman => {
                for item in &mut self.items {
                    if item.provider_name == "Pacman" {
                        item.selected = true;
                    }
                }
                Task::none()
            }
            Message::ToggleSnapshot(checked) => {
                self.take_snapshot = checked;
                Task::none()
            }
            Message::ToggleTimer => {
                let target_state = !self.timer_enabled;
                Task::perform(set_systemd_timer(target_state), Message::TimerToggled)
            }
            Message::TimerToggled(new_state) => {
                self.timer_enabled = new_state;
                self.logs.push(if new_state {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg4).into()
                } else {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg5).into()
                });
                Task::none()
            }
            Message::ManagersLoaded((mgrs, appimg_cnt, tar_cnt)) => {
                self.managers_cache = mgrs;
                self.appimage_store_count = appimg_cnt;
                self.tarball_store_count = tar_cnt;
                Task::none()
            }
            Message::InstallManager(name) => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                self.job_counter += 1;
                self.is_unpacking = false;
                self.show_console = true;
                self.logs.clear();
                self.logs
                    .push(format!("{} paket yöneticisi kuruluyor...", name));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::ManageManager {
                        name,
                        install: true,
                    },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::RemoveManager(name) => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                self.job_counter += 1;
                self.is_unpacking = false;
                self.show_console = true;
                self.logs.clear();
                self.logs
                    .push(format!("{} paket yöneticisi kaldırılıyor...", name));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::ManageManager {
                        name,
                        install: false,
                    },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::StartUpdates => {
                let selected: Vec<UpdateItem> =
                    self.items.iter().filter(|i| i.selected).cloned().collect();
                if selected.is_empty() || self.active_job.is_some() {
                    return Task::none();
                }

                self.job_counter += 1;
                self.is_unpacking = false;
                self.show_console = true;
                self.maintainer_notes.clear();
                self.logs.clear();
                self.logs
                    .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg6).into());
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::Updates {
                        items: selected,
                        take_snapshot: self.take_snapshot && self.has_timeshift,
                    },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::RequestCancel => {
                if let Some(job) = &self.active_job {
                    job.cancel_flag.store(true, Ordering::SeqCst);
                    if self.is_unpacking {
                        self.logs
                            .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg7).into());
                    } else {
                        self.logs
                            .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg8).into());
                    }
                }
                Task::none()
            }
            Message::TickSpinner => {
                self.spinner_angle = (self.spinner_angle + 14.0) % 360.0;
                Task::none()
            }
            Message::StreamLog(raw_line) => {
                let line = sanitize_terminal_line(&raw_line);
                if line.trim().is_empty() {
                    return Task::none();
                }
                update_download_progress_from_line(&line, &mut self.download_progress);
                if line.starts_with("__TOTAL_BYTES__:")
                    || line.starts_with("dlstatus:")
                    || line.starts_with("pmstatus:")
                {
                    return Task::none();
                }
                let lower = line.to_lowercase();
                if lower.contains("unpacking")
                    || lower.contains("setting up")
                    || lower.contains(i18n::tr(self.lang, i18n::MsgKey::AutoMsg1))
                    || lower.contains(i18n::tr(self.lang, i18n::MsgKey::AutoMsg9))
                    || lower.contains("upgrading")
                {
                    self.is_unpacking = true;
                }

                if lower.contains(".pacnew")
                    || lower.contains("manual intervention")
                    || lower.contains("system restart required")
                    || lower.contains(i18n::tr(self.lang, i18n::MsgKey::AutoMsg10))
                {
                    if !self.maintainer_notes.contains(&line) {
                        self.maintainer_notes.push(line.clone());
                    }
                }

                let is_progress = line.contains('%')
                    || line.contains("[Working]")
                    || line.contains("[Connecting")
                    || line.contains("[Waiting");
                if is_progress {
                    if let Some(last) = self.logs.last_mut() {
                        if last.contains('%')
                            || last.contains("[Working]")
                            || last.contains("[Connecting")
                        {
                            *last = line;
                        } else {
                            self.logs.push(line);
                        }
                    } else {
                        self.logs.push(line);
                    }
                } else {
                    self.logs.push(line);
                }
                if self.logs.len() > 250 {
                    self.logs.remove(0);
                }
                Task::none()
            }
            Message::StreamFinished(result) => {
                let job_kind = self.active_job.as_ref().map(|j| j.kind.clone());
                self.active_job = None;
                self.is_unpacking = false;

                match result {
                    Ok(()) => {
                        self.logs
                            .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg11).into());
                        // Sayfayı zıplatmadan yerinde durum güncellemesi (GNOME Software şikayeti çözümü)
                        match &job_kind {
                            Some(JobKind::InstallApp { name, .. }) => {
                                self.update_app_installed_in_place(name, true);
                            }
                            Some(JobKind::RemoveApp { name, .. }) => {
                                self.update_app_installed_in_place(name, false);
                            }
                            _ => {}
                        }

                        let mut tasks = vec![Task::perform(
                            get_installed_applications(),
                            Message::InstalledLoaded,
                        )];
                        if matches!(&job_kind, Some(JobKind::ManageManager { .. })) {
                            tasks.push(Task::perform(
                                collect_managers_overview(),
                                Message::ManagersLoaded,
                            ));
                            self.is_scanning = true;
                            tasks.push(Task::perform(
                                scan_all_sources(),
                                |(items, held, provs, errs, ts, tmr)| {
                                    Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                                },
                            ));
                        }
                        if let Some(JobKind::Updates { items: updated, .. }) = &job_kind {
                            self.items
                                .retain(|it| !updated.iter().any(|u| u.id == it.id));
                            self.is_scanning = true;
                            tasks.push(Task::perform(
                                scan_all_sources(),
                                |(items, held, provs, errs, ts, tmr)| {
                                    Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                                },
                            ));
                        }
                        if matches!(job_kind, Some(JobKind::GithubAppUpdate { .. })) {
                            self.is_checking_github_apps = true;
                            tasks.push(Task::perform(
                                async { github_apps() },
                                Message::GithubAppsLoaded,
                            ));
                            tasks.push(Task::perform(
                                check_github_apps(),
                                Message::GithubAppsChecked,
                            ));
                        }
                        return Task::batch(tasks);
                    }
                    Err(e) => self.errors.push(e),
                }
                Task::none()
            }
            Message::FetchChangelog(idx) => {
                if let Some(item) = self.items.get(idx).cloned() {
                    let name = item.name.clone();
                    self.show_console = true;
                    self.logs.clear();
                    self.logs.push(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg12,
                        &[&(name).to_string()],
                    ));
                    let lang = self.lang;
                    return Task::perform(
                        async move {
                            let providers = detect_providers().await;
                            for p in providers {
                                if p.name() == item.provider_name {
                                    return p.get_changelog(&item).await.map_err(|e| e.to_string());
                                }
                            }
                            Err(i18n::tr(lang, i18n::MsgKey::AutoMsg13).into())
                        },
                        move |res| Message::ChangelogLoaded(name.clone(), res),
                    );
                }
                Task::none()
            }
            Message::ChangelogLoaded(name, res) => {
                self.logs.clear();
                match res {
                    Ok(notes) => {
                        self.logs.push(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg14,
                            &[&(name).to_string()],
                        ));
                        for l in notes.lines() {
                            self.logs.push(l.to_string());
                        }
                    }
                    Err(e) => self.logs.push(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg15,
                        &[&(name).to_string(), &(e).to_string()],
                    )),
                }
                Task::none()
            }
            Message::RunRepair => {
                self.show_console = true;
                self.logs
                    .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg16).into());
                let rs = self.root_session.clone();
                Task::perform(
                    async move { repair_system_with_session(&rs).await },
                    Message::RepairFinished,
                )
            }
            Message::RepairFinished(res) => {
                match res {
                    Ok(msg) => {
                        self.logs.push(format!("[OK] {}", msg));
                        self.errors.clear();
                    }
                    Err(e) => self.errors.push(e),
                }
                Task::none()
            }
            Message::RunCleanup => {
                self.show_console = true;
                self.logs
                    .push(i18n::tr(self.lang, i18n::MsgKey::AutoMsg17).into());
                let rs = self.root_session.clone();
                Task::perform(
                    async move { clean_system_caches(&rs).await },
                    Message::CleanupFinished,
                )
            }
            Message::CleanupFinished(res) => {
                match res {
                    Ok(msg) => {
                        self.is_authenticated = true;
                        self.logs.push(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg18,
                            &[&(msg).to_string()],
                        ));
                    }
                    Err(e) => self.errors.push(e),
                }
                Task::none()
            }
            Message::HoldItem(idx) => {
                if let Some(item) = self.items.get(idx) {
                    let prov = item.provider_name.clone();
                    let name = item.name.clone();
                    let rs = self.root_session.clone();
                    self.show_console = true;
                    self.logs.push(format!("{} kilitleniyor...", name));
                    return Task::perform(
                        async move { hold_package(&rs, &prov, &name).await },
                        Message::HoldFinished,
                    );
                }
                Task::none()
            }
            Message::HoldFinished(res) => {
                match res {
                    Ok(msg) => {
                        self.is_authenticated = true;
                        self.logs.push(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg19,
                            &[&(msg).to_string()],
                        ));
                        return Task::perform(
                            scan_all_sources(),
                            |(items, held, provs, errs, ts, tmr)| {
                                Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                            },
                        );
                    }
                    Err(e) => self.logs.push(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg3,
                        &[&(e).to_string()],
                    )),
                }
                Task::none()
            }
            Message::UnholdItem(prov, name) => {
                self.show_console = true;
                self.logs.push(i18n::tr_fmt(
                    self.lang,
                    i18n::MsgKey::AutoMsg20,
                    &[&(name).to_string()],
                ));
                let rs = self.root_session.clone();
                Task::perform(
                    async move { unhold_package(&rs, &prov, &name).await },
                    Message::UnholdFinished,
                )
            }
            Message::UnholdFinished(res) => {
                match res {
                    Ok(msg) => {
                        self.is_authenticated = true;
                        self.logs.push(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg21,
                            &[&(msg).to_string()],
                        ));
                        return Task::perform(
                            scan_all_sources(),
                            |(items, held, provs, errs, ts, tmr)| {
                                Message::ScanCompleted(items, held, provs, errs, ts, tmr)
                            },
                        );
                    }
                    Err(e) => self.logs.push(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg3,
                        &[&(e).to_string()],
                    )),
                }
                Task::none()
            }
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
                if self.search_query.trim().is_empty() && self.current_page == Page::SearchResults {
                    self.current_page =
                        Page::Discover(i18n::tr(self.lang, i18n::MsgKey::SearchTitle).into());
                }
                Task::none()
            }
            Message::RunAppSearch => {
                let q = self.search_query.trim().to_string();
                if q.len() < 2 {
                    return Task::none();
                }
                self.search_gen += 1;
                let gen = self.search_gen;
                self.current_page = Page::SearchResults;
                self.is_searching_apps = true;
                Task::perform(
                    async move {
                        let res = search_applications(q).await;
                        (gen, res)
                    },
                    |(g, r)| Message::AppSearchCompleted(g, r),
                )
            }
            Message::CancelAppSearch => {
                self.search_gen += 1;
                self.is_searching_apps = false;
                Task::none()
            }
            Message::AppSearchCompleted(gen, results) => {
                if gen == self.search_gen {
                    self.is_searching_apps = false;
                    self.search_results = results;
                }
                Task::none()
            }
            Message::InstallApp(provider, name) => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                self.job_counter += 1;
                self.show_console = true;
                self.logs.clear();
                self.logs
                    .push(format!("{} ({}) kuruluyor...", name, provider));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::InstallApp { provider, name },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
            Message::LaunchApp(provider, name) => {
                launch_application(&provider, &name);
                Task::none()
            }
            Message::RemoveApp(provider, name) => {
                if self.active_job.is_some() {
                    return Task::none();
                }
                self.job_counter += 1;
                self.show_console = true;
                self.logs.clear();
                self.logs.push(i18n::tr_fmt(
                    self.lang,
                    i18n::MsgKey::AutoMsg22,
                    &[&(name).to_string(), &(provider).to_string()],
                ));
                self.download_progress = DownloadProgressState::default();
                self.spinner_angle = 0.0;
                self.active_job = Some(ActiveJob {
                    id: self.job_counter,
                    kind: JobKind::RemoveApp { provider, name },
                    root: self.root_session.clone(),
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                });
                Task::none()
            }
        }
    }

    fn render_circular_download_ring<'a>(&self, size: u16, compact: bool) -> Element<'a, Message> {
        let svg_markup =
            build_progress_ring_svg(self.download_progress.percent, self.spinner_angle);
        let handle = svg::Handle::from_memory(svg_markup.into_bytes());
        let ring_svg = svg(handle).width(size).height(size);

        let size_label = match (
            self.download_progress.downloaded_bytes,
            self.download_progress.total_bytes,
        ) {
            (Some(d), Some(t)) if t > 0 => format_ratio_human(d, t),
            (_, Some(t)) if t > 0 => format!("0 B / {}", format_bytes_human(t)),
            (Some(d), None) if d > 0 => format_bytes_human(d),
            _ => {
                if self.download_progress.phase.is_empty() {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg23).to_string()
                } else {
                    self.download_progress.phase.clone()
                }
            }
        };

        let pct_label = match self.download_progress.percent {
            Some(p) => format!("%{:.0}", p),
            None => "...".to_string(),
        };

        if compact {
            row![
                ring_svg,
                column![
                    self.ltxt(size_label)
                        .size(11)
                        .color(Color::from_rgb(0.95, 0.90, 0.92)),
                    self.ltxt(pct_label)
                        .size(10)
                        .color(Color::from_rgb(0.88, 0.42, 0.55)),
                ]
                .spacing(1),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else {
            // Detay sayfasında halkanın tam ortasında inen/toplam boyut ve yüzdeyi göster
            let center_text = column![
                self.ltxt(size_label)
                    .size(11)
                    .color(Color::from_rgb(0.96, 0.92, 0.94)),
                self.ltxt(pct_label)
                    .size(13)
                    .color(Color::from_rgb(0.92, 0.40, 0.54)),
            ]
            .spacing(2)
            .align_x(Alignment::Center);

            iced::widget::stack![
                ring_svg,
                container(center_text)
                    .width(size)
                    .height(size)
                    .center_x(size)
                    .center_y(size),
            ]
            .into()
        }
    }

    fn render_brand_logo<'a>(&self) -> Element<'a, Message> {
        let icon_file = cherrypit_icon_path();
        if icon_file.exists() {
            svg(svg::Handle::from_path(icon_file))
                .width(36)
                .height(36)
                .into()
        } else {
            container(self.ltxt("C").size(18).color(Color::WHITE))
                .width(36)
                .height(36)
                .center_x(36)
                .center_y(36)
                .style(|_theme| container::Style {
                    background: Some(CHERRY_PRIMARY.into()),
                    border: iced::Border {
                        radius: 9.0.into(),
                        width: 1.0,
                        color: CHERRY_HOVER,
                    },
                    ..Default::default()
                })
                .into()
        }
    }

    fn render_app_icon<'a>(&self, app: &'a AppSearchResult, size: u16) -> Element<'a, Message> {
        if let Some(path) = &app.icon_path {
            let is_svg = Path::new(path)
                .extension()
                .and_then(|s| s.to_str())
                .map(|e| e.eq_ignore_ascii_case("svg"))
                .unwrap_or(false);

            if is_svg {
                return svg(svg::Handle::from_path(path))
                    .width(size)
                    .height(size)
                    .into();
            } else {
                return image(image::Handle::from_path(path))
                    .width(size)
                    .height(size)
                    .into();
            }
        }

        let initial = app
            .title
            .chars()
            .next()
            .unwrap_or('A')
            .to_uppercase()
            .to_string();

        container(self.ltxt(initial).size(size / 2).color(Color::WHITE))
            .width(size)
            .height(size)
            .center_x(size)
            .center_y(size)
            .style(|_theme| container::Style {
                background: Some(CHERRY_PRIMARY.into()),
                border: iced::Border {
                    radius: 12.0.into(),
                    width: 1.0,
                    color: CHERRY_HOVER,
                },
                ..Default::default()
            })
            .into()
    }

    fn is_pkg_processing(&self, pkg: &str) -> bool {
        match &self.active_job {
            Some(ActiveJob {
                kind: JobKind::InstallApp { name, .. } | JobKind::RemoveApp { name, .. },
                ..
            }) => name == pkg,
            _ => false,
        }
    }

    fn render_app_card<'a>(&self, app: &'a AppSearchResult, is_busy: bool) -> Element<'a, Message> {
        let prov = app.provider_name.clone();
        let pkg = app.pkg_name.clone();
        let processing_this = self.is_pkg_processing(&pkg);

        let action_btn: Element<'_, Message> = if processing_this {
            self.render_circular_download_ring(34, true)
        } else if app.installed {
            row![
                button(
                    container(
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::OpenApp))
                            .size(12)
                    )
                    .center_x(Length::Fill)
                )
                .style(cherry_button_style)
                .on_press(Message::LaunchApp(prov.clone(), pkg.clone()))
                .width(56)
                .padding([6, 8]),
                button(
                    container(
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::RemovePackage))
                            .size(12)
                    )
                    .center_x(Length::Fill)
                )
                .style(subtle_button_style)
                .on_press_maybe(if is_busy {
                    None
                } else {
                    Some(Message::RemoveApp(prov, pkg))
                })
                .width(64)
                .padding([6, 8]),
            ]
            .spacing(6)
            .into()
        } else {
            button(
                container(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::InstallPackage))
                        .size(12),
                )
                .center_x(Length::Fill),
            )
            .style(cherry_button_style)
            .on_press_maybe(if is_busy {
                None
            } else {
                Some(Message::InstallApp(prov, pkg))
            })
            .width(84)
            .padding([6, 10])
            .into()
        };

        let status_tag = if app.installed {
            self.txt(i18n::tr(self.lang, i18n::MsgKey::InstalledBadge))
                .size(11)
                .color(Color::from_rgb(0.30, 0.82, 0.52))
        } else if app.is_verified {
            self.txt(i18n::tr(self.lang, i18n::MsgKey::VerifiedBadge))
                .size(11)
                .color(Color::from_rgb(0.45, 0.78, 0.95))
        } else {
            self.txt("").size(11)
        };

        let source_label = if app.alternatives.len() > 1 {
            format!(
                "{} (+{} kaynak)",
                app.provider_name,
                app.alternatives.len() - 1
            )
        } else {
            app.provider_name.clone()
        };

        let app_info_col = column![
            row![self.ltxt(&app.title).size(15), status_tag,].align_y(Alignment::Center),
            self.ltxt(source_label)
                .size(11)
                .color(Color::from_rgb(0.85, 0.42, 0.55)),
        ]
        .spacing(3)
        .width(Length::Fill);

        let card_top_row = if self.lang == i18n::Lang::Ar {
            row![action_btn, app_info_col, self.render_app_icon(app, 48)]
        } else {
            row![self.render_app_icon(app, 48), app_info_col, action_btn]
        }
        .spacing(12)
        .align_y(Alignment::Center);

        let card_content = column![
            card_top_row,
            self.ltxt(&app.summary)
                .size(12)
                .color(Color::from_rgb(0.72, 0.68, 0.70)),
        ]
        .spacing(10);

        button(card_content)
            .on_press(Message::OpenAppDetail(app.clone()))
            .padding(16)
            .width(Length::FillPortion(1))
            .height(126)
            .style(card_button_style)
            .into()
    }

    fn render_app_grid<'a>(
        &self,
        apps: &'a [AppSearchResult],
        is_busy: bool,
    ) -> Element<'a, Message> {
        let mut grid = column![].spacing(14);
        for chunk in apps.chunks(3) {
            let mut r = row![].spacing(14);
            for app in chunk {
                r = r.push(self.render_app_card(app, is_busy));
            }
            for _ in chunk.len()..3 {
                r = r.push(Space::with_width(Length::FillPortion(1)));
            }
            grid = grid.push(r);
        }
        grid.into()
    }

    fn view(&self) -> Element<'_, Message> {
        let is_busy = self.active_job.is_some();
        let critical_count = self
            .items
            .iter()
            .filter(|i| i.risk != RiskLevel::Normal)
            .count();
        let selected_count = self.items.iter().filter(|i| i.selected).count();

        let total_pacman = self
            .items
            .iter()
            .filter(|i| i.provider_name == "Pacman")
            .count();
        let selected_pacman = self
            .items
            .iter()
            .filter(|i| i.provider_name == "Pacman" && i.selected)
            .count();
        let partial_arch_warning =
            total_pacman > 0 && selected_pacman > 0 && selected_pacman < total_pacman;

        let categories = [
            i18n::tr(self.lang, i18n::MsgKey::CatDiscover),
            i18n::tr(self.lang, i18n::MsgKey::CatFeatured),
            i18n::tr(self.lang, i18n::MsgKey::CatProductivity),
            i18n::tr(self.lang, i18n::MsgKey::CatDevelopment),
            i18n::tr(self.lang, i18n::MsgKey::CatGames),
        ];
        let mut sidebar_items = column![
            row![
                self.render_brand_logo(),
                column![
                    row![
                        self.ltxt("CherryPit").size(20),
                        self.ltxt("  v2.0")
                            .size(12)
                            .color(Color::from_rgb(0.88, 0.38, 0.52)),
                    ]
                    .align_y(Alignment::End),
                    self.ltxt(if self.active_providers.is_empty() {
                        i18n::tr(self.lang, i18n::MsgKey::ScanningSources).to_string()
                    } else {
                        self.active_providers.join(" • ")
                    })
                    .size(10)
                    .color(Color::from_rgb(0.65, 0.60, 0.63)),
                ]
                .spacing(2),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            Space::with_height(12),
        ]
        .spacing(4);

        for cat in categories {
            let active = self.current_page == Page::Discover(cat.into());
            sidebar_items = sidebar_items.push(
                button(self.txt(cat).size(14))
                    .width(Length::Fill)
                    .padding([9, 14])
                    .style(sidebar_nav_style(active))
                    .on_press(Message::SelectPage(Page::Discover(cat.into()))),
            );
        }

        sidebar_items = sidebar_items
            .push(Space::with_height(8))
            .push(horizontal_rule(1))
            .push(Space::with_height(8));

        let installed_label = if self.installed_apps.is_empty() {
            i18n::tr(self.lang, i18n::MsgKey::InstalledAppsTitle).to_string()
        } else {
            format!(
                "{} ({})",
                i18n::tr(self.lang, i18n::MsgKey::InstalledAppsTitle),
                self.installed_apps.len()
            )
        };
        sidebar_items = sidebar_items.push(
            button(self.txt(installed_label).size(14))
                .width(Length::Fill)
                .padding([9, 14])
                .style(sidebar_nav_style(self.current_page == Page::InstalledApps))
                .on_press(Message::SelectPage(Page::InstalledApps)),
        );

        let upd_label = if self.items.is_empty() {
            i18n::tr(self.lang, i18n::MsgKey::UpdatesTitle).to_string()
        } else {
            format!(
                "{} ({})",
                i18n::tr(self.lang, i18n::MsgKey::UpdatesTitle),
                self.items.len()
            )
        };
        sidebar_items = sidebar_items.push(
            button(self.txt(upd_label).size(14))
                .width(Length::Fill)
                .padding([9, 14])
                .style(sidebar_nav_style(self.current_page == Page::Updates))
                .on_press(Message::SelectPage(Page::Updates)),
        );

        sidebar_items = sidebar_items.push(
            button(
                self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppsTitle))
                    .size(14),
            )
            .width(Length::Fill)
            .padding([9, 14])
            .style(sidebar_nav_style(self.current_page == Page::GithubApps))
            .on_press(Message::SelectPage(Page::GithubApps)),
        );

        let held_label = i18n::tr_fmt(
            self.lang,
            i18n::MsgKey::HeldPackagesFmt,
            &[&self.held_items.len().to_string()],
        );
        sidebar_items = sidebar_items.push(
            button(self.txt(held_label).size(14))
                .width(Length::Fill)
                .padding([9, 14])
                .style(sidebar_nav_style(self.current_page == Page::HeldPackages))
                .on_press(Message::SelectPage(Page::HeldPackages)),
        );

        sidebar_items = sidebar_items.push(
            button(
                self.txt(i18n::tr(self.lang, i18n::MsgKey::MaintenanceTitle))
                    .size(14),
            )
            .width(Length::Fill)
            .padding([9, 14])
            .style(sidebar_nav_style(self.current_page == Page::Maintenance))
            .on_press(Message::SelectPage(Page::Maintenance)),
        );

        sidebar_items = sidebar_items.push(
            button(
                self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersTitle))
                    .size(14),
            )
            .width(Length::Fill)
            .padding([9, 14])
            .style(sidebar_nav_style(self.current_page == Page::Managers))
            .on_press(Message::SelectPage(Page::Managers)),
        );

        let lang_arrow = if self.lang_picker_open { "▲" } else { "▼" };
        let lang_toggle_btn = button(
            row![
                iced::widget::text(self.lang.safe_label())
                    .font(self.lang.font())
                    .size(13)
                    .width(Length::Fill),
                iced::widget::text(lang_arrow)
                    .font(self.lang.latin_font())
                    .size(11),
            ]
            .align_y(iced::Alignment::Center),
        )
        .width(Length::Fill)
        .padding([7, 10])
        .on_press(Message::ToggleLangPicker);

        sidebar_items = sidebar_items.push(lang_toggle_btn);

        if self.lang_picker_open {
            let q_lower = self.lang_search_query.trim().to_lowercase();
            let search_box = text_input("Dil ara / Search lang...", &self.lang_search_query)
                .on_input(Message::LangSearchChanged)
                .padding([5, 8])
                .size(12)
                .width(Length::Fill);

            let mut lang_list_col = column![].spacing(2);
            let mut match_count = 0usize;
            for &candidate in &i18n::Lang::ALL {
                if candidate.matches_query(&q_lower) {
                    match_count += 1;
                    let is_active = candidate == self.lang;
                    let item_btn = button(
                        iced::widget::text(candidate.safe_label())
                            .font(candidate.font())
                            .size(12),
                    )
                    .width(Length::Fill)
                    .padding([4, 8])
                    .style(if is_active {
                        cherry_button_style
                    } else {
                        subtle_button_style
                    })
                    .on_press(Message::LanguageChanged(candidate));
                    lang_list_col = lang_list_col.push(item_btn);
                }
            }

            if match_count == 0 {
                lang_list_col =
                    lang_list_col.push(container(self.txt("—").size(12)).padding([4, 8]));
            }

            let picker_panel = container(
                column![
                    search_box,
                    scrollable(lang_list_col).height(Length::Fixed(185.0)),
                ]
                .spacing(6),
            )
            .padding(6)
            .width(Length::Fill);

            sidebar_items = sidebar_items.push(picker_panel);
        }
        sidebar_items = sidebar_items.push(Space::with_height(Length::Fill));

        sidebar_items = sidebar_items.push(
            button(
                self.txt(if self.is_authenticated {
                    i18n::tr(self.lang, i18n::MsgKey::AuthActive)
                } else {
                    i18n::tr(self.lang, i18n::MsgKey::RequestAuth)
                })
                .size(13),
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(if self.is_authenticated {
                cherry_button_style
            } else {
                subtle_button_style
            })
            .on_press_maybe(if self.is_authenticated {
                None
            } else {
                Some(Message::RequestAuth)
            }),
        );

        sidebar_items = sidebar_items.push(
            button(
                self.txt(if self.show_console {
                    "Konsolu Gizle"
                } else {
                    i18n::tr(self.lang, i18n::MsgKey::ShowConsole)
                })
                .size(13),
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(subtle_button_style)
            .on_press(Message::ToggleConsole),
        );

        let sidebar = container(sidebar_items)
            .width(245)
            .height(Length::Fill)
            .padding(16)
            .style(|_theme| container::Style {
                background: Some(SIDEBAR_BG.into()),
                ..Default::default()
            });

        let search_btn = if self.is_searching_apps {
            button(
                container(self.txt(i18n::tr(self.lang, i18n::MsgKey::CancelAction)))
                    .center_x(Length::Fill),
            )
            .style(subtle_button_style)
            .on_press(Message::CancelAppSearch)
            .width(80)
            .padding([10, 12])
        } else {
            button(
                container(self.txt(i18n::tr(self.lang, i18n::MsgKey::SearchBtn)))
                    .center_x(Length::Fill),
            )
            .style(cherry_button_style)
            .on_press(Message::RunAppSearch)
            .width(80)
            .padding([10, 12])
        };

        let search_input = text_input(
            i18n::tr(self.lang, i18n::MsgKey::SearchPlaceholder),
            &self.search_query,
        )
        .on_input(Message::SearchQueryChanged)
        .on_submit(Message::RunAppSearch)
        .padding(10)
        .width(Length::Fill);

        let local_pkg_btn = button(
            container(
                self.txt(i18n::tr(self.lang, i18n::MsgKey::LocalPkgInstall))
                    .size(13),
            )
            .center_x(Length::Fill),
        )
        .style(subtle_button_style)
        .on_press_maybe(if is_busy {
            None
        } else {
            Some(Message::PickLocalPackage)
        })
        .width(195)
        .padding([10, 10]);

        let refresh_btn = button(
            container(self.txt(if self.is_scanning {
                i18n::tr(self.lang, i18n::MsgKey::ScanningShort)
            } else {
                i18n::tr(self.lang, i18n::MsgKey::RefreshBtn)
            }))
            .center_x(Length::Fill),
        )
        .style(subtle_button_style)
        .on_press_maybe(if self.is_scanning || is_busy {
            None
        } else {
            Some(Message::ScanStarted)
        })
        .width(110)
        .padding([10, 10]);

        let top_bar = if self.lang == i18n::Lang::Ar {
            row![refresh_btn, local_pkg_btn, search_btn, search_input]
        } else {
            row![search_input, search_btn, local_pkg_btn, refresh_btn]
        }
        .spacing(10)
        .align_y(Alignment::Center);

        let mut content_col = column![top_bar].spacing(18);

        if partial_arch_warning && self.current_page == Page::Updates {
            content_col = content_col.push(
                container(
                    row![
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg24))
                            .size(13),
                        Space::with_width(Length::Fill),
                        button(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg25))
                                .size(12)
                        )
                        .style(cherry_button_style)
                        .on_press(Message::SelectAllPacman)
                        .padding([6, 12]),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding(12)
                .width(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Color::from_rgb(0.28, 0.20, 0.08).into()),
                    border: iced::Border {
                        radius: 10.0.into(),
                        width: 1.0,
                        color: Color::from_rgb(0.85, 0.65, 0.25),
                    },
                    ..Default::default()
                }),
            );
        }

        if !self.maintainer_notes.is_empty() {
            let mut note_col = column![self
                .txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg26))
                .size(15)]
            .spacing(4);
            for note in &self.maintainer_notes {
                note_col = note_col.push(self.txt(format!("• {}", note)).size(13));
            }
            content_col =
                content_col.push(container(note_col).padding(12).width(Length::Fill).style(
                    |_theme| container::Style {
                        background: Some(Color::from_rgb(0.28, 0.20, 0.08).into()),
                        border: iced::Border {
                            radius: 10.0.into(),
                            width: 1.0,
                            color: Color::from_rgb(0.85, 0.65, 0.25),
                        },
                        ..Default::default()
                    },
                ));
        }

        if !self.errors.is_empty() {
            let mut err_col = column![self
                .txt(i18n::tr(self.lang, i18n::MsgKey::DetectedIssuesTitle))
                .size(15)]
            .spacing(6);
            for err in &self.errors {
                err_col = err_col.push(self.txt(format!("• {}", err)).size(13));
            }
            err_col = err_col.push(
                button(self.txt(i18n::tr(self.lang, i18n::MsgKey::RepairDatabase)))
                    .style(cherry_button_style)
                    .on_press(Message::RunRepair)
                    .padding([6, 14]),
            );
            content_col =
                content_col.push(container(err_col).padding(12).width(Length::Fill).style(
                    |_theme| container::Style {
                        background: Some(Color::from_rgb(0.30, 0.08, 0.13).into()),
                        border: iced::Border {
                            radius: 10.0.into(),
                            width: 1.0,
                            color: CHERRY_HOVER,
                        },
                        ..Default::default()
                    },
                ));
        }

        let mut body_col = column![].spacing(16);

        match &self.current_page {
            Page::AppDetail => {
                if let Some(zoom_path) = &self.zoomed_screenshot {
                    body_col = body_col.push(
                        container(
                            column![
                                row![
                                    self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg27))
                                        .size(16),
                                    Space::with_width(Length::Fill),
                                    button(
                                        self.txt(i18n::tr(self.lang, i18n::MsgKey::CloseBtn))
                                            .size(13)
                                    )
                                    .style(cherry_button_style)
                                    .on_press(Message::ZoomScreenshot(None))
                                    .padding([6, 14]),
                                ]
                                .align_y(Alignment::Center),
                                image(image::Handle::from_path(zoom_path)).width(Length::Fill),
                            ]
                            .spacing(12),
                        )
                        .padding(16)
                        .width(Length::Fill)
                        .style(|_theme| container::Style {
                            background: Some(CARD_BG.into()),
                            border: iced::Border {
                                radius: 14.0.into(),
                                width: 1.0,
                                color: CHERRY_HOVER,
                            },
                            ..Default::default()
                        }),
                    );
                } else if let Some(app) = &self.selected_app {
                    let back_page = self.previous_page.clone();
                    let prov = app.provider_name.clone();
                    let pkg = app.pkg_name.clone();
                    let processing_this = self.is_pkg_processing(&pkg);

                    let main_action: Element<'_, Message> = if processing_this {
                        self.render_circular_download_ring(96, false)
                    } else if app.installed {
                        row![
                            button(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::LaunchAppBtn))
                                    .size(14)
                            )
                            .style(cherry_button_style)
                            .on_press(Message::LaunchApp(prov.clone(), pkg.clone()))
                            .padding([10, 20]),
                            button(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::RemoveCleanBtn))
                                    .size(14)
                            )
                            .style(subtle_button_style)
                            .on_press_maybe(if is_busy {
                                None
                            } else {
                                Some(Message::RemoveApp(prov.clone(), pkg.clone()))
                            })
                            .padding([10, 18]),
                        ]
                        .spacing(10)
                        .into()
                    } else {
                        button(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::InstallPackage))
                                .size(14),
                        )
                        .style(cherry_button_style)
                        .on_press_maybe(if is_busy {
                            None
                        } else {
                            Some(Message::InstallApp(prov.clone(), pkg.clone()))
                        })
                        .padding([10, 26])
                        .into()
                    };

                    let badge_text = if app.is_verified {
                        i18n::tr(self.lang, i18n::MsgKey::AutoMsg28)
                    } else if app.provider_name == "AUR" {
                        "Topluluk Paketi (AUR)"
                    } else {
                        i18n::tr(self.lang, i18n::MsgKey::AutoMsg29)
                    };

                    let mut source_row = row![self
                        .txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg30))
                        .size(13)
                        .color(Color::from_rgb(0.75, 0.70, 0.72)),]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    for alt in &app.alternatives {
                        let is_selected = alt.provider_name == app.provider_name;
                        let label = if alt.installed {
                            i18n::tr_fmt(
                                self.lang,
                                i18n::MsgKey::ProviderInstalledFmt,
                                &[&alt.provider_name],
                            )
                        } else {
                            alt.provider_name.clone()
                        };
                        source_row = source_row.push(
                            button(self.txt(label).size(12))
                                .style(if is_selected {
                                    cherry_button_style
                                } else {
                                    subtle_button_style
                                })
                                .padding([6, 14])
                                .on_press(Message::SelectDetailSource(
                                    alt.provider_name.clone(),
                                    alt.pkg_name.clone(),
                                    alt.installed,
                                )),
                        );
                    }

                    let full_desc = self
                        .detail_metadata
                        .as_ref()
                        .map(|m| m.full_description.clone())
                        .unwrap_or_else(|| app.description.clone());

                    let license_info = self
                        .detail_metadata
                        .as_ref()
                        .map(|m| format!("Lisans: {}", m.license))
                        .unwrap_or_default();

                    let mut detail_col = column![
                        row![
                            self.render_app_icon(app, 72),
                            column![
                                row![
                                    self.ltxt(&app.title).size(26),
                                    self.txt(format!("   {}", badge_text))
                                        .size(12)
                                        .color(Color::from_rgb(0.45, 0.78, 0.95)),
                                ]
                                .align_y(Alignment::Center),
                                self.txt(i18n::tr_fmt(
                                    self.lang,
                                    i18n::MsgKey::AutoMsg31,
                                    &[&(app.developer).to_string(), &(app.version).to_string()]
                                ))
                                .size(13)
                                .color(Color::from_rgb(0.85, 0.42, 0.55)),
                                self.txt(i18n::tr_fmt(
                                    self.lang,
                                    i18n::MsgKey::AutoMsg32,
                                    &[&(app.pkg_name).to_string(), &(license_info).to_string()]
                                ))
                                .size(12)
                                .color(Color::from_rgb(0.65, 0.60, 0.63)),
                            ]
                            .spacing(4)
                            .width(Length::Fill),
                            main_action,
                        ]
                        .spacing(18)
                        .align_y(Alignment::Center),
                        horizontal_rule(1),
                        source_row,
                    ]
                    .spacing(16);

                    if let Some(meta) = &self.detail_metadata {
                        if !meta.screenshot_paths.is_empty() {
                            let mut shots_row = row![].spacing(12);
                            for sp in &meta.screenshot_paths {
                                let sp_clone = sp.clone();
                                shots_row = shots_row.push(
                                    button(
                                        image(image::Handle::from_path(sp))
                                            .width(Length::Fill)
                                            .height(175),
                                    )
                                    .style(card_button_style)
                                    .padding(4)
                                    .width(Length::FillPortion(1))
                                    .on_press(Message::ZoomScreenshot(Some(sp_clone))),
                                );
                            }
                            detail_col = detail_col
                                .push(horizontal_rule(1))
                                .push(
                                    self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg33))
                                        .size(15),
                                )
                                .push(shots_row);
                        }
                    } else if self.is_loading_detail {
                        detail_col = detail_col.push(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg34))
                                .size(12)
                                .color(Color::from_rgb(0.65, 0.60, 0.63)),
                        );
                    }

                    detail_col = detail_col
                        .push(horizontal_rule(1))
                        .push(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg35))
                                .size(16),
                        )
                        .push(
                            self.txt(full_desc)
                                .size(14)
                                .color(Color::from_rgb(0.84, 0.80, 0.82)),
                        );

                    body_col = body_col.push(row![
                        button(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::BackBtn))
                                .size(13)
                        )
                        .style(subtle_button_style)
                        .on_press(Message::SelectPage(back_page))
                        .padding([8, 14]),
                        Space::with_width(Length::Fill),
                    ]);

                    body_col =
                        body_col.push(container(detail_col).padding(24).width(Length::Fill).style(
                            |_theme| container::Style {
                                background: Some(CARD_BG.into()),
                                border: iced::Border {
                                    radius: 14.0.into(),
                                    width: 1.0,
                                    color: CARD_BORDER,
                                },
                                ..Default::default()
                            },
                        ));
                }
            }
            Page::Discover(cat) => {
                let subtitle = if cat.as_str() == i18n::tr(self.lang, i18n::MsgKey::CatDiscover) {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg36)
                } else if cat.as_str() == i18n::tr(self.lang, i18n::MsgKey::CatFeatured) {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg37)
                } else if cat.as_str() == i18n::tr(self.lang, i18n::MsgKey::CatProductivity) {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg38)
                } else if cat.as_str() == i18n::tr(self.lang, i18n::MsgKey::CatDevelopment) {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg39)
                } else if cat.as_str() == i18n::tr(self.lang, i18n::MsgKey::CatGames) {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg40)
                } else {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg41)
                };

                let banner_title_col = column![
                    self.txt(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg42,
                        &[&(cat).to_string()]
                    ))
                    .size(24),
                    self.txt(subtitle)
                        .size(14)
                        .color(Color::from_rgb(0.92, 0.82, 0.85)),
                ]
                .spacing(6)
                .width(Length::Fill);

                let banner_refresh_btn = button(
                    container(
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::RefreshListBtn))
                            .size(13),
                    )
                    .center_x(Length::Fill),
                )
                .style(subtle_button_style)
                .on_press(Message::SelectPage(Page::Discover(cat.clone())))
                .width(135)
                .padding([10, 12]);

                let banner_row = if self.lang == i18n::Lang::Ar {
                    row![
                        banner_refresh_btn,
                        Space::with_width(Length::Fill),
                        banner_title_col
                    ]
                } else {
                    row![
                        banner_title_col,
                        Space::with_width(Length::Fill),
                        banner_refresh_btn
                    ]
                }
                .align_y(Alignment::Center);

                let hero_banner =
                    container(banner_row)
                        .padding(24)
                        .width(Length::Fill)
                        .style(|_theme| container::Style {
                            background: Some(Color::from_rgb(0.36, 0.07, 0.16).into()),
                            border: iced::Border {
                                radius: 14.0.into(),
                                width: 1.0,
                                color: CHERRY_HOVER,
                            },
                            ..Default::default()
                        });

                body_col = body_col.push(hero_banner);

                if self.is_loading_featured {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg43))
                                .size(15),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else {
                    body_col = body_col.push(self.render_app_grid(&self.featured_apps, is_busy));
                }
            }
            Page::InstalledApps => {
                body_col = body_col.push(
                    row![
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg44))
                            .size(22),
                        Space::with_width(Length::Fill),
                        self.txt(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::AutoMsg45,
                            &[&(self.installed_apps.len()).to_string()]
                        ))
                        .size(13)
                        .color(Color::from_rgb(0.75, 0.70, 0.72)),
                    ]
                    .align_y(Alignment::Center),
                );

                if self.is_loading_installed {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg46))
                                .size(15),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else if self.installed_apps.is_empty() {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::NoInstalledApps))
                                .size(15),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else {
                    body_col = body_col.push(self.render_app_grid(&self.installed_apps, is_busy));
                }
            }
            Page::SearchResults => {
                body_col = body_col.push(
                    self.txt(i18n::tr_fmt(
                        self.lang,
                        i18n::MsgKey::AutoMsg47,
                        &[&(self.search_query).to_string()],
                    ))
                    .size(20),
                );
                if self.is_searching_apps {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg48))
                                .size(15),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else if self.search_results.is_empty() {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::NoSearchMatches))
                                .size(15),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else {
                    body_col = body_col.push(self.render_app_grid(&self.search_results, is_busy));
                }
            }
            Page::Updates => {
                body_col = body_col.push(
                    row![
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::UpdatesTitle))
                            .size(20),
                        Space::with_width(Length::Fill),
                        self.txt(i18n::tr_fmt(
                            self.lang,
                            i18n::MsgKey::PendingCriticalCount,
                            &[
                                &(self.items.len()).to_string(),
                                &(critical_count).to_string()
                            ]
                        ))
                        .size(13)
                        .color(Color::from_rgb(0.75, 0.70, 0.72)),
                    ]
                    .align_y(Alignment::Center),
                );

                if self.items.is_empty() && !self.is_scanning {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::SystemUpToDateFull))
                                .size(16)
                                .color(Color::from_rgb(0.85, 0.80, 0.82)),
                        )
                        .padding(40)
                        .center_x(Length::Fill),
                    );
                } else {
                    for (idx, item) in self.items.iter().enumerate() {
                        let risk_badge = match item.risk {
                            RiskLevel::CriticalFirmware => self
                                .ltxt(" [BIOS/FIRMWARE] ")
                                .size(12)
                                .color(Color::from_rgb(1.0, 0.42, 0.50)),
                            RiskLevel::RequiresReboot => self
                                .txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg49))
                                .size(12)
                                .color(Color::from_rgb(1.0, 0.65, 0.30)),
                            RiskLevel::Normal => self.txt("").size(12),
                        };

                        let running_badge = if item.is_currently_running {
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg50))
                                .size(12)
                                .color(Color::from_rgb(0.95, 0.82, 0.25))
                        } else {
                            self.txt("").size(12)
                        };

                        let notes_btn: Element<'_, Message> =
                            if item.provider_name == "APT" || item.provider_name == "Flatpak" {
                                button(
                                    self.txt(i18n::tr(self.lang, i18n::MsgKey::NotesBtn))
                                        .size(12),
                                )
                                .style(subtle_button_style)
                                .on_press(Message::FetchChangelog(idx))
                                .padding([5, 12])
                                .into()
                            } else {
                                Space::with_width(0).into()
                            };

                        let hold_btn: Element<'_, Message> =
                            if item.provider_name == "APT" || item.provider_name == "Flatpak" {
                                button(
                                    self.txt(i18n::tr(self.lang, i18n::MsgKey::LockBtn))
                                        .size(12),
                                )
                                .style(subtle_button_style)
                                .on_press(Message::HoldItem(idx))
                                .padding([5, 12])
                                .into()
                            } else {
                                Space::with_width(0).into()
                            };

                        let row_item = row![
                            checkbox("", item.selected)
                                .on_toggle(move |c| Message::ToggleItem(idx, c)),
                            column![
                                row![
                                    self.txt(
                                        if item.name == "Donanım / BIOS Firmware Güncellemesi" {
                                            i18n::tr(self.lang, i18n::MsgKey::FirmwareUpdateDesc)
                                        } else {
                                            item.name.as_str()
                                        }
                                    )
                                    .size(15),
                                    risk_badge,
                                    running_badge,
                                ]
                                .align_y(Alignment::Center),
                                self.txt(format!(
                                    "{}  |  {}  →  {}",
                                    item.provider_name,
                                    if item.current_version == "Kurulu"
                                        || item.current_version == "Installed"
                                    {
                                        i18n::tr(self.lang, i18n::MsgKey::InstalledWord)
                                    } else {
                                        item.current_version.as_str()
                                    },
                                    if item.new_version == "Yeni Sürüm"
                                        || item.new_version == "New Version"
                                    {
                                        i18n::tr(self.lang, i18n::MsgKey::NewVersionWord)
                                    } else {
                                        item.new_version.as_str()
                                    }
                                ))
                                .size(12)
                                .color(Color::from_rgb(0.70, 0.65, 0.68))
                            ]
                            .spacing(2),
                            Space::with_width(Length::Fill),
                            notes_btn,
                            hold_btn,
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center);

                        body_col = body_col.push(
                            container(row_item)
                                .padding(12)
                                .width(Length::Fill)
                                .style(|_theme| container::Style {
                                    background: Some(CARD_BG.into()),
                                    border: iced::Border {
                                        radius: 10.0.into(),
                                        width: 1.0,
                                        color: CARD_BORDER,
                                    },
                                    ..Default::default()
                                }),
                        );
                    }
                }
            }
            Page::GithubApps => {
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppsTitle))
                        .size(22),
                );
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppsIntro))
                        .size(13)
                        .color(Color::from_rgb(0.75, 0.70, 0.72)),
                );
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppsScope))
                        .size(12)
                        .color(Color::from_rgb(0.72, 0.68, 0.70)),
                );

                let repo_and_version = row![
                    text_input("owner/repo", &self.github_repository_input)
                        .on_input(Message::GithubRepositoryChanged)
                        .padding(9)
                        .width(Length::FillPortion(2)),
                    text_input(
                        i18n::tr(self.lang, i18n::MsgKey::GithubAppVersionPlaceholder),
                        &self.github_version_input,
                    )
                    .on_input(Message::GithubVersionChanged)
                    .padding(9)
                    .width(Length::FillPortion(1)),
                ]
                .spacing(8);
                body_col = body_col.push(repo_and_version);

                let selected_path = row![
                    text_input(
                        i18n::tr(self.lang, i18n::MsgKey::GithubAppPathPlaceholder),
                        &self.github_path_input,
                    )
                    .on_input(Message::GithubPathChanged)
                    .padding(9)
                    .width(Length::Fill),
                    button(
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppChooseFile))
                            .size(12)
                    )
                    .style(subtle_button_style)
                    .on_press(Message::PickGithubAppFile)
                    .padding([8, 12]),
                ]
                .spacing(8);
                body_col = body_col.push(selected_path);
                body_col = body_col.push(
                    text_input(
                        i18n::tr(self.lang, i18n::MsgKey::GithubAppAssetPlaceholder),
                        &self.github_asset_input,
                    )
                    .on_input(Message::GithubAssetChanged)
                    .padding(9)
                    .width(Length::Fill),
                );
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppAssetHint))
                        .size(11)
                        .color(Color::from_rgb(0.68, 0.64, 0.67)),
                );

                let add_controls = row![
                    button(
                        self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppTrack))
                            .size(13)
                    )
                    .style(cherry_button_style)
                    .on_press(Message::AddGithubApp)
                    .padding([8, 14]),
                    Space::with_width(Length::Fill),
                    button(
                        self.txt(if self.is_checking_github_apps {
                            i18n::tr(self.lang, i18n::MsgKey::GithubAppChecking)
                        } else {
                            i18n::tr(self.lang, i18n::MsgKey::GithubAppCheck)
                        })
                        .size(12),
                    )
                    .style(subtle_button_style)
                    .on_press_maybe(if self.is_checking_github_apps {
                        None
                    } else {
                        Some(Message::SelectPage(Page::GithubApps))
                    })
                    .padding([8, 14]),
                ]
                .align_y(Alignment::Center);
                body_col = body_col.push(add_controls);

                if let Some(error) = &self.github_apps_error {
                    body_col = body_col.push(
                        self.txt(error)
                            .size(12)
                            .color(Color::from_rgb(1.0, 0.42, 0.50)),
                    );
                }

                if self.github_apps.is_empty() {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppEmpty))
                                .size(14)
                                .color(Color::from_rgb(0.75, 0.70, 0.72)),
                        )
                        .padding(24)
                        .center_x(Length::Fill),
                    );
                } else {
                    for app in &self.github_apps {
                        let repository = app.repository.clone();
                        let path = app.path.clone();
                        let has_update = self.github_app_updates.iter().any(|update| {
                            update.app.repository == app.repository && update.app.path == app.path
                        });
                        let update_button = if has_update {
                            button(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppUpdate))
                                    .size(12),
                            )
                            .style(cherry_button_style)
                            .on_press_maybe(if is_busy {
                                None
                            } else {
                                Some(Message::UpdateGithubApp(repository.clone(), path.clone()))
                            })
                            .padding([6, 12])
                        } else {
                            button(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppUpToDate))
                                    .size(12),
                            )
                            .style(subtle_button_style)
                            .on_press_maybe(None)
                            .padding([6, 12])
                        };
                        let remove_button = button(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::GithubAppRemove))
                                .size(12),
                        )
                        .style(subtle_button_style)
                        .on_press_maybe(if is_busy {
                            None
                        } else {
                            Some(Message::RemoveGithubApp(repository, path))
                        })
                        .padding([6, 10]);
                        let version_text = self
                            .github_app_updates
                            .iter()
                            .find(|update| {
                                update.app.repository == app.repository
                                    && update.app.path == app.path
                            })
                            .map(|update| {
                                i18n::tr_fmt(
                                    self.lang,
                                    i18n::MsgKey::GithubAppVersionChangeFmt,
                                    &[&app.current_version, &update.latest_version],
                                )
                            })
                            .unwrap_or_else(|| {
                                i18n::tr_fmt(
                                    self.lang,
                                    i18n::MsgKey::GithubAppCurrentFmt,
                                    &[&app.current_version],
                                )
                            });
                        let row_item = row![
                            column![
                                self.txt(&app.repository).size(14),
                                self.txt(&app.path)
                                    .size(11)
                                    .color(Color::from_rgb(0.70, 0.65, 0.68)),
                                self.txt(version_text)
                                    .size(11)
                                    .color(Color::from_rgb(0.75, 0.70, 0.72)),
                            ]
                            .spacing(3)
                            .width(Length::Fill),
                            update_button,
                            remove_button,
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center);
                        body_col = body_col.push(
                            container(row_item)
                                .padding(12)
                                .width(Length::Fill)
                                .style(|_theme| container::Style {
                                    background: Some(CARD_BG.into()),
                                    border: iced::Border {
                                        radius: 10.0.into(),
                                        width: 1.0,
                                        color: CARD_BORDER,
                                    },
                                    ..Default::default()
                                }),
                        );
                    }
                }
            }
            Page::HeldPackages => {
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg51))
                        .size(20),
                );
                if self.held_items.is_empty() {
                    body_col = body_col.push(
                        container(
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg52))
                                .size(15)
                                .color(Color::from_rgb(0.75, 0.70, 0.72)),
                        )
                        .padding(30)
                        .center_x(Length::Fill),
                    );
                } else {
                    for (prov, pkg_name) in &self.held_items {
                        let p = prov.clone();
                        let n = pkg_name.clone();
                        let row_item = row![
                            column![
                                self.ltxt(pkg_name).size(15),
                                self.txt(i18n::tr_fmt(
                                    self.lang,
                                    i18n::MsgKey::AutoMsg53,
                                    &[&(prov).to_string()]
                                ))
                                .size(12)
                                .color(Color::from_rgb(0.70, 0.65, 0.68)),
                            ]
                            .spacing(2),
                            Space::with_width(Length::Fill),
                            button(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg54))
                                    .size(12)
                            )
                            .style(cherry_button_style)
                            .on_press(Message::UnholdItem(p, n))
                            .padding([6, 14]),
                        ]
                        .align_y(Alignment::Center);

                        body_col = body_col.push(
                            container(row_item)
                                .padding(12)
                                .width(Length::Fill)
                                .style(|_theme| container::Style {
                                    background: Some(CARD_BG.into()),
                                    border: iced::Border {
                                        radius: 10.0.into(),
                                        width: 1.0,
                                        color: CARD_BORDER,
                                    },
                                    ..Default::default()
                                }),
                        );
                    }
                }
            }
            Page::Maintenance => {
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::MaintenanceTitle))
                        .size(20),
                );

                let maint_cards = row![
                    container(
                        column![
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg55))
                                .size(16),
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg56))
                                .size(13)
                                .color(Color::from_rgb(0.72, 0.68, 0.70)),
                            Space::with_height(Length::Fill),
                            button(self.txt(if self.is_syncing {
                                i18n::tr(self.lang, i18n::MsgKey::AutoMsg57)
                            } else {
                                i18n::tr(self.lang, i18n::MsgKey::RefreshingRepos)
                            }),)
                            .style(cherry_button_style)
                            .on_press_maybe(if self.is_syncing || is_busy {
                                None
                            } else {
                                Some(Message::SyncRepos)
                            })
                            .padding([8, 16]),
                        ]
                        .spacing(8)
                    )
                    .padding(18)
                    .width(Length::FillPortion(1))
                    .height(160)
                    .style(|_theme| container::Style {
                        background: Some(CARD_BG.into()),
                        border: iced::Border {
                            radius: 12.0.into(),
                            width: 1.0,
                            color: CARD_BORDER,
                        },
                        ..Default::default()
                    }),
                    container(
                        column![
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg58))
                                .size(16),
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg59))
                                .size(13)
                                .color(Color::from_rgb(0.72, 0.68, 0.70)),
                            Space::with_height(Length::Fill),
                            button(self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg60)))
                                .style(cherry_button_style)
                                .on_press_maybe(if is_busy {
                                    None
                                } else {
                                    Some(Message::RunCleanup)
                                })
                                .padding([8, 16]),
                        ]
                        .spacing(8)
                    )
                    .padding(18)
                    .width(Length::FillPortion(1))
                    .height(160)
                    .style(|_theme| container::Style {
                        background: Some(CARD_BG.into()),
                        border: iced::Border {
                            radius: 12.0.into(),
                            width: 1.0,
                            color: CARD_BORDER,
                        },
                        ..Default::default()
                    }),
                    container(
                        column![
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg61))
                                .size(16),
                            self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg62))
                                .size(13)
                                .color(Color::from_rgb(0.72, 0.68, 0.70)),
                            Space::with_height(Length::Fill),
                            button(self.txt(if self.timer_enabled {
                                i18n::tr(self.lang, i18n::MsgKey::AutoMsg63)
                            } else {
                                i18n::tr(self.lang, i18n::MsgKey::AutoMsg64)
                            }),)
                            .style(if self.timer_enabled {
                                cherry_button_style
                            } else {
                                subtle_button_style
                            })
                            .on_press(Message::ToggleTimer)
                            .padding([8, 16]),
                        ]
                        .spacing(8)
                    )
                    .padding(18)
                    .width(Length::FillPortion(1))
                    .height(160)
                    .style(|_theme| container::Style {
                        background: Some(CARD_BG.into()),
                        border: iced::Border {
                            radius: 12.0.into(),
                            width: 1.0,
                            color: CARD_BORDER,
                        },
                        ..Default::default()
                    }),
                ]
                .spacing(14);

                body_col = body_col.push(maint_cards);
            }
            &Page::Managers => {
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersTitle))
                        .size(24),
                );
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersSubtitle))
                        .size(14),
                );

                let is_busy = self.active_job.is_some();
                let mut mgr_list = column![].spacing(8);
                for m in &self.managers_cache {
                    let status_txt = if m.available {
                        i18n::tr(self.lang, i18n::MsgKey::ManagersInstalledFmt)
                            .replacen("{}", &m.installed_count.to_string(), 1)
                            .replacen("{}", &m.path, 1)
                    } else {
                        i18n::tr(self.lang, i18n::MsgKey::ManagersNotInstalled).to_string()
                    };
                    let is_core_pm = matches!(
                        m.name.as_str(),
                        "APT / dpkg" | "Pacman" | "DNF / RPM" | "Zypper" | "rpm-ostree" | "NixOS"
                    );
                    let action_el: Element<'_, Message> = if is_core_pm {
                        self.txt("🔒 Sistem").size(11).into()
                    } else if m.available {
                        button(
                            container(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::RemovePackage))
                                    .size(12),
                            )
                            .center_x(Length::Fill),
                        )
                        .style(subtle_button_style)
                        .on_press_maybe(if is_busy {
                            None
                        } else {
                            Some(Message::RemoveManager(m.name.clone()))
                        })
                        .width(84)
                        .padding([6, 10])
                        .into()
                    } else {
                        button(
                            container(
                                self.txt(i18n::tr(self.lang, i18n::MsgKey::InstallPackage))
                                    .size(12),
                            )
                            .center_x(Length::Fill),
                        )
                        .style(cherry_button_style)
                        .on_press_maybe(if is_busy {
                            None
                        } else {
                            Some(Message::InstallManager(m.name.clone()))
                        })
                        .width(84)
                        .padding([6, 10])
                        .into()
                    };
                    let row_content = row![
                        column![
                            self.txt(&m.name).size(15),
                            self.txt(i18n::tr(self.lang, m.subtitle)).size(12),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        self.txt(status_txt).size(12),
                        Space::with_width(12),
                        action_el,
                    ]
                    .align_y(iced::Alignment::Center);

                    let card = container(row_content)
                        .padding([12, 16])
                        .width(Length::Fill)
                        .style(|_theme| container::Style {
                            background: Some(CARD_BG.into()),
                            border: iced::Border {
                                radius: 10.0.into(),
                                width: 1.0,
                                color: CARD_BORDER,
                            },
                            ..Default::default()
                        });
                    mgr_list = mgr_list.push(card);
                }

                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersSectionPkgs))
                        .size(16),
                );
                body_col = body_col.push(mgr_list);

                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersSectionStores))
                        .size(16),
                );
                body_col = body_col.push(
                    container(
                        column![
                            self.txt(
                                i18n::tr(self.lang, i18n::MsgKey::ManagersAppImageStoreFmt)
                                    .replacen("{}", &self.appimage_store_count.to_string(), 1)
                            )
                            .size(13),
                            self.txt(
                                i18n::tr(self.lang, i18n::MsgKey::ManagersTarballStoreFmt)
                                    .replacen("{}", &self.tarball_store_count.to_string(), 1)
                            )
                            .size(13),
                        ]
                        .spacing(6),
                    )
                    .padding([12, 16])
                    .width(Length::Fill)
                    .style(|_theme| container::Style {
                        background: Some(CARD_BG.into()),
                        border: iced::Border {
                            radius: 10.0.into(),
                            width: 1.0,
                            color: CARD_BORDER,
                        },
                        ..Default::default()
                    }),
                );

                let mut counts_col = column![].spacing(6);
                for m in &self.managers_cache {
                    counts_col = counts_col.push(row![
                        self.txt(&m.name).size(13).width(Length::Fill),
                        self.txt(format!("{}", m.installed_count)).size(13),
                    ]);
                }
                body_col = body_col.push(
                    self.txt(i18n::tr(self.lang, i18n::MsgKey::ManagersSectionInstalled))
                        .size(16),
                );
                body_col = body_col.push(
                    container(counts_col)
                        .padding([12, 16])
                        .width(Length::Fill)
                        .style(|_theme| container::Style {
                            background: Some(CARD_BG.into()),
                            border: iced::Border {
                                radius: 10.0.into(),
                                width: 1.0,
                                color: CARD_BORDER,
                            },
                            ..Default::default()
                        }),
                );
            }
        }

        content_col = content_col.push(scrollable(body_col).height(Length::Fill));

        if self.show_console && !self.logs.is_empty() {
            let log_text = self.logs.join("\n");
            content_col = content_col.push(
                container(scrollable(self.txt(log_text).size(12)).height(130))
                    .padding(12)
                    .width(Length::Fill)
                    .style(|_theme| container::Style {
                        background: Some(Color::from_rgb(0.07, 0.06, 0.08).into()),
                        border: iced::Border {
                            radius: 8.0.into(),
                            width: 1.0,
                            color: Color::from_rgb(0.32, 0.14, 0.20),
                        },
                        ..Default::default()
                    }),
            );
        }

        if self.current_page == Page::Updates || is_busy {
            let all_selected = !self.items.is_empty() && selected_count == self.items.len();
            let mut footer = row![
                checkbox(i18n::tr(self.lang, i18n::MsgKey::AutoMsg65), all_selected)
                    .on_toggle(Message::ToggleSelectAll),
                Space::with_width(Length::Fill),
            ]
            .spacing(16)
            .align_y(Alignment::Center);

            if self.has_timeshift {
                footer = footer.push(
                    checkbox(
                        i18n::tr(self.lang, i18n::MsgKey::AutoMsg66),
                        self.take_snapshot,
                    )
                    .on_toggle(Message::ToggleSnapshot),
                );
            }

            if is_busy {
                footer = footer.push(
                    button(self.txt(i18n::tr(self.lang, i18n::MsgKey::AutoMsg67)))
                        .style(subtle_button_style)
                        .on_press(Message::RequestCancel)
                        .padding([10, 16]),
                );
            }

            footer = footer.push(
                button(self.txt(if is_busy {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg68)
                } else {
                    i18n::tr(self.lang, i18n::MsgKey::AutoMsg69)
                }))
                .style(cherry_button_style)
                .on_press_maybe(if selected_count == 0 || is_busy {
                    None
                } else {
                    Some(Message::StartUpdates)
                })
                .padding([10, 20]),
            );

            content_col = content_col.push(horizontal_rule(1)).push(footer);
        }

        let main_area = container(content_col)
            .padding(24)
            .width(Length::Fill)
            .height(Length::Fill);

        let root_row = if self.lang == i18n::Lang::Ar {
            row![main_area, vertical_rule(1), sidebar]
        } else {
            row![sidebar, vertical_rule(1), main_area]
        };

        root_row.width(Length::Fill).height(Length::Fill).into()
    }
}

async fn execute_live_job(
    job: ActiveJob,
    output: &mut futures::channel::mpsc::Sender<Message>,
) -> Result<(), String> {
    let (log_tx, mut log_rx) = mpsc::channel::<String>(128);
    let mut out_clone = output.clone();

    let forwarder = tokio::spawn(async move {
        while let Some(line) = log_rx.recv().await {
            let _ = out_clone.send(Message::StreamLog(line)).await;
        }
    });

    let res = match job.kind {
        JobKind::InstallApp { provider, name } => {
            install_application(&job.root, &provider, &name, log_tx.clone())
                .await
                .map(|_| ())
        }
        JobKind::RemoveApp { provider, name } => {
            remove_application(&job.root, &provider, &name, log_tx.clone())
                .await
                .map(|_| ())
        }
        JobKind::InstallLocalFile { file_path } => {
            install_local_package_file(&job.root, &file_path, log_tx.clone())
                .await
                .map(|_| ())
        }
        JobKind::ManageManager { name, install } => {
            manage_package_manager(&job.root, &name, install, log_tx.clone())
                .await
                .map(|_| ())
        }
        JobKind::GithubAppUpdate { repository, path } => {
            let message = update_github_app(&job.root, &repository, &path).await?;
            let _ = log_tx.send(message).await;
            Ok(())
        }
        JobKind::Updates {
            items,
            take_snapshot,
        } => {
            if items.iter().any(|item| item.id == "github:cherrypit") {
                let _ = log_tx
                    .send("CherryPit güncellemesi indiriliyor ve doğrulanıyor...".into())
                    .await;
                let message = update_cherrypit(&job.root).await?;
                let _ = log_tx.send(message).await;
            }
            let providers = detect_providers().await;
            let mut root_cmds: Vec<PrivilegedCommand> = Vec::new();

            if take_snapshot {
                let lang = i18n::Lang::load_saved_or_system();
                let _ = log_tx
                    .send(i18n::tr(lang, i18n::MsgKey::SnapshotStarting).to_string())
                    .await;
                root_cmds.push(PrivilegedCommand {
                    program: "timeshift".into(),
                    args: vec![
                        "--create".into(),
                        "--comments".into(),
                        "CherryPit Pre-Update Backup".into(),
                    ],
                    env: Vec::new(),
                    allow_failure: false,
                });
            }

            for prov in &providers {
                let matching: Vec<UpdateItem> = items
                    .iter()
                    .filter(|i| i.provider_name == prov.name())
                    .cloned()
                    .collect();
                if !matching.is_empty() {
                    if let Some(commands) = prov.privileged_update_commands(&matching) {
                        let lang = i18n::Lang::load_saved_or_system();
                        for cmd in commands {
                            let progress =
                                i18n::tr_fmt(lang, i18n::MsgKey::AutoMsg72, &[prov.name()]);
                            let _ = log_tx.send(format!("{progress} {cmd}")).await;
                            root_cmds.push(cmd);
                        }
                    }
                }
            }

            if !root_cmds.is_empty() {
                job.root
                    .run_privileged_commands(&root_cmds, Some(log_tx.clone()))
                    .await?;
            }

            if !job.cancel_flag.load(Ordering::SeqCst) {
                let (prog_tx, mut prog_rx) = mpsc::channel::<UpdateProgress>(128);
                let ltx = log_tx.clone();
                let bridge = tokio::spawn(async move {
                    while let Some(ev) = prog_rx.recv().await {
                        if let UpdateProgress::Log(l) = ev {
                            let _ = ltx.send(l).await;
                        }
                    }
                });

                let mut apply_error = None;
                for prov in providers {
                    if job.cancel_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let matching: Vec<UpdateItem> = items
                        .iter()
                        .filter(|i| i.provider_name == prov.name())
                        .cloned()
                        .collect();
                    if !matching.is_empty() && prov.privileged_update_commands(&matching).is_none()
                    {
                        let _ = log_tx
                            .send(i18n::tr_fmt(
                                i18n::Lang::load_saved_or_system(),
                                i18n::MsgKey::AutoMsg72,
                                &[prov.name()],
                            ))
                            .await;
                        if let Err(error) = prov.apply_updates(&matching, prog_tx.clone()).await {
                            apply_error = Some(error.to_string());
                            break;
                        }
                    }
                }
                drop(prog_tx);
                let _ = bridge.await;
                if let Some(error) = apply_error {
                    return Err(error);
                }
            }
            Ok(())
        }
    };

    drop(log_tx);
    let _ = forwarder.await;
    res
}

async fn scan_all_sources() -> (
    Vec<UpdateItem>,
    Vec<(String, String)>,
    Vec<String>,
    Vec<String>,
    bool,
    bool,
) {
    let providers = detect_providers().await;
    let mut provider_names = Vec::new();
    let mut all_items = Vec::new();
    let mut errors = Vec::new();

    for prov in &providers {
        provider_names.push(prov.name().to_string());
        match prov.check_updates().await {
            Ok(mut list) => all_items.append(&mut list),
            Err(e) => errors.push(format!("{}: {}", prov.name(), e)),
        }
    }
    match check_cherrypit_update().await {
        Ok(Some(item)) => all_items.push(item),
        Ok(None) => {}
        Err(error) => errors.push(format!("CherryPit (GitHub): {error}")),
    }

    let held = list_held_packages().await;

    let has_ts = Command::new("which")
        .arg("timeshift")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);

    let timer_active = Command::new("systemctl")
        .args(["--user", "is-active", "cherrypit-check.timer"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);

    all_items.sort_by_key(|item| match item.risk {
        RiskLevel::CriticalFirmware => 0,
        RiskLevel::RequiresReboot => 1,
        RiskLevel::Normal => 2,
    });

    (
        all_items,
        held,
        provider_names,
        errors,
        has_ts,
        timer_active,
    )
}

#[derive(Clone, Debug)]
struct ManagerInfo {
    name: String,
    subtitle: i18n::MsgKey,
    path: String,
    installed_count: usize,
    available: bool,
}

async fn collect_managers_overview() -> (Vec<ManagerInfo>, usize, usize) {
    let specs: &[(&str, i18n::MsgKey, &[&str], &[&str])] = &[
        (
            "APT / dpkg",
            i18n::MsgKey::MgrDescApt,
            &["dpkg-query", "apt"],
            &["-W", "-f=x\n"],
        ),
        ("Pacman", i18n::MsgKey::MgrDescPacman, &["pacman"], &["-Qq"]),
        (
            "DNF / RPM",
            i18n::MsgKey::MgrDescDnf,
            &["rpm", "dnf"],
            &["-qa"],
        ),
        (
            "Zypper",
            i18n::MsgKey::MgrDescZypper,
            &["zypper"],
            &["se", "--installed-only", "-t", "package"],
        ),
        (
            "rpm-ostree",
            i18n::MsgKey::MgrDescRpmOstree,
            &["rpm-ostree"],
            &["status"],
        ),
        (
            "NixOS",
            i18n::MsgKey::MgrDescNixOS,
            &["nixos-rebuild"],
            &["list-generations"],
        ),
        (
            "Flatpak",
            i18n::MsgKey::MgrDescFlatpak,
            &["flatpak"],
            &["list", "--app", "--columns=application"],
        ),
        ("Snap", i18n::MsgKey::MgrDescSnap, &["snap"], &["list"]),
        (
            "Homebrew",
            i18n::MsgKey::MgrDescHomebrew,
            &["brew"],
            &["list", "--formula"],
        ),
        (
            "fwupd",
            i18n::MsgKey::MgrDescFwupd,
            &["fwupdmgr"],
            &["get-devices"],
        ),
    ];

    let mut managers = Vec::new();
    for (name, subtitle, bins, count_args) in specs {
        let mut found_bin: Option<String> = None;
        for b in *bins {
            if let Ok(out) = Command::new("which").arg(b).output().await {
                if out.status.success() {
                    let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !path_str.is_empty() {
                        found_bin = Some(path_str);
                        break;
                    }
                }
            }
        }

        if let Some(bin_path) = found_bin {
            let count = Command::new(&bin_path)
                .args(*count_args)
                .output()
                .await
                .map(|o| {
                    let txt = String::from_utf8_lossy(&o.stdout);
                    let lines = txt.lines().filter(|l| !l.trim().is_empty()).count();
                    if *name == "Snap" && lines > 0 {
                        lines - 1
                    } else {
                        lines
                    }
                })
                .unwrap_or(0);
            managers.push(ManagerInfo {
                name: (*name).to_string(),
                subtitle: *subtitle,
                path: bin_path,
                installed_count: count,
                available: true,
            });
        } else {
            managers.push(ManagerInfo {
                name: (*name).to_string(),
                subtitle: *subtitle,
                path: "Kurulu degil".to_string(),
                installed_count: 0,
                available: false,
            });
        }
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let appimage_dir = std::path::PathBuf::from(&home).join(".local/share/cherrypit/appimages");
    let tarball_dir = std::path::PathBuf::from(&home).join(".local/share/cherrypit/tarballs");
    let count_files = |d: &std::path::PathBuf| -> usize {
        std::fs::read_dir(d)
            .map(|rd| rd.flatten().filter(|e| e.path().is_file()).count())
            .unwrap_or(0)
    };

    (
        managers,
        count_files(&appimage_dir),
        count_files(&tarball_dir),
    )
}

async fn set_systemd_timer(enable: bool) -> bool {
    if let Ok(home) = std::env::var("HOME") {
        let user_dir = std::path::PathBuf::from(&home).join(".config/systemd/user");
        let _ = tokio::fs::create_dir_all(&user_dir).await;
        let service = "[Unit]\nDescription=CherryPit Daily Update Check\n\n[Service]\nType=oneshot\nExecStart=/usr/bin/env bash -lc 'if command -v notify-send >/dev/null 2>&1; then UPDATES=$(apt list --upgradable 2>/dev/null | grep -c upgradable || true); if [ \"$UPDATES\" -gt 0 ]; then notify-send \"CherryPit\" \"$UPDATES system updates available\"; fi; fi'\n";
        let timer = "[Unit]\nDescription=Daily CherryPit Update Check\n\n[Timer]\nOnBootSec=10min\nOnUnitActiveSec=24h\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n";
        let _ = tokio::fs::write(user_dir.join("cherrypit-check.service"), service).await;
        let _ = tokio::fs::write(user_dir.join("cherrypit-check.timer"), timer).await;
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()
            .await;
    }

    let action = if enable { "enable" } else { "disable" };
    let _ = Command::new("systemctl")
        .args(["--user", action, "--now", "cherrypit-check.timer"])
        .status()
        .await;

    Command::new("systemctl")
        .args(["--user", "is-active", "cherrypit-check.timer"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false)
}

async fn repair_system_with_session(root: &RootSession) -> Result<String, String> {
    let lock_res = repair_package_locks_and_state(root).await?;
    let providers = detect_providers().await;
    for prov in providers {
        if let Ok(msg) = prov.repair().await {
            if !msg.contains("gerekmiyor") {
                return Ok(format!("{} • {}", lock_res, msg));
            }
        }
    }
    Ok(lock_res)
}
