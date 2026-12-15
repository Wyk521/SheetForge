# 批量性能与正确性验证

在仓库根目录运行。需要 Python 3.12+、Rust、cargo-audit 和 `/usr/bin/time`。带 `--postgres` 时需要 Docker，脚本会创建仅绑定本机随机端口的临时 PostgreSQL 17 实例并在结束后删除。

```sh
python3 scripts/validate.py --postgres --performance --large --output /tmp/sheetforge-validation
```

只检查双版本构建、扫描、预览、合并、两种压缩级别与内容校验时可运行小样本。

```sh
python3 scripts/performance_matrix.py /tmp/sheetforge-smoke --smoke
python3 scripts/performance_report.py /tmp/sheetforge-smoke
```

默认基线为 `v0.8.2`。脚本从 Git 归档提取该版本自带的测量入口，并与当前工作区按各自的锁文件构建 Release 测试程序。早于测量模块的 v0.7.13 使用 v0.7.14 的兼容入口。测量统一关闭 ExcelReader，使用 Rust 写入器，避免比较不支持同一压缩选项的后端。两版运行同一批样本，每个普通阶段三次。记录源码、工具链、构建选项和可执行文件哈希，读回校验内容和 XML。测量结果见 `matrix.json`、`summary.csv` 与 `report.md`。

矩阵包括千行、万行、百万行，16/64/256/512 列，GBK、共享字符串、偏移标题与 8 Sheet、100 个异名字段来源、复杂数值边界；`--large` 追加千万行一次正确性/压力验证，不从这一次测量作性能结论。复杂值含长编号、极大/极小数、精度边界、布尔、毫秒日期、多行与转义、空值和重复行。普通测试不会生成大文件。

预览 `_warm` 表示同一进程已完成扫描，计时不含扫描准备，RSS 包含准备；这符合导入后手动点预览的流程。`cached` 另测已读样本再次请求。文件系统缓存不强制清空，不能等同冷盘或 Windows 完整桌面时间。报告允许在源指纹和输入不变时继续未完成的阶段；修改源码后必须换输出目录。`--rerun-cases 名称...` 只重测指定场景，`--rerun-stages 场景:环节...` 可只补测受干扰的环节，保留同一批生成文件。

压缩实验只在测试入口中启用。报告从各场景三次测量的中位数计算时间和文件体积变化。无可比样本时不会给出收益结论。

## 本地 PostgreSQL 的 WAL 对照

使用 Python 3.12+、Rust 和本机 PostgreSQL 17 的 `initdb`、`pg_ctl`、`psql`，在普通用户下从仓库根目录运行。请将临时目录放在要测的磁盘上。脚本编译 Release 测试程序，生成百列 XLSX，创建仅监听回环地址、随机端口和随机 SCRAM 密码的临时实例。它不接受现有数据库地址。每组重启临时实例，保留同步提交和正常 WAL，导入后检查行数、比较二进制导出哈希。输出每轮一行 JSON，含扫描和写入耗时、WAL 写满次数及写入时间。结束后删除临时实例及样本。

```sh
# 12 个不同工作簿，每本 10 万行，第二轮反向执行
python3 scripts/performance/pg_wal.py --buffers-mb 4 16 64 --runs 2

# 210 个文件名复用一份工作簿，建议临时盘至少预留 60 GiB
python3 scripts/performance/pg_wal.py --repeat-source --files 210 --buffers-mb 4 64
```

`native_sheets` 表示实际使用 ExcelReader 扫描的表数。可按[构建说明](../../README.md#从源码构建与测试)在运行前设置 `SHEETFORGE_EXCELREADER=required`。单一配置只输出哈希，需与基准自行对照。参考[本地 PG 对照及开源工具实测](../../docs/benchmarks/postgres-wal-100-columns.md)。
