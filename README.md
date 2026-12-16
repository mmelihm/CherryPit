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
- **12-Language Internationalization (i18n) & Full RTL Support:** Instant runtime language switching across **English, Türkçe, Русский, Deutsch, 日本語, 中文, Español, हिन्दी, Français, 한국어, العربية (Right-to-Left layout), and Português**.

## Quick Start (Portable AppImage — Runs on Any Linux Distro)

Download `CherryPit-x86_64.AppImage` from the Releases page and run it with zero installation:

    chmod +x CherryPit-x86_64.AppImage
    ./CherryPit-x86_64.AppImage

## Building from Source

    git clone https://github.com/YOUR_USERNAME/CherryPit.git
    cd CherryPit
    cargo run --release -p updater-gui

To package a standalone AppImage locally:

    ./scripts/build-appimage.sh

## License

MIT License — see LICENSE for details.
