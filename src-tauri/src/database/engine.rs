//! PostgreSQL adapter for the shared processed row stream; no application state or credentials.
mod producer;
use super::types::{DatabaseImportFinishedDto, DatabaseImportRequest};
use crate::model::{build_output_plan, MergeOptions, SourceTable};
use crate::pg_import::{
    config::ConnectionProfile,
    postgres::{
        connection,
        table::{current_persistence, prepare_table, IfExists, TablePersistence, TargetTable},
    },
    schema::identifier::{map_identifiers, quote_identifier},
};
use anyhow::{anyhow, Result};
use bytes::Bytes;
use futures_util::SinkExt;
use std::time::Duration;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
const POSTGRES_MAX_COLUMNS: usize = 1_600;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyFormat {
    Binary,
    Text,
}

impl CopyFormat {
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "binary" | "二进制" => Ok(Self::Binary),
            "text" | "文本" => Ok(Self::Text),
            other => Err(anyhow!("不支持的 COPY 格式：{other}")),
        }
    }

    pub(super) fn sql_name(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Text => "text",
        }
    }

    pub(super) fn display_name(self) -> &'static str {
        match self {
            Self::Binary => "PostgreSQL 二进制",
            Self::Text => "PostgreSQL 文本",
        }
    }
}

struct CopyBatch {
    payload: Bytes,
    /// 发送该批次后累计编码的行数。
    rows: u64,
}

struct CopyProducerResult {
    merged_rows: Option<u64>,
    bytes: u64,
    batches: u64,
}

pub(super) fn parse_if_exists(value: &str) -> Result<IfExists> {
    match value.trim().to_ascii_lowercase().as_str() {
        "abort" => Ok(IfExists::Abort),
        "append" => Ok(IfExists::Append),
        "truncate" => Ok(IfExists::Truncate),
        "replace" => Ok(IfExists::Replace),
        other => Err(anyhow!("不支持的目标表策略：{other}")),
    }
}

pub(super) fn parse_persistence(value: &str) -> Result<TablePersistence> {
    match value.trim().to_ascii_lowercase().as_str() {
        "logged" | "持久化" => Ok(TablePersistence::Logged),
        "unlogged" | "极速非持久" => Ok(TablePersistence::Unlogged),
        other => Err(anyhow!("不支持的数据表持久性：{other}")),
    }
}

struct QueryGuard<'a> {
    token: tokio_postgres::CancelToken,
    profile: &'a ConnectionProfile,
    cancel: &'a AtomicBool,
}
impl QueryGuard<'_> {
    async fn wait<F: std::future::Future>(&self, operation: F) -> Option<F::Output> {
        let mut operation = std::pin::pin!(operation);
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    connection::cancel(&self.token, self.profile),
                )
                .await;
                return None;
            }
            if let Ok(result) =
                tokio::time::timeout(Duration::from_millis(100), &mut operation).await
            {
                return Some(result);
            }
        }
    }
}

pub(super) async fn import_database(
    tables: Vec<SourceTable>,
    options: MergeOptions,
    request: DatabaseImportRequest,
    profile: ConnectionProfile,
    password: Option<String>,
    cancel: Arc<AtomicBool>,
    emit: &(dyn Fn(u64, u64, String) + Send + Sync),
) -> Result<Option<DatabaseImportFinishedDto>> {
    let started = Instant::now();
    let plan = build_output_plan(&tables, &options);
    if plan.headers.is_empty() {
        return Err(anyhow!("合并后没有可导入的列，请检查合并方式或字段映射"));
    }
    if plan.headers.len() > POSTGRES_MAX_COLUMNS {
        return Err(anyhow!(
            "输出列数为 {}，超过 PostgreSQL 单表最多 1,600 列的限制",
            plan.headers.len()
        ));
    }

    let revisions = tables
        .iter()
        .filter(|t| t.enabled)
        .map(|t| {
            crate::scan::check_version(t)?;
            Ok::<_, anyhow::Error>((t.path.clone(), t.scanned_version.clone()))
        })
        .collect::<Result<std::collections::HashMap<_, _>>>()?;
    let copy_format = CopyFormat::parse(&request.copy_format)?;
    let table_persistence = parse_persistence(&request.table_persistence)?;
    let target = TargetTable {
        schema: request.schema.trim().to_owned(),
        table: request.table.trim().to_owned(),
        if_exists: parse_if_exists(&request.if_exists)?,
    };
    target
        .validate()
        .map_err(|error| anyhow!(error.to_string()))?;

    let (mut client, connection_info) = connection::connect(&profile, password.as_deref())
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    let identifiers = map_identifiers(&plan.headers);
    let guard = QueryGuard {
        token: client.cancel_token(),
        profile: &profile,
        cancel: &cancel,
    };
    let transaction = client.transaction().await?;
    transaction
        .batch_execute("SET LOCAL lock_timeout = '30s'")
        .await?;
    if request.fast_mode {
        transaction
            .execute("SET LOCAL synchronous_commit = off", &[])
            .await?;
    }
    let Some(prepared) = guard
        .wait(prepare_table(
            &transaction,
            &target,
            &identifiers,
            table_persistence,
        ))
        .await
    else {
        return Ok(None);
    };
    let copy_freeze = prepared.map_err(|error| anyhow!(error.to_string()))?;
    let Some(persistence) = guard.wait(current_persistence(&transaction, &target)).await else {
        return Ok(None);
    };
    let actual_persistence = persistence.map_err(|error| anyhow!(error.to_string()))?;

    let columns = identifiers
        .iter()
        .map(|column| quote_identifier(&column.database))
        .collect::<Vec<_>>()
        .join(", ");
    let freeze = if copy_freeze { ", FREEZE true" } else { "" };
    let sql = format!(
        "COPY {} ({columns}) FROM STDIN WITH (FORMAT {}{freeze})",
        target.quoted(),
        copy_format.sql_name()
    );
    let Some(copy) = guard.wait(transaction.copy_in(&sql)).await else {
        return Ok(None);
    };
    let mut sink = Box::pin(copy?);
    let estimated_rows = tables
        .iter()
        .filter(|table| table.enabled)
        .map(|table| table.estimated_rows)
        .sum::<u64>();

    let (batch_sender, mut batch_receiver) = tokio::sync::mpsc::channel(4);
    let producer_cancel = cancel.clone();
    let producer = tokio::task::spawn_blocking(move || {
        let encoder = producer::Encoder {
            options: &options,
            plan: &plan,
            format: copy_format,
            empty_as_null: request.empty_as_null,
            cancel: &producer_cancel,
        };
        encoder.produce(&tables, batch_sender)
    });

    let mut rows = 0_u64;
    let mut last_progress = None::<Instant>;
    while let Some(batch) = batch_receiver.recv().await {
        if cancel.load(Ordering::Relaxed) {
            drop(batch_receiver);
            let _ = producer.await;
            return Ok(None);
        }
        rows = batch.rows;
        let Some(sent) = guard.wait(sink.as_mut().send(batch.payload)).await else {
            drop(batch_receiver);
            let _ = producer.await;
            return Ok(None);
        };
        if let Err(error) = sent {
            drop(batch_receiver);
            let _ = producer.await;
            return Err(error.into());
        }

        if rows > 0 && last_progress.is_none_or(|at| at.elapsed().as_millis() >= 100) {
            last_progress = Some(Instant::now());
            emit(rows, estimated_rows, "正在导入 PostgreSQL".to_owned());
        }
    }

    // 生产线程因取消而提前结束时通道会直接关闭，循环内的取消检查不会执行；
    // 这里统一按取消处理，事务随 client 释放而回滚。
    if cancel.load(Ordering::Relaxed) {
        let _ = producer.await;
        return Ok(None);
    }
    let produced = producer
        .await
        .map_err(|error| anyhow!("表格处理线程异常：{error}"))??;
    let Some(produced_rows) = produced.merged_rows else {
        return Ok(None);
    };
    if produced_rows != rows {
        return Err(anyhow!(
            "行流计数不一致：处理端 {produced_rows} 行，数据库端 {rows} 行"
        ));
    }
    let Some(finished) = guard.wait(sink.as_mut().finish()).await else {
        return Ok(None);
    };
    let server_rows = finished?;
    if server_rows != rows {
        return Err(anyhow!(
            "PostgreSQL COPY 确认行数异常：客户端发送 {rows} 行，服务器确认 {server_rows} 行"
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        transaction.rollback().await?;
        return Ok(None);
    }
    if rows == 0 && matches!(target.if_exists, IfExists::Truncate | IfExists::Replace) {
        transaction.rollback().await?;
        return Err(anyhow!("没有可导入的数据行，已回滚清空或重建操作"));
    }
    for (path, expected) in revisions {
        if Some(crate::scan::version(&path)?) != expected {
            return Err(anyhow!("{} 在导入期间已变化，已中止提交", path.display()));
        }
    }
    transaction.commit().await?;

    emit(rows, rows, "PostgreSQL 已提交事务".to_owned());
    Ok(Some(DatabaseImportFinishedDto {
        rows,
        bytes: produced.bytes,
        batches: produced.batches,
        server: profile.host,
        database: connection_info.database,
        target: format!("{}.{}", target.schema, target.table),
        elapsed_ms: started.elapsed().as_millis(),
        copy_format: copy_format.display_name().to_owned(),
        table_persistence: actual_persistence.chinese_name().to_owned(),
        copy_freeze,
    }))
}
