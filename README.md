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
