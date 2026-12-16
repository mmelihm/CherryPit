use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskLevel {
    Normal,
    RequiresReboot,
    CriticalFirmware,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateItem {
    pub id: String,
    pub name: String,
    pub provider_name: String,
    pub current_version: String,
    pub new_version: String,
    pub download_size_bytes: u64,
    pub risk: RiskLevel,
    pub is_currently_running: bool,
    pub is_phased: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSourceOption {
    pub provider_name: String,
    pub pkg_name: String,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDetailMetadata {
    pub full_description: String,
    pub license: String,
    pub homepage: String,
    pub is_verified: bool,
    pub screenshot_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSearchResult {
    pub provider_name: String,
    pub pkg_name: String,
    pub title: String,
    pub summary: String,
    pub description: String,
    pub developer: String,
    pub version: String,
    pub installed: bool,
    pub is_verified: bool,
    pub icon_path: Option<String>,
    pub icon_url: Option<String>,
    pub alternatives: Vec<AppSourceOption>,
}

#[derive(Debug, Clone)]
pub enum UpdateProgress {
    Log(String),
    Stage(String),
}

#[derive(Error, Debug)]
pub enum ProviderError {
    #[error("Komut çalıştırılamadı: {0}")]
    CommandFailed(String),
    #[error("Çıktı ayrıştırılamadı: {0}")]
    ParseError(String),
    #[error("Sağlayıcı bu sistemde mevcut değil")]
    NotAvailable,
}

#[async_trait]
pub trait UpdateProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn is_available(&self) -> bool;
    async fn check_updates(&self) -> Result<Vec<UpdateItem>, ProviderError>;
    fn privileged_update_cmd(&self, _items: &[UpdateItem]) -> Option<String> {
        None
    }
    async fn apply_updates(
        &self,
        items: &[UpdateItem],
        progress_tx: mpsc::Sender<UpdateProgress>,
    ) -> Result<(), ProviderError>;

    async fn get_changelog(&self, _item: &UpdateItem) -> Result<String, ProviderError> {
        Err(ProviderError::CommandFailed(
            "Bu kaynak için değişiklik günlüğü desteklenmiyor.".into(),
        ))
    }

    async fn repair(&self) -> Result<String, ProviderError> {
        Ok("Bu kaynak için ek onarım gerekmiyor.".into())
    }
}
