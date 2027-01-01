mod nixos;
mod rpm_ostree;

pub use nixos::{is_nixos_host, NixOSProvider};
pub use rpm_ostree::RpmOstreeProvider;
