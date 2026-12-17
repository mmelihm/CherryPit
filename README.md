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

## Release Highlights — v2.1.0

### What's New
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

## Quick Start (Portable AppImage — Runs on Any Linux Distro)

Download `CherryPit-x86_64.AppImage` from the Releases page and run it with zero installation:

    chmod +x CherryPit-x86_64.AppImage
    ./CherryPit-x86_64.AppImage

## Building from Source

    git clone https://github.com/mmelihm/CherryPit.git
    cd CherryPit
    cargo run --release -p updater-gui

To package a standalone AppImage locally:

    ./scripts/build-appimage.sh

## License

MIT License — see LICENSE for details.
