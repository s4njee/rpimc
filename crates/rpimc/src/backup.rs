use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use rpimc_library::Library;
use tempfile::{NamedTempFile, tempdir};

use crate::config::{Config, default_path};

#[derive(Subcommand)]
pub enum Command {
    /// Export a consistent snapshot. rpimc can keep running.
    Export { archive: PathBuf },
    /// Replace the active library and settings. Stop rpimc first.
    Import { archive: PathBuf },
}

pub fn lock_library(db: &Path) -> Result<File> {
    let path = db.with_extension("rpimc-lock");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    lock.try_lock()
        .with_context(|| format!("{} is in use; stop the other rpimc instance", db.display()))?;
    Ok(lock)
}

pub fn run(config: &Config, config_path: Option<&Path>, command: &Command) -> Result<()> {
    let config_path = config_path
        .map(Path::to_path_buf)
        .or_else(default_path)
        .context("could not find config.toml path")?;
    let db = config.library.db_path();
    match command {
        Command::Export { archive } => export(archive, &config_path, &db),
        Command::Import { archive } => {
            let _lock = lock_library(&db)?;
            import(archive, &config_path, config)
        }
    }
}

fn export(archive: &Path, config: &Path, db: &Path) -> Result<()> {
    let dir = tempdir()?;
    let snapshot = dir.path().join("library.db");
    Library::backup_database(db, &snapshot)?;
    let settings = match std::fs::read(config) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let mut output = NamedTempFile::new_in(directory(archive))?;
    let mut tar = tar::Builder::new(GzEncoder::new(output.as_file_mut(), Compression::default()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(settings.len() as u64);
    header.set_cksum();
    tar.append_data(&mut header, "config.toml", &settings[..])?;
    tar.append_path_with_name(&snapshot, "library.db")?;
    tar.into_inner()?.finish()?;
    output.as_file().sync_all()?;
    output
        .persist_noclobber(archive)
        .with_context(|| format!("creating {}", archive.display()))?;
    println!("Exported {}", archive.display());
    Ok(())
}

fn import(archive: &Path, config_path: &Path, current: &Config) -> Result<()> {
    let dir = tempdir()?;
    let snapshot = dir.path().join("library.db");
    let mut settings = None;
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        ensure!(
            entry.header().entry_type().is_file(),
            "unexpected archive entry"
        );
        match entry.path()?.to_str() {
            Some("config.toml") if settings.is_none() => {
                ensure!(entry.size() <= 1_048_576, "settings file exceeds 1 MiB");
                let mut text = String::new();
                entry.read_to_string(&mut text)?;
                settings = Some(text);
            }
            Some("library.db") if !snapshot.exists() => {
                let mut db = File::create(&snapshot)?;
                io::copy(&mut entry, &mut db)?;
            }
            _ => anyhow::bail!("unexpected or repeated archive entry"),
        }
    }
    let mut settings: toml::Table = toml::from_str(&settings.context("archive has no settings")?)?;
    Library::validate_backup(&snapshot).context("archive has no usable library database")?;
    let library = settings
        .entry("library")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .context("library settings are invalid")?;
    // Restore into the destination's storage paths, including on another host.
    let db = current.library.db_path();
    library.insert("db".into(), path_value(&db)?);
    library.insert(
        "art_cache".into(),
        path_value(&current.library.art_cache_dir())?,
    );
    let text = toml::to_string_pretty(&settings)?;
    let _: Config = toml::from_str(&text)?;
    std::fs::create_dir_all(directory(config_path))?;
    let mut temp_config = NamedTempFile::new_in(directory(config_path))?;
    temp_config.write_all(text.as_bytes())?;
    temp_config.as_file().sync_all()?;

    let previous = dir.path().join("previous.db");
    if db.exists() {
        Library::backup_database(&db, &previous)?;
    }
    Library::restore_database(&db, &snapshot)?;
    if let Err(error) = temp_config.persist(config_path) {
        if previous.exists() {
            Library::restore_database(&db, &previous)
                .context("restoring the previous database after settings could not be saved")?;
        } else {
            std::fs::remove_file(&db)?;
        }
        return Err(error).context("replacing settings");
    }
    println!("Imported library and settings");
    Ok(())
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn path_value(path: &Path) -> Result<toml::Value> {
    Ok(toml::Value::String(
        path.to_str().context("storage path must be UTF-8")?.into(),
    ))
}
