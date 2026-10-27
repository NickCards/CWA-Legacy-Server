use std::path::Path;

use serde::Deserialize;

use crate::ConfigError;

#[derive(Debug, Clone, Deserialize)]
pub struct PersistenceConfig {
    pub base_url: String,

    pub token: String,
}

impl PersistenceConfig {
    pub fn load(config_dir: &Path) -> Result<Self, ConfigError> {
        let path = config_dir.join("persistence.yaml");
        let text = std::fs::read_to_string(&path)?;
        let root: serde_yaml::Value = serde_yaml::from_str(&text)?;
        let api = root.get("api").ok_or_else(|| {
            ConfigError::ParseError("missing 'api' section in persistence.yaml".to_string())
        })?;
        let mut cfg: PersistenceConfig = serde_yaml::from_value(api.clone())?;
        cfg.apply_env_overrides();
        Ok(cfg)
    }

    fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("CWA_API_BASE_URL") {
            if !v.trim().is_empty() {
                crate::info!("Persistence endpoint configured from environment");
                self.base_url = v;
            }
        }
        if let Ok(v) = std::env::var("CWA_API_TOKEN") {
            if !v.is_empty() {
                self.token = v;
            }
        }
    }
}
