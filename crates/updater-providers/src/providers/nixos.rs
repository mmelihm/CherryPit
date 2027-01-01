use crate::cmd_exists;
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc;
use updater_core::{
    PrivilegedCommand, ProviderError, RiskLevel, UpdateItem, UpdateProgress, UpdateProvider,
};

const NIXOS_CONFIG_DIR: &str = "/etc/nixos";

pub struct NixOSProvider;

pub fn is_nixos_host() -> bool {
    Path::new("/etc/NIXOS").exists()
        || std::fs::read_to_string("/etc/os-release")
            .map(|release| {
                release
                    .lines()
                    .any(|line| line == "ID=nixos" || line == "ID=\"nixos\"")
            })
            .unwrap_or(false)
}

fn flake_lock_path() -> PathBuf {
    Path::new(NIXOS_CONFIG_DIR).join("flake.lock")
}

async fn select_flake_configuration() -> Result<String, ProviderError> {
    let output = Command::new("nix")
        .args([
            "eval",
            "--json",
            "--apply",
            "builtins.attrNames",
            "/etc/nixos#nixosConfigurations",
        ])
        .output()
        .await
        .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
    if !output.status.success() {
        return Err(ProviderError::CommandFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    let configurations: Vec<String> = serde_json::from_slice(&output.stdout)
        .map_err(|error| ProviderError::ParseError(error.to_string()))?;
    let hostname = Command::new("hostname")
        .output()
        .await
        .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
    if !hostname.status.success() {
        return Err(ProviderError::CommandFailed(
            String::from_utf8_lossy(&hostname.stderr).trim().to_string(),
        ));
    }
    let hostname = String::from_utf8_lossy(&hostname.stdout).trim().to_string();

    if configurations.iter().any(|name| name == &hostname) {
        return Ok(hostname);
    }
    if configurations.len() == 1 {
        return Ok(configurations[0].clone());
    }

    Err(ProviderError::CommandFailed(
        "Flake hedefi otomatik belirlenemedi; tek bir nixosConfiguration veya hostname ile eşleşen bir yapılandırma gerekli.".into(),
    ))
}

async fn flake_lock_update_available() -> Result<bool, ProviderError> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| ProviderError::CommandFailed(error.to_string()))?
        .as_nanos();
    let candidate_lock = std::env::temp_dir().join(format!(
        "cherrypit-flake-lock-{}-{nonce}.json",
        std::process::id()
    ));
    let candidate_lock_arg = candidate_lock.to_string_lossy().to_string();

    let result = async {
        let output = Command::new("nix")
            .args([
                "flake",
                "update",
                "--output-lock-file",
                &candidate_lock_arg,
                "--flake",
                NIXOS_CONFIG_DIR,
            ])
            .output()
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
        if !output.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }

        let candidate = tokio::fs::read(&candidate_lock)
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
        let current = match tokio::fs::read(flake_lock_path()).await {
            Ok(lock) => Some(lock),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(ProviderError::CommandFailed(error.to_string())),
        };
        Ok(current.as_deref() != Some(candidate.as_slice()))
    }
    .await;

    if candidate_lock.exists() {
        tokio::fs::remove_file(&candidate_lock)
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
    }
    result
}

fn update_item(name: String, current_version: String, new_version: String) -> UpdateItem {
    UpdateItem {
        id: format!("nixos:{name}"),
        name,
        provider_name: "NixOS".into(),
        current_version,
        new_version,
        download_size_bytes: 0,
        risk: RiskLevel::RequiresReboot,
        is_currently_running: false,
        is_phased: false,
        selected: true,
    }
}

#[async_trait]
impl UpdateProvider for NixOSProvider {
    fn name(&self) -> &'static str {
        "NixOS"
    }

    async fn is_available(&self) -> bool {
        is_nixos_host() && cmd_exists("nixos-rebuild").await && cmd_exists("nix").await
    }

    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let version = Command::new("nixos-version")
            .output()
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
        if !version.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&version.stderr).trim().to_string(),
            ));
        }
        let current_version = String::from_utf8_lossy(&version.stdout).trim().to_string();
        if current_version.is_empty() {
            return Err(ProviderError::ParseError(
                "nixos-version returned an empty version.".into(),
            ));
        }

        if Path::new(NIXOS_CONFIG_DIR).join("flake.nix").exists() {
            if !flake_lock_update_available().await? {
                return Ok(Vec::new());
            }
            let configuration = select_flake_configuration().await?;
            return Ok(vec![update_item(
                format!("flake:{configuration}"),
                current_version,
                "Flake inputs have updates".into(),
            )]);
        }

        let channels = Command::new("nix-channel")
            .arg("--list")
            .output()
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;
        if !channels.status.success() {
            return Err(ProviderError::CommandFailed(
                String::from_utf8_lossy(&channels.stderr).trim().to_string(),
            ));
        }
        let root_channel = Path::new("/nix/var/nix/profiles/per-user/root/channels/nixos").exists();
        if String::from_utf8_lossy(&channels.stdout).trim().is_empty() && !root_channel {
            return Ok(Vec::new());
        }

        Ok(vec![update_item(
            "channel".into(),
            current_version,
            "Refresh configured channel".into(),
        )])
    }

    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        if items.len() != 1 || items[0].provider_name != self.name() {
            return None;
        }
        let item = items.first()?;
        if item.name == "channel" {
            return Some(vec![PrivilegedCommand::new(
                "nixos-rebuild",
                ["switch", "--upgrade"],
            )]);
        }

        let configuration = item.name.strip_prefix("flake:")?;
        Some(vec![
            PrivilegedCommand::new("nix", ["flake", "update", "--flake", NIXOS_CONFIG_DIR]),
            PrivilegedCommand::new(
                "nixos-rebuild",
                [
                    "switch".to_string(),
                    "--flake".to_string(),
                    format!("{NIXOS_CONFIG_DIR}#{configuration}"),
                ],
            ),
        ])
    }

    async fn apply_updates(
        &self,
        items: &[UpdateItem],
        _progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError> {
        if items.is_empty() {
            Ok(())
        } else {
            Err(ProviderError::CommandFailed(
                "NixOS güncellemeleri yönetici komut yürütücüsü üzerinden uygulanmalıdır.".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_channel_upgrade_without_shell_interpolation() {
        let item = update_item("channel".into(), "current".into(), "latest".into());
        let commands = NixOSProvider
            .privileged_update_commands(&[item])
            .expect("channel mode should have an update command");
        assert_eq!(commands[0].program, "nixos-rebuild");
        assert_eq!(commands[0].args, ["switch", "--upgrade"]);
    }

    #[test]
    fn flake_update_targets_the_detected_configuration_as_an_argument() {
        let item = update_item(
            "flake:workstation;not-shell".into(),
            "current".into(),
            "latest".into(),
        );
        let commands = NixOSProvider
            .privileged_update_commands(&[item])
            .expect("flake mode should have update commands");
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1].program, "nixos-rebuild");
        assert_eq!(
            commands[1].args.last().map(String::as_str),
            Some("/etc/nixos#workstation;not-shell")
        );
    }
}
