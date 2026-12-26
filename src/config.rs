use std::{env, path::PathBuf};

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub cards_dir: PathBuf,
    pub port: u16,
    pub host: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let defaults = Self::default();
        let cards_dir = env::var("CARDS_DIR").map_or(defaults.cards_dir, PathBuf::from);

        if cards_dir.as_os_str().is_empty() || cards_dir.to_string_lossy().trim().is_empty() {
            return Err(Error::Internal("CARDS_DIR cannot be empty".to_string()));
        }

        let port: u16 = match env::var("PORT") {
            Ok(s) => s
                .parse()
                .map_err(|_| Error::Internal("PORT is not a valid u16 port number".to_string()))?,
            Err(env::VarError::NotPresent) => defaults.port,
            Err(e) => return Err(Error::Internal(format!("failed to read PORT env ({e})"))),
        };
        if port == 0 {
            return Err(Error::Internal("PORT must be between 1 and 65535".to_string()));
        }

        let host = env::var("HOST").unwrap_or(defaults.host);
        if host.trim().is_empty() {
            return Err(Error::Internal("HOST cannot be empty".to_string()));
        }

        tracing::info!(
            "config loaded\n      host: [{}]\n      port: [{}]\n      card: [{}]",
            host,
            port,
            cards_dir.display()
        );

        Ok(Self { cards_dir, port, host })
    }
}

impl Default for Config {
    fn default() -> Self {
        Self { cards_dir: PathBuf::from("assets"), port: 8888, host: "127.0.0.1".to_string() }
    }
}
