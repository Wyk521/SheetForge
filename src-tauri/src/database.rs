//! Application boundary: saved configuration, system credentials and native events.
mod engine;
#[cfg(test)]
mod integration_tests;
mod types;
use crate::model::{MergeOptions, SourceTable};
use crate::pg_import::{
    config::{self as pg_config, AppConfig, ConnectionProfile},
    credentials,
    postgres::connection::{self, ConnectionInfo},
};
use anyhow::{anyhow, Result};
use std::sync::{atomic::AtomicBool, Arc};
pub use types::{DatabaseImportFinishedDto, DatabaseImportRequest, DatabaseProfilesDto};
fn load_profiles() -> Result<(std::path::PathBuf, AppConfig)> {
    let path = pg_config::default_config_path();
    let config = pg_config::load(&path).map_err(|error| anyhow!(error.to_string()))?;
    Ok((path, config))
}

pub fn get_profiles() -> Result<DatabaseProfilesDto> {
    let (path, config) = load_profiles()?;
    Ok(DatabaseProfilesDto {
        profiles: config.profiles,
        config_path: path.display().to_string(),
    })
}

pub fn save_profile(
    name: String,
    profile: ConnectionProfile,
    password: Option<String>,
    remember_password: bool,
) -> Result<Option<String>> {
    let name = name.trim();
    if name.is_empty() {
        return Err(anyhow!("连接名称不能为空"));
    }
    validate_profile(&profile)?;
    let (path, mut config) = load_profiles()?;
    let key = credential_key(name, &profile);
    let previous = config.profiles.insert(name.to_owned(), profile);
    pg_config::save(&path, &config).map_err(|error| anyhow!(error.to_string()))?;

    if let Some(old) = previous {
        let old_key = credential_key(name, &old);
        if old_key != key {
            let _ = credentials::delete(&old_key);
        }
    }
    let password = password.unwrap_or_default();
    let credential_warning = if remember_password && !password.is_empty() {
        credentials::store(&key, &password)
            .err()
            .map(|error| format!("连接已保存，但系统凭据保存失败：{error}"))
    } else if !remember_password {
        credentials::delete(&key)
            .err()
            .map(|error| format!("连接已保存，但旧的系统凭据未能删除：{error}"))
    } else {
        None
    };
    Ok(credential_warning)
}

pub fn delete_profile(name: String) -> Result<()> {
    let (path, mut config) = load_profiles()?;
    let Some(profile) = config.profiles.remove(&name) else {
        return Err(anyhow!("连接配置不存在：{name}"));
    };
    pg_config::save(&path, &config).map_err(|error| anyhow!(error.to_string()))?;
    let _ = credentials::delete(&credential_key(&name, &profile));
    Ok(())
}

pub async fn test_connection(
    profile_name: Option<String>,
    profile: ConnectionProfile,
    password: Option<String>,
) -> Result<ConnectionInfo> {
    validate_profile(&profile)?;
    let resolved = resolve_password(profile_name.as_deref(), &profile, password);
    let (_client, info) = connection::connect(&profile, resolved.as_deref())
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
    Ok(info)
}

/// Only the explicit, confirmed action in the saved connection editor calls this.
pub async fn set_wal_buffers(
    name: String,
    profile: ConnectionProfile,
    password: Option<String>,
) -> Result<String> {
    if name.is_empty() || load_profiles()?.1.profiles.get(&name) != Some(&profile) {
        return Err(anyhow!("连接已变更，请重新选择并确认要修改的服务器"));
    }
    validate_profile(&profile)?;
    let resolved = resolve_password(Some(&name), &profile, password);
    let (client, _) = connection::connect(&profile, resolved.as_deref())
        .await
        .map_err(|e| anyhow!(e.to_string()))?;
    let message = apply_wal_buffers(&client).await?;
    Ok(format!("{}:{} · {message}", profile.host, profile.port))
}

async fn apply_wal_buffers(client: &tokio_postgres::Client) -> Result<&'static str> {
    let current: i64 = client
        .query_one("SELECT pg_size_bytes(current_setting('wal_buffers'))", &[])
        .await?
        .get(0);
    if current >= 64 * 1024 * 1024 {
        return Ok("当前 WAL 缓冲区已达到或超过 64 MB，未修改配置。");
    }
    // ALTER SYSTEM cannot run inside an import transaction. Never reload or
    // restart the server from this client.
    if let Err(error) = client
        .batch_execute("ALTER SYSTEM SET wal_buffers = '64MB'")
        .await
    {
        if error.code() == Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE) {
            return Err(anyhow!(
                "权限不足，请联系管理员设置 wal_buffers，或使用有该参数 ALTER SYSTEM 权限的账号。"
            ));
        }
        if let Some(db) = error.as_db_error() {
            return Err(anyhow!("无法写入 WAL 缓冲区配置：{}", db.message()));
        }
        return Err(anyhow!("未能确认写入结果，请管理员核对服务器配置：{error}"));
    }
    Ok("已写入 64 MB 配置，请管理员安排重启 PostgreSQL 后生效。")
}

fn validate_profile(profile: &ConnectionProfile) -> Result<()> {
    if profile.host.trim().is_empty() {
        return Err(anyhow!("主机不能为空"));
    }
    if profile.database.trim().is_empty() {
        return Err(anyhow!("数据库不能为空"));
    }
    if profile.user.trim().is_empty() {
        return Err(anyhow!("用户名不能为空"));
    }
    if profile.port == 0 {
        return Err(anyhow!("端口必须大于 0"));
    }
    Ok(())
}

fn credential_key(name: &str, profile: &ConnectionProfile) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for value in [
        name,
        &profile.host,
        &profile.database,
        &profile.user,
        &profile.sslmode,
    ] {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    hash.update(profile.port.to_le_bytes());
    hex::encode(hash.finalize())
}

fn resolve_password(
    profile_name: Option<&str>,
    profile: &ConnectionProfile,
    explicit: Option<String>,
) -> Option<String> {
    explicit
        .filter(|password| !password.is_empty())
        .or_else(|| profile_name.and_then(|name| credentials::get(&credential_key(name, profile))))
}

pub(crate) async fn import_database_with_profile(
    tables: Vec<SourceTable>,
    options: MergeOptions,
    request: DatabaseImportRequest,
    profile: ConnectionProfile,
    cancel: Arc<AtomicBool>,
    emit: &(dyn Fn(u64, u64, String) + Send + Sync),
) -> Result<Option<DatabaseImportFinishedDto>> {
    validate_profile(&profile)?;

    let password = resolve_password(
        Some(&request.profile_name),
        &profile,
        request.password.clone(),
    );
    if request.remember_password {
        if let Some(password) = request
            .password
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            if let Err(error) =
                credentials::store(&credential_key(&request.profile_name, &profile), password)
            {
                crate::config::append_log(&format!("系统凭据保存失败：{error}"));
            }
        }
    }

    engine::import_database(tables, options, request, profile, password, cancel, emit).await
}

#[cfg(test)]
mod tests {
    use super::engine::{parse_if_exists, parse_persistence, CopyFormat};
    use super::*;
    use crate::pg_import::postgres::table::{IfExists, TablePersistence};

    #[test]
    fn credentials_follow_connection_identity() {
        let first = ConnectionProfile::default();
        let key = super::credential_key("A", &first);
        assert_ne!(key, super::credential_key("B", &first));
        for changed in [
            ConnectionProfile {
                host: "other.invalid".into(),
                ..first.clone()
            },
            ConnectionProfile {
                port: 4321,
                ..first.clone()
            },
            ConnectionProfile {
                database: "other".into(),
                ..first.clone()
            },
            ConnectionProfile {
                user: "other".into(),
                ..first.clone()
            },
            ConnectionProfile {
                sslmode: "disable".into(),
                ..first.clone()
            },
        ] {
            assert_ne!(key, super::credential_key("A", &changed));
        }
    }

    #[test]
    fn parses_database_import_options() {
        assert!(matches!(
            parse_if_exists("replace").unwrap(),
            IfExists::Replace
        ));
        assert!(matches!(
            parse_persistence("unlogged").unwrap(),
            TablePersistence::Unlogged
        ));
        assert_eq!(CopyFormat::parse("binary").unwrap().sql_name(), "binary");
    }

    #[test]
    fn rejects_incomplete_profiles() {
        let profile = ConnectionProfile {
            host: String::new(),
            ..ConnectionProfile::default()
        };
        assert!(validate_profile(&profile).is_err());
    }
}

#[cfg(test)]
mod performance_matrix;
