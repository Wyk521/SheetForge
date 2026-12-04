# 表格合并

## CPUI 原生界面分支

`codex/cpui-ui` 分支提供 Rust + CPUI 桌面界面，复用现有表格处理、Excel 导出和 PostgreSQL 导入引擎。数据源、合并规则、预览与输出各有独立页面，JSON 合并方案与既有版本兼容。

在 Windows 或 macOS 上运行 CPUI 版：

```sh
cargo run --manifest-path src-tauri/Cargo.toml --locked --no-default-features --features cpui-ui
```

在 [Build SheetForge CPUI](https://github.com/Wyk521/SheetForge/actions/workflows/build-cpui.yml?query=branch%3Acodex%2Fcpui-ui) 的对应分支构建中下载 Windows x64 便携版和 SHA-256 校验值。CPUI 版在「关于 SheetForge」中提供构建入口，使用分支构建包手动更新。

以下为稳定版的功能和构建说明。

一个面向 Windows 的本地桌面工具，用来批量整理、合并 Excel / CSV 数据，并把同一份处理结果导出为 XLSX 或高速导入 PostgreSQL。界面使用 Vue 3 + Tauri，数据处理与数据库 COPY 使用 Rust；不依赖 Python，表格内容不会上传。

## 下载 Windows 成品

从 [Releases](https://github.com/Wyk521/SheetForge/releases/latest) 下载：

- `SheetForge.exe`：绿色单文件版，直接运行，不需要安装。
- `SHA256SUMS.txt`：程序的 SHA-256 校验值。

## 已实现功能

- 递归扫描文件夹，也支持一次选择多个文件。
- 读取 `.xlsx`、`.xlsm`、`.xls`、`.xlsb`、`.ods`、`.csv`、`.tsv`。
- 一个工作簿中的每个非空 Sheet 都可单独勾选。
- 自动检查前 20 行并推荐表头；每张表可设置表头开始行，多行表头还可设置占用行数（1–3 行），修改后自动刷新字段与预览。
- 两种处理方式，依次为：
  - **修正表头**：为写错或含义相同的列填写统一目标列名；同名字段可展开查看来源，按来源单独改名，或勾选多个来源「拆出并改名」。拆分后各组独立编辑，也可改回同一目标名重新归并；支持搜索、多表筛选和输出顺序调整。
  - **列名交集**：只保留每张已选表都存在的列。
- 支持字段去空格、大小写转换、条件筛选、整行去重、输出列排序；大量字段按页展示，搜索覆盖全部字段。
- 大表去重超过内存预算后自动使用本机临时索引，保持精确去重，任务结束或取消后清理。
- 支持在数据源列表或字段映射中直接弹窗预览源表；首次在后台按需读取，重复打开复用前 30 行缓存，可手动刷新；宽表只渲染可见行列。也支持查看合并结果，以及字段差异、疑似错拼、空表头、输出规模等合并前检查。
- 支持保存和打开 JSON 合并方案；数据源按工作簿分组、可搜索和折叠。
- 支持从资源管理器拖放文件（取决于系统提供的拖放数据格式）。
- 可追加“来源文件”和“来源工作表”两列，方便追溯。
- 超过 XLSX 的 1,048,576 行限制时，自动创建 `合并结果_002`、`合并结果_003` 等 Sheet；每个 Sheet 都保留表头。
- CSV 通过多行一致性识别逗号、Tab、分号、竖线分隔，兼容引号字段、UTF-8 与常见 GBK 中文文件；大型 CSV 用采样估算行数，避免合并前重复完整扫描。
- 合并在后台执行，界面实时显示进度并可取消。
- 输出区域可在两种目标间直接切换：
  - **Excel 文件**：保持原有恒定内存 XLSX 写出与超限自动拆 Sheet。
  - **PostgreSQL**：把完成表头修正或列名交集、清洗、去重后的同一行流导入数据库。
- PostgreSQL 功能复用 `pg-table-importer` 的连接与导入核心：连接配置增删改选、系统凭据管理器、SSL、中文/超长字段名映射、`abort/append/truncate/replace`、二进制/文本 COPY、事务回滚、`COPY FREEZE`、持久表/UNLOGGED 表和快速提交。
- 数据库密码绝不写入 TOML 或合并方案；勾选记住密码时只保存到 Windows Credential Manager，并与 `pg-table-importer` CLI 共用连接配置。
- XLSX 写出使用恒定内存模式；同一工作簿的多个 Sheet 会复用一次打开，文件扫描最多 4 路并行。
- 设置保存在 `%APPDATA%\表格合并`，错误和合并记录可在“关于 → 查看日志”打开。
- “关于”中可主动检查 GitHub 新版本；除此之外软件不会联网，表格内容始终仅在本机处理。

## 直接构建 Windows 版本

在 Windows 10/11 上安装 [Rust](https://rustup.rs/) 后，右键用 PowerShell 运行：

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\build-windows.ps1
```

构建完成后：

- 可执行文件：`target\release\SheetForge.exe`
- 可直接分发的程序：`dist\SheetForge.exe`

也可以把项目推到 GitHub，打开 **Actions → Build Windows**，运行后下载构建产物。

## 使用方法

1. 选择一个文件夹或多个表格文件。选择文件夹时会递归扫描全部子目录。
2. 在数据表列表中取消不需要的 Sheet；若表头不在第一行，调整“开始行”；只有跨多行的复合表头才需要调整“占用行数”。
3. 在“合并规则”选择修正表头或列名交集，并按需要设置筛选、去重、清洗和输出顺序。
4. 在数据源列表或字段映射中随时预览源表；在“输出预览”按来源表查看前 5 行样本和检查报告。
5. 在底部选择输出到“Excel 文件”或“PostgreSQL”。数据库模式先配置连接、schema、目标表和表存在策略；点击开始后软件会再次执行阻断性检查，对清空/重建表再次确认。

## 合并规则细节

- 自动匹配会去除表头首尾空格，并忽略英文大小写。
- 空表头会命名为 `未命名列1`；重复表头会自动添加 `_2`、`_3`。
- 手动模式中，如果同一张表有多个源列映射到同一目标列，会取该行第一个非空值。
- Excel 公式读取的是工作簿中保存的计算结果，不会把原公式复制到输出文件。
- 输出只包含单元格值，不复制原文件的样式、图片、图表、批注或宏。

## 项目结构

```text
src/
  views/              数据源、合并规则、预览与检查
  components/         底部目标切换、数据库设置、标题栏等组件
  native.ts          类型化 Tauri 命令与事件契约
  stores/merge.ts     保持页面接口的 Pinia 组装入口
  stores/merge/       更新、数据库、数据源、映射、预览、方案、任务协调
src-tauri/src/
  scan.rs / scan/     兼容入口；发现、格式、CSV、工作簿、标记表格、表头、后台任务
  model.rs            合并、清洗和字段映射模型
  inspect.rs          源数据/结果预览和检查报告
  merge.rs / merge/   统一行流；行映射与清洗、XLSX 适配器、后台事件
  database.rs         配置、凭据和事件的应用边界
  database/engine.rs  独立 PostgreSQL 导入核心，接收连接、取消标志和进度回调
  pg_import/          已融合的连接/凭据/目标表/字段映射/COPY 核心
  commands.rs         Tauri 命令入口与后台任务状态
```

## 开发与测试

使用 Node.js 22 和稳定版 Rust。运行 `npm ci`、`npm test`、`npm run build`；Rust 检查、真实 PostgreSQL 17 测试和性能复测方法见 [测试说明](tests/README.md)。Windows 发布依赖 Linux 数据库集成作业通过，PR 也执行前端、Rust 和原生更新测试。

## 隐私与兼容性

所有表格处理都在本机完成，文件内容不会上传。数据库模式只连接用户明确配置的 PostgreSQL 地址；除此之外，只有用户主动点击“检查更新”时程序才会请求 GitHub Releases API。每个发布文件都带 SHA-256 校验值和 GitHub 构建来源证明；工作流也预留了 Authenticode 证书签名步骤，配置 `WINDOWS_CERTIFICATE_BASE64` 与 `WINDOWS_CERTIFICATE_PASSWORD` 后会自动签名。

## License

MIT
