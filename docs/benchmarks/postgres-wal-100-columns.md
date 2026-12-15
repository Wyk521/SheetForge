# 本地 PostgreSQL 导入与 WAL 缓冲区实测

2026-12-15，Apple M4、16 GiB、macOS arm64、PostgreSQL 17.11。SheetForge 使用 `96047a4` 对应的 Release 导入引擎。下列测试均在临时实例中运行，未修改业务库。每个工作簿有 10 万行、100 列，包含中文、长编号、空值、小数、日期、布尔值、引号、反斜杠和单元格内换行。计时从扫描开始，到提交结束。回查和哈希校验另计。

## 12 本不同工作簿，120 万行

沿用 LOGGED 表、单连接二进制 COPY、同一事务建表和写入、`wal_level=replica`、`fsync=on`、`synchronous_commit=on`、`wal_sync_method=open_datasync`、`shared_buffers=128MB`。打开 `track_wal_io_timing`，记录导入前后的 [pg_stat_wal](https://www.postgresql.org/docs/17/monitoring-stats.html#MONITORING-PG-STAT-WAL-VIEW) 差值。以下每组各实测一次，执行顺序为 64 MB、4 MB、16 MB、64 MB 加大检查点预算。

| wal_buffers | max_wal_size | 扫描秒数 | 导入秒数 | 全程秒数 | 缓冲写满次数 | WAL 写入次数 | WAL 写入累计秒数 |
|---|---|---:|---:|---:|---:|---:|---:|
| 4 MB | 1 GB | 2.794 | 28.540 | 31.333 | 207,127 | 207,370 | 19.571 |
| 16 MB | 1 GB | 2.870 | 10.049 | 12.919 | 0 | 292 | 1.206 |
| 64 MB | 1 GB | 2.628 | 11.420 | 14.048 | 0 | 291 | 2.173 |
| 64 MB | 8 GB | 2.585 | 10.525 | 13.110 | 0 | 295 | 1.151 |

各组 WAL 均约 22.05 亿字节。缓冲区写满次数降至 0 时，导入进程不用频繁腾出 WAL 缓冲空间，累计 WAL 写入耗时显著减少。该指标是整个实例的累计值，不能与客户端墙钟时间直接相加。增大 `max_wal_size` 后请求的检查点从 4 次降到 0，16 MB 与 64 MB 的单次差异不足以确定最优值。四组 120 万行按物理顺序二进制导出的 SHA-256 均为 `e68510e0999d211d31395c168088380cc59243f42fe848b5886631bc6bd24837`。

## 210 本工作簿，2,100 万行

复用一份 10 万行合成工作簿的 210 个副本，100 列，内容重复，不能代表 210 本高基数、独立共享字符串表。210 张表全部命中 ExcelReader，应用保留约 758 MiB 的扫描缓存。对照值来自[上一轮同机实测](excelreader-100-columns.md)。每轮各测一次，未在同一时间交替执行，倍率仅代表这组数据。

| 项目 | 上轮 4 MB | 本轮 64 MB |
|---|---:|---:|
| 扫描 | 31.437 秒 | 30.887 秒 |
| 导入至提交 | 624.725 秒 | 180.292 秒 |
| 全程 | 656.162 秒 | 211.179 秒 |
| 导入行/秒 | 33,615 | 116,478 |

只调整 WAL 缓冲区，保留 1 GB 检查点预算，另启用 WAL I/O 计时。本轮写入 38,565,216,414 字节 WAL，写满次数为 0，WAL 写入 5,140 次、累计 21.012 秒。共提交 21,000,000 行，COPY 发送 45,849,929,601 字节。按物理顺序二进制导出的 SHA-256 为 `908f184126d1af38583e148464778003df47d8af89338c15c7126ac1948ee298`，与此前两轮一致。

[复测脚本及参数](../../scripts/performance/README.md#本地-postgresql-的-wal-对照)使用项目实际导入入口，自动创建、启动和清理临时数据库。

## 开源工具对照

从同一个 120 万行导入结果中取前 30 万行，分别导出二进制、CSV 和 PostgreSQL 文本。下表仅计导入这批现成数据的时间，包含建表后的写入和提交，不含之前的 Excel 解析、文件转换和之后的回查。工具的协议、事务和输入格式不同。默认测试实例使用 4 MB WAL 缓冲区、1 GB 检查点预算，数据量为 30 万行 × 100 列。

| 方案 | 秒数 | 校验与适用条件 |
|---|---:|---|
| PG 二进制 COPY | 7.97、7.33 | 保序，单事务。两次使用相同设置 |
| PG CSV COPY | 9.69 | 保序，单事务 |
| PG 二进制 COPY，仅 64 MB WAL 缓冲区 | 2.45 | 保序，单事务，正常记录 WAL |
| PG 二进制 COPY，仅 8 GB 检查点预算 | 7.24 | 单独提高检查点预算作用有限 |
| pg_bulkload 3.1.23 BUFFERED | 8.86 | 原 CSV 通过，保序 |
| pg_bulkload 3.1.23 DIRECT | 2.23 | 原 CSV 通过，保序，绕过常规 WAL 恢复 |
| timescaledb-parallel-copy 0.14.1 单线程 | 2.65 | 用 PG 转义文本，保序，按批提交 |
| timescaledb-parallel-copy 0.14.1 四线程 | 2.04 | 用 PG 转义文本，排序后内容一致，原始行序不同 |

- [pg_bulkload 源码](https://github.com/ossc-db/pg_bulkload/tree/VERSION3_1_23) 在临时目录编译服务端库，通过 SQL 函数调用。DIRECT 需要超级用户和独立的崩溃恢复步骤，影响复制与按时间恢复，详见[官方限制](https://ossc-db.github.io/pg_bulkload/pg_bulkload.html)。不能当作普通桌面客户端的透明替代方案。
- [timescaledb-parallel-copy 源码](https://github.com/timescale/timescaledb-parallel-copy/tree/v0.14.1) 从源码编译。默认 CSV 输入在含多行字段的样本上报缺列，改用 PG 自带转义文本和 Tab 分隔后通过。可参考它的[批次调度](https://github.com/timescale/timescaledb-parallel-copy/blob/v0.14.1/pkg/csvcopy/scan.go)和[事务边界](https://github.com/timescale/timescaledb-parallel-copy/blob/v0.14.1/pkg/csvcopy/db.go)。当前合并要求保序，取消或失败时整批回滚，因此没有引入该依赖。
- 二进制 COPY 在 `wal_level=minimal`、`max_wal_senders=0` 下用时 2.81 秒。该模式需要调整实例的复制和恢复配置，只对特定建表或清空后加载路径生效，见 [PostgreSQL 批量加载说明](https://www.postgresql.org/docs/17/populate.html)。未用于全流程对照。

## 判断其他机器是否适合

在导入前后各查一次，比较增量。繁忙的共享实例会计入其他连接的活动，期间统计被重置时不能直接比较。

```sql
SELECT current_setting('wal_buffers') AS wal_buffers,
       current_setting('wal_sync_method') AS wal_sync_method,
       wal_buffers_full, wal_write, wal_bytes, stats_reset
FROM pg_stat_wal;
```

如果 `wal_buffers_full` 在导入时大量增加，可先在隔离环境比较 16 MB 和 64 MB。若增量接近零，继续扩大它的理由就很弱。[wal_buffers](https://www.postgresql.org/docs/17/runtime-config-wal.html#GUC-WAL-BUFFERS) 由服务器启动时设置，调整需要重启实例，影响所有连接。应用不会自动修改数据库参数。Windows、其他磁盘和其他版本的 PG 应在相应环境重新测量。
