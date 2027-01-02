<div align="center">

<img src="assets/cherrypit.svg" width="96" height="96" alt="CherryPit Logo" />

# CherryPit

**A Fast, Unified Linux App Center & System Updater Built in Rust**

</div>

---

## Overview

**CherryPit** is a modern, lightweight Linux application store and universal system updater written in Rust using the GPU-accelerated **Iced** framework. It unifies native distribution package managers, universal sandboxed formats, and firmware updates into a single interface.

### Key Features

- **Unified Package Management:** Discovers, installs, updates, and removes packages across **APT**, **Pacman**, **AUR (`yay`/`paru`)**, **DNF**, **Zypper**, **Flatpak**, **Snap**, and **fwupd** (BIOS/UEFI firmware).
- **Curated App Store & Live Search:** Browse trending and categorized desktop applications with verified publisher badges, screenshots, and multi-source installation options.
- **Local Package Installer:** Install local `.deb`, `.rpm`, and `.pkg.tar.zst` files directly from the UI.
- **System Safety & Maintenance:** Automatic **Timeshift** snapshot creation before system-wide upgrades, critical kernel/firmware risk alerts, package pinning (`Held Packages`), cache cleanup, orphaned dependency removal, and database repair tools.
- **101-Language Internationalization (i18n), Searchable Language Picker & RTL Support:** Instant runtime language switching with live keyword filtering across **101 languages** — including major world languages, **Arabic/Uyghur RTL**, and the complete **Ural-Altaic language family** (Turkic, Mongolic, Tungusic-Manchu, Uralic/Finno-Ugric & Samoyedic, and Korean-Japonic, covering autonomous and endangered dialects).
- **Root-Aware Snap Updates:** Automatic privilege escalation (`sudo -n` / `pkexec`) for Snap refreshes alongside APT, Pacman, AUR, DNF, Zypper, Flatpak, and fwupd.

### Distribution support

The updater detects APT (Debian/Ubuntu), Pacman/AUR (Arch), DNF (Fedora/RHEL-family), Zypper (openSUSE), `rpm-ostree` (Fedora Silverblue/Bazzite), and NixOS channel or flake configurations. On rpm-ostree systems, CherryPit avoids using DNF for system updates. NixOS channel mode offers a channel refresh/rebuild candidate when channels are configured; it does not determine whether the resulting system closure differs before applying it.

Automated CI runs unit tests on Ubuntu 24.04 and cross-compiles the five release targets listed below. Silverblue, Bazzite, and NixOS have not been validated in live VMs in this project environment; support for those systems should be treated as unverified until tested on the target installation. This list is not a guarantee of compatibility with every Linux distribution.

## Release Highlights — v2.4.0

### What's New
- **GitHub Release updates:** CherryPit verifies release SHA-256 digests before replacing its own binary; selected standalone AppImages/executables can be tracked and updated with explicit approval.
- **Complete GitHub-app localization:** The new GitHub app updater UI has translated strings for all 101 supported languages, using the existing fallback mappings for regional and minority languages.
- **Hardened AppImage startup:** Avoid an empty library search-path component that could load libraries from the current directory.
- **Multi-architecture Linux builds:** Release assets target x86_64, ARM64, ARMv7, PowerPC 64-bit little-endian, and IBM Z. The x86_64 AppImage remains available; other targets are distributed as architecture-specific tarballs.
- **Shared privilege authorization:** Privileged work uses the application's shared authorization session; Snap and firmware updates use the same command runner, and commands are passed as arguments rather than shell strings.
- **Expanded system update providers:** Added rpm-ostree support for Silverblue/Bazzite and NixOS channel/flake update flows.

## Previous Release — v2.2.0
- **One-click package manager setup:** Install or remove Flatpak, Snap, fwupd, and Homebrew from the Managers page, with automatic repository setup where supported.
- **Core package manager protection:** A lock indicator prevents accidental removal of the distribution's native package manager.

## Previous Release — v2.1.0
- **101-Language Internationalization (i18n) & Full Ural-Altaic Support:** Expanded from 12 to **101 languages**, covering major world languages, **Arabic & Uyghur Right-to-Left (RTL)** layouts, and the complete **Ural-Altaic language family** (Turkic, Mongolic, Tungusic–Manchu, Uralic/Finno-Ugric & Samoyedic, and Korean–Japonic — including autonomous and endangered dialects).
- **Searchable & Scrollable Sidebar Language Picker:** Replaced the static dropdown with an instant keyword-filtering language selector (`name` or `ISO code`).
- **Complete UI Localization:** Eliminated remaining hardcoded status strings (`Installed`, `Installing`, provider badges, and firmware labels) across all language dictionaries.
- **Root-Aware Snap Updates:** Added automatic privilege escalation (`sudo -n` / `pkexec`) for Snap package refreshes to prevent `access denied` errors.

<details>
<summary><strong>View All 101 Supported Languages in v2.1.0 (Click to expand)</strong></summary>

- **Global & European Languages (21):** `Türkçe (tr)`, `English (en)`, `Русский (ru)`, `Deutsch (de)`, `Japanese (ja)`, `Chinese (zh)`, `Español (es)`, `Hindi (hi)`, `Français (fr)`, `Korean (ko)`, `Arabic (ar)`, `Português (pt)`, `Nederlands (nl)`, `Dansk (da)`, `Norsk (nb)`, `Svenska (sv)`, `Suomi (fi)`, `Eesti (et)`, `Lietuvių (lt)`, `Latviešu (lv)`, `Українська (uk)`
- **Turkic Languages (33):** `Azərbaycanca (az)`, `Türkmençe (tk)`, `Oʻzbekcha (uz)`, `Қазақша (kk)`, `Кыргызча (ky)`, `Татарча (tt)`, `Башҡортса (ba)`, `Чӑвашла (cv)`, `Саха тыла (sah)`, `Тыва дыл (tyv)`, `ئۇيغۇرچە (ug)`, `Gagauzça (gag)`, `Qırımtatarca (crh)`, `Qaraqalpaqsha (kaa)`, `Хакас тілі (kjh)`, `Алтай тили (alt)`, `Къумукъ тил (kum)`, `Къарачай-малкъар (krc)`, `Ногай тили (nog)`, `Шор тили (cjs)`, `Долган тыла (dlg)`, `Salarça (slr)`, `Sarïg Yogïr (ybe)`, `Qalacça (klj)`, `Тоъфа дыл (kim)`, `Сойыт дыл (soy)`, `Чулым тили (clw)`, `Телеут тили (tlt)`, `Кърымчах тили (jct)`, `Къарай тили (kdr)`, `Урум тили (uum)`, `ئەينۇ (aib)`, `İli Türkçesi (ili)`
- **Mongolic Languages (9):** `Монгол (mn)`, `Буряад хэлэн (bua)`, `Хальмг келн (xal)`, `Daor (dta)`, `Dongxiang (sce)`, `Monguor / Tu (mjg)`, `Bonan (peh)`, `Kangjia (kxs)`, `Moghol (mhj)`
- **Tungusic–Manchu Languages (10):** `Manju gisun (mnc)`, `Эвэды турэн (evn)`, `Эвэды төрэн (eve)`, `На̄най хэсэни (gld)`, `Удиэ кэсэни (ude)`, `Орочи кэсэни (oac)`, `Ульча хэсэни (ulc)`, `Негидальский (neg)`, `Sibe / Xibe (sjo)`, `Oroqen (orh)`
- **Uralic — Finno-Ugric & Samoyedic Languages (26):** `Magyar (hu)`, `Davvisámegiella (se)`, `Удмурт кыл (udm)`, `Коми кыв (kv)`, `Марий йылме (chm)`, `Karjalan kieli (krl)`, `Vepsän kel’ (vep)`, `Vađđa ceeli (vot)`, `Ižoran keeli (izh)`, `Līvõ kēļ (liv)`, `Võro kiil (vro)`, `Anarâškielâ (smn)`, `Sääʹmǩiõll (sms)`, `Кӣллт са̄мь кӣлл (sjd)`, `Julevsámegiella (smj)`, `Åarjelsaemien (sma)`, `Эрзянь кель (myv)`, `Мокшень кяль (mdf)`, `Кырык мары (mrj)`, `Перем коми кыв (koi)`, `Ханты ясаӈ (kca)`, `Маньси латыӈ (mns)`, `Ненэцяʼ вада (yrk)`, `Онаь базаан (enf)`, `Няˮ сиәде (nio)`, `Шӧльӄумыт әты (sel)`
- **Korean & Japonic Languages (2):** `うちなーぐち (ryu)`, `제주말 (jje)`

</details>

## Downloads

The GitHub Releases page provides an x86_64 AppImage and architecture-specific tarballs. Download the asset matching the machine's architecture:

| Architecture | Release asset |
|---|---|
| x86_64 | `CherryPit-x86_64.AppImage` or `CherryPit-x86_64-unknown-linux-gnu.tar.gz` |
| ARM64 | `CherryPit-aarch64-unknown-linux-gnu.tar.gz` |
| ARMv7 (32-bit ARM hard-float) | `CherryPit-armv7-unknown-linux-gnueabihf.tar.gz` |
| PowerPC 64-bit little-endian | `CherryPit-powerpc64le-unknown-linux-gnu.tar.gz` |
| IBM Z | `CherryPit-s390x-unknown-linux-gnu.tar.gz` |

RISC-V 64-bit is not included in this release because its GUI build dependencies could not be resolved in CI.

For an x86_64 AppImage:

Download `CherryPit-x86_64.AppImage` from the Releases page and run it with zero installation:

    chmod +x CherryPit-x86_64.AppImage
    ./CherryPit-x86_64.AppImage

For a tarball, extract it and run `usr/bin/cherrypit`; per-user installation commands are included in `README-INSTALL.txt`. Tarballs contain dynamically linked GNU/Linux binaries; install the matching architecture's system GUI libraries if they are missing.

## GitHub Release Updates

CherryPit checks its stable GitHub Release during the update scan. It selects the asset for the running architecture, verifies the SHA-256 digest published by GitHub, and only replaces the executable after the user selects the update. System-owned installations require administrator authorization; the app must be restarted after updating. New releases include a standalone executable asset so tarball installations can update without extracting an archive.

The **GitHub Apps** page can track an existing AppImage or standalone executable when you provide its `owner/repo`, installed file, current SemVer version, and exact release asset name (optionally using `{version}` and `{arch}`). Updates are checked against the latest stable release and require an explicit click. Package-manager installs (`.deb`, `.rpm`, Flatpak) and apps distributed as archives are not replaced this way; keep those on their normal package-manager update path. All 101 supported language selections have localized text for this page through CherryPit's existing fallback mappings.

Privileged operations use a shared `RootSession` established at startup or through the explicit authorization control; individual providers do not start their own hidden authorization flow. Snap and firmware updates use this same command runner, and Polkit work is grouped through a helper process.

The GitHub-provided SHA-256 digest detects corrupted or mismatched downloads, but it is not an independent publisher signature and cannot protect against a compromised GitHub account or repository. CherryPit therefore does not install these updates silently. The asset name and architecture must match exactly; an unavailable digest, unexpected asset, or invalid version stops the update.

## Building from Source

    git clone https://github.com/mmelihm/CherryPit.git
    cd CherryPit
    cargo run --release -p updater-gui

To package a standalone AppImage locally:

    ./scripts/build-appimage.sh

To cross-build one of the listed GNU/Linux targets, install Docker and `cross` (`cargo install cross --version 0.2.5 --locked`), then run:

    cross build --release --locked --target aarch64-unknown-linux-gnu -p updater-gui
    scripts/package-linux-tarball.sh aarch64-unknown-linux-gnu

## License

MIT License — see LICENSE for details.
