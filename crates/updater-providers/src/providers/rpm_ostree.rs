use crate::cmd_exists;
use async_trait::async_trait;
use std::path::Path;
use tokio::process::Command;
use tokio::sync::mpsc;
use updater_core::{
    PrivilegedCommand, ProviderError, RiskLevel, UpdateItem, UpdateProgress, UpdateProvider,
};

pub struct RpmOstreeProvider;

fn available_version(output: &str) -> Option<String> {
    if !output.contains("AvailableUpdate:") {
        return None;
    }

    output
        .lines()
        .find_map(|line| line.trim().strip_prefix("Version:"))
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

#[async_trait]
impl UpdateProvider for RpmOstreeProvider {
    fn name(&self) -> &'static str {
        "rpm-ostree"
    }

    async fn is_available(&self) -> bool {
        Path::new("/run/ostree-booted").exists() && cmd_exists("rpm-ostree").await
    }

    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError> {
        let output = Command::new("rpm-ostree")
            .args(["upgrade", "--check", "--upgrade-unchanged-exit-77"])
            .output()
            .await
            .map_err(|error| ProviderError::CommandFailed(error.to_string()))?;

        if output.status.code() == Some(77) {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            let details = String::from_utf8_lossy(&output.stderr);
            return Err(ProviderError::CommandFailed(details.trim().to_string()));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let Some(version) = available_version(&stdout) else {
            return Ok(Vec::new());
        };

        Ok(vec![UpdateItem {
            id: "rpm-ostree:system".into(),
            name: "System deployment".into(),
            provider_name: self.name().into(),
            current_version: "Current deployment".into(),
            new_version: version,
            download_size_bytes: 0,
            risk: RiskLevel::RequiresReboot,
            is_currently_running: false,
            is_phased: false,
            selected: true,
        }])
    }

    fn privileged_update_commands(&self, items: &[UpdateItem]) -> Option<Vec<PrivilegedCommand>> {
        (items.iter().all(|item| item.provider_name == self.name()) && !items.is_empty())
            .then(|| vec![PrivilegedCommand::new("rpm-ostree", ["upgrade"])])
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
                "rpm-ostree güncellemeleri yönetici komut yürütücüsü üzerinden uygulanmalıdır."
                    .into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{available_version, RpmOstreeProvider};
    use updater_core::{RiskLevel, UpdateItem, UpdateProvider};

    fn update_item(provider_name: &str) -> UpdateItem {
        UpdateItem {
            id: "system".into(),
            name: "System deployment".into(),
            provider_name: provider_name.into(),
            current_version: "current".into(),
            new_version: "next".into(),
            download_size_bytes: 0,
            risk: RiskLevel::RequiresReboot,
            is_currently_running: false,
            is_phased: false,
            selected: true,
        }
    }

    #[test]
    fn parses_rpm_ostree_upgrade_availability() {
        let output = "AvailableUpdate:\n        Version: 41.2026.1\n         Commit: abc123\n";
        assert_eq!(available_version(output).as_deref(), Some("41.2026.1"));
        assert_eq!(available_version("No upgrade available."), None);
    }

    #[test]
    fn creates_upgrade_command_only_for_rpm_ostree_items() {
        let provider = RpmOstreeProvider;
        let item = update_item("rpm-ostree");
        let commands = provider
            .privileged_update_commands(&[item])
            .expect("rpm-ostree update should have a privileged command");
        assert_eq!(commands[0].program, "rpm-ostree");
        assert_eq!(commands[0].args, ["upgrade"]);
        assert!(provider
            .privileged_update_commands(&[update_item("DNF")])
            .is_none());
    }
}
