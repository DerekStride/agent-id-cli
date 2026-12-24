use crate::cli::Backend;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::{env, fs, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: Option<Backend>,
    #[serde(default)]
    sqlite: Sqlite,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sqlite {
    path: Option<PathBuf>,
}

pub(crate) fn directory() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|p| p.join("agent-id"))
}

// Clap has already resolved flags over environment variables.
pub fn resolve(
    backend: Option<Backend>,
    path: Option<PathBuf>,
) -> Result<(Backend, Option<PathBuf>)> {
    let mut config = Config::default();
    if let Some(dir) = directory() {
        let file = dir.join("config.toml");
        match fs::read_to_string(&file) {
            Ok(text) => {
                config =
                    toml::from_str(&text).with_context(|| format!("parse {}", file.display()))?;
                if let Some(p) = config.sqlite.path.as_mut() {
                    anyhow::ensure!(
                        !p.as_os_str().is_empty(),
                        "empty sqlite.path in {}",
                        file.display()
                    );
                    *p = dir.join(&*p);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
        }
    }
    Ok((
        backend.or(config.backend).unwrap_or_default(),
        path.or(config.sqlite.path),
    ))
}
