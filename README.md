# SheetForge · 表格合并

一个面向 Windows 的本地高性能桌面工具，用来批量整理、合并 Excel / CSV 数据，并把同一份处理结果导出为 XLSX 或高速导入 PostgreSQL。

自 `v0.8.0` 起，主分支采用纯 Rust + [CPUI](https://cpui.io) 原生界面（CPU 软件渲染、无 WebView / Node.js 运行时开销，单文件绿色便携、低延迟、启动即用）；表格内容始终仅在本机处理，不依赖 Python，不上传数据。

## 下载 Windows 成品

从 [Releases](https://github.com/Wyk521/SheetForge/releases/latest) 直接下载（非 zip 压缩包）：

- `SheetForge.exe`：单文件便携版，双击直接运行，无需安装。
- `SHA256SUMS.txt`：可执行文件的 SHA-256 校验值。

应用启动时会在后台静默检查更新镜像（也可在「关于 → 检查更新」手动触发），发现新版本后支持在应用内流式下载、校验 SHA-256 并自动替换重启；若新版本启动失败会自动回滚旧版本。

## 核心功能

### 1. 数据源管理（`01 数据源`）
- 支持递归扫描文件夹、一次选择多个文件，以及从资源管理器直接拖放文件或文件夹；支持快捷打开最近使用过的文件夹与方案。
- 原生系统文件/文件夹选择对话框，支持直接粘贴或输入目录路径。
- 读取 `.xlsx`、`.xlsm`、`.xls`、`.xlsb`、`.ods`、`.csv`、`.tsv`，一个工作簿中的每个非空 Sheet 均可独立勾选。
- 自动检测前 20 行并推荐表头行；每张表支持行内直接调整「表头开始行」与多行表头「占用行数（1–3 行）」，并支持一键将首张表的表头设置统一应用到整簿。
- 数据源按工作簿分组，支持搜索、折叠与批量勾选/取消匹配项。

### 2. 合并规则与字段整理（`02 合并规则`）
- 两种合并方式直接切换：
  - **修正表头**：全宽单表直出，每行直接提供 **保留/排除滑动开关**（支持全部保留、部分启用、已排除状态一眼区分与快速筛选）、行内目标字段改名、输出顺序 `↑/↓` 调序、字段清洗下拉（去空格 / 转大写 / 转小写）与一键恢复默认。
  - **列名交集**：仅保留所有已选表共同拥有的列，并支持调整输出列顺序。
- **展开单表细调与拆出改名**：点击行首箭头或「来源张数」按钮即可原地展开该字段对应的每张来源表，支持单列独立开关、单列单独改名、勾选多张表「拆出并改名」以及一键预览源表。
- **同表重名冲突一键互换**：当某张表的两列内容写反（例如 `A`、`B` 两列内容相反）需要直接改名对调时，系统自动识别同表冲突并弹窗提供 **「直接互换目标名」**（单表或批量）与 **「改为新名称并排除原列」**，无需手动借助临时列名中转。
- 支持一键「全部保留」（自动跳过同表冲突列）、「全部排除」与「重置顺序」。
- 支持附加「来源文件」「来源工作表」追溯列、按指定字段包含/排除行筛选、整行精确去重（大表超过内存预算时自动切换本机临时索引，任务结束或取消后自动清理）。
- 支持保存和打开 JSON 合并方案（与既有版本方案格式兼容）。

### 3. 预览、检查与输出（`03 输出预览` + 常驻底栏）
- **低延迟 2D 虚拟化预览网格**：源表预览（前 30 行缓存，可手动刷新）与合并结果样本预览（每表前 5 行）均采用自绘二维虚拟化画布，宽表仅渲染可见行列，静止零重绘；支持冻结 `#` 行号列与顶部表头、拖拽横纵滚动条、`Shift + 滚轮` 横向滚动、方向键导航与选中单元格全文查看 / `Ctrl+C` 一键复制。
- **合并前检查报告**：展示字段差异、疑似错拼、空表头、缺失筛选字段与输出规模限制，支持导出文本报告。
- **双目标常驻底栏**：随时切换输出到 **Excel 文件** 或 **PostgreSQL**：
  - **Excel 文件**：恒定内存流式写入，超过 `1,048,576` 行自动拆分为 `合并结果_002`、`合并结果_003` 等 Sheet（均保留表头）；完成后支持一键「打开结果」和「在文件夹中显示」（Windows 资源管理器直接高亮定位文件）。
  - **PostgreSQL**：内置 `pg-table-importer` 核心，支持多连接管理、系统凭据管理器保存密码、SSL、中文/超长字段名映射、`abort / append / truncate / replace` 策略、二进制/文本 COPY、事务回滚、`COPY FREEZE`、持久表/UNLOGGED 表与快速模式。密码绝不写入配置文件或合并方案。
- **常用快捷键**：`Ctrl+O` 添加文件、`Ctrl+S` 保存方案、`Ctrl+L` 打开方案、`Ctrl+C` 在预览表格中复制当前单元格。

## 使用流程

1. **导入表格**：点击「选择文件夹」「选择多个文件」或直接把文件拖入窗口；在列表中勾选要合并的工作表，如有标题行可直接在行内修改表头开始行。
2. **调整规则**（可选）：切换到「02 合并规则」，用开关控制字段保留/排除，直接在框里统一改名或展开按单表改名（撞名可直接互换），按需开启去重、筛选与来源列。
3. **预览与导出**：切换到「03 输出预览」核对样本和检查报告，或直接在底部选择 Excel 路径 / PostgreSQL 目标，点击 **「开始合并」**。

### 可选的 PostgreSQL 设置

在「数据库连接」中选择已保存的连接，点击「设置 WAL 缓冲区为 64 MB」，核对主机和端口后确认。该操作通过 [ALTER SYSTEM](https://www.postgresql.org/docs/17/sql-altersystem.html) 写入所选实例的服务器配置，影响该实例上的所有数据库。需要超级用户或具备该参数的相应权限。当前值达到或超过 64 MB 时会跳过写入。由管理员安排重启 PostgreSQL 后生效，应用不会重启服务。详细数据见[百列工作簿导入实测](docs/benchmarks/postgres-wal-100-columns.md)。

## 合并规则细节

- 自动匹配会去除表头首尾空格，并忽略英文大小写。
- 空表头自动命名为 `未命名列1`；同表重复表头自动追加 `_2`、`_3`。
- 手动模式中，若同一张表有多个启用列指向同一目标列，会拦截提示并提供互换或排除选项；底层读取若遇到同目标列，取该行第一个非空值。
- Excel 公式读取工作簿中保存的计算结果，不复制原公式；输出只包含单元格值，不复制样式、图片、图表、批注或宏。
- CSV 自动识别逗号、Tab、分号、竖线分隔符，兼容引号多行字段、UTF-8 与常见 GBK 中文文件；大文件采用采样估算行数，避免合并前重复扫描。

## 从源码构建与测试

默认使用稳定版 [Rust](https://rustup.rs/) 和 CPUI。要构建包含 [ExcelReader 7.5.4](https://github.com/GabrielMarquezMatte/ExcelReader/tree/169179fc306f18b1f1fece09734022d4eeb1d73b) 的 Windows x64 便携版，构建机还需 .NET 11 SDK、Python 3、curl 和 Visual Studio C++ 桌面开发工具。首次构建会下载并校验固定版本的源码，通过 NativeAOT 生成本机库并嵌入可执行文件。用户端无需安装 .NET 或 Python。

第一次使用时，程序将内置库和许可声明释放到用户缓存目录下的 `SheetForge/<库哈希>/`，校验后加载。若本机禁止加载，仍可使用 Calamine 和 rust_xlsxwriter。仅用 Rust 开发可将下面的 `required` 改为 `off`。未设置时优先复用已构建的库，构建条件不足时会提示并使用 Rust 版本。

```powershell
cd src-tauri
$env:SHEETFORGE_EXCELREADER = "required"

# 运行格式化、静态检查与全部测试（含离屏 UI 测试与自动更新回滚测试）
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# 构建 Windows 便携版（产物位于 target\release\SheetForge.exe）
cargo build --locked --release
```

- 真实 PostgreSQL 17 集成测试与性能测试说明见 [测试说明](tests/README.md)。
- **自动化 CI 与发版**：
  - [ci.yml](.github/workflows/ci.yml)：代码推送到 `main` 或提 PR 时自动运行格式化、Clippy、全量测试与 PostgreSQL 集成测试（仅修改 `*.md`、`docs/` 等文档不会触发构建）。
  - [release.yml](.github/workflows/release.yml)：推送版本标签（如 `git tag v0.8.0 && git push origin v0.8.0`）或在 GitHub **Actions → Release → Run workflow** 手动触发时，才执行完整打包、生成 `SHA256SUMS.txt` 与构建来源证明，并将 `SheetForge.exe` 直接发布到 GitHub Releases。
- 如需兼容旧版 Tauri + Vue 界面，仍可通过 `--no-default-features --features legacy-ui` 构建。

## 项目结构

```text
src-tauri/
  build.rs / build_icon.rs   Windows 图标资源编译与嵌入（兼容 MSVC / MinGW）
  excelreader/              ExcelReader 本机适配库、构建脚本及第三方声明
  src/
    excelreader.rs           本机库加载、逐行读写与错误处理
    main.rs                  应用入口（默认启动 CPUI 原生界面）
    native_ui/
      mod.rs                 主壳层、三步顶栏、常驻输出底栏、自动更新弹窗与快捷键
      sources.rs             01 数据源：工作簿分组、表头行内编辑、源表预览
      mapping.rs             02 合并规则：开关字段表、展开单表调整、冲突互换弹窗
      output.rs              03 输出预览：合并样本、检查报告、PostgreSQL 配置与导出
      grid.rs                基于 cpui custom_area 的低延迟 2D 虚拟化表格画布
      workspace.rs           字段分组、改名冲突检测、目标互换与批量保留核心逻辑
      jobs.rs                后台工作线程、原生文件对话框（rfd）与进度通信
      tests.rs               原生界面与导出流水线测试
    scan.rs / scan/          文件发现、CSV/XLSX/ODS/HTML 解析、表头推荐
    model.rs                 合并选项、字段映射与输出计划模型
    inspect.rs               源数据/合并预览与合并前检查
    merge.rs / merge/        统一行流、清洗、筛选、精确去重与恒定内存 XLSX 写出
    database.rs / database/  PostgreSQL 连接管理与导入引擎
    pg_import/               PostgreSQL COPY 协议与系统凭据核心
    updater.rs               便携版自动更新：镜像清单校验、下载、热替换与失败回滚
    config.rs                本地配置、JSON 方案读写与日志记录
deploy/nb/                   更新镜像同步脚本、systemd 定时器与 Nginx 配置
src/                         遗留 Vue 3 前端（仅在 legacy-ui 特性下使用）
```

## 隐私与安全

- 所有表格读取、清洗、合并与预览都在本机完成，文件内容绝不上传。
- 数据库模式仅连接用户明确配置的 PostgreSQL 服务器；密码仅在用户勾选保存时写入系统凭据管理器（Windows Credential Manager）。
- 联网行为仅限于连接更新镜像检查/下载签名校验后的新版程序（校验固定前缀地址、文件大小与 SHA-256）。
- 设置与日志保存在 `%APPDATA%\表格合并`，可在「关于 → 查看日志」中直接打开。
- 发布工作流支持构建来源证明（GitHub Build Provenance Attestation），并预留了 Authenticode 代码签名步骤（配置 `WINDOWS_CERTIFICATE_BASE64` 与 `WINDOWS_CERTIFICATE_PASSWORD` 后自动签名）。

## License

MIT
