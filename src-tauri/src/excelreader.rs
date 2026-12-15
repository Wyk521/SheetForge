//! Small ABI shared with excelreader/Bridge.cs. The native runtime stays loaded
//! for the process lifetime. No file, cursor or output handle is shared.
use anyhow::{anyhow, bail, ensure, Context, Result};
use calamine::{DataRef, ExcelDateTime, ExcelDateTimeType};
use std::{ffi::c_void, path::Path, sync::OnceLock};

#[repr(C)]
struct Cell {
    column: i32,
    kind: i32,
    number: f64,
    text: *const u8,
    length: i32,
}

type Open = unsafe extern "C" fn(*const u8, i32) -> isize;
type Receive = unsafe extern "C" fn(*mut c_void, i32, i32, *const Cell, i32) -> i32;
struct Api {
    _library: libloading::Library,
    open: Open,
    create: Open,
    sheet: unsafe extern "C" fn(isize, i32, *mut u8, i32) -> i32,
    read: unsafe extern "C" fn(isize, i32, *mut c_void, Receive) -> i32,
    emit: unsafe extern "C" fn(isize, i32, *const Cell, i32) -> i32,
    close: unsafe extern "C" fn(isize) -> i32,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| load().ok()).as_ref()
}

#[cfg(not(bundled_excelreader))]
fn load() -> Result<Api> {
    bail!("未包含 ExcelReader")
}

#[cfg(bundled_excelreader)]
fn load() -> Result<Api> {
    use sha2::{Digest, Sha256};
    use std::{fs, io::Write};
    const LIB: &[u8] = include_bytes!(concat!(env!("EXCELREADER_DIR"), "/runtime.bin"));
    const NOTICE: &[u8] = include_bytes!(concat!(env!("EXCELREADER_DIR"), "/NOTICE.txt"));
    let base = directories::BaseDirs::new().context("无法定位本地缓存目录")?;
    let dir = base
        .cache_dir()
        .join("SheetForge")
        .join(format!("{:x}", Sha256::digest(LIB)));
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("SheetForgeExcel{}", std::env::consts::DLL_SUFFIX));
    for (target, bytes) in [(dir.join("NOTICE.txt"), NOTICE), (path.clone(), LIB)] {
        if !target.exists() {
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(bytes)?;
            // Another process may have installed the same version concurrently.
            if let Err(err) = file.persist_noclobber(&target) {
                if !target.exists() {
                    return Err(err.error.into());
                }
            }
        }
    }
    ensure!(
        path.is_absolute()
            && fs::symlink_metadata(&path)?.is_file()
            && fs::metadata(&path)?.len() == LIB.len() as u64
            && fs::read(&path)? == LIB,
        "ExcelReader 文件校验失败"
    );
    // SAFETY: only load our embedded, byte-verified library via an absolute
    // path. Function signatures mirror Bridge.cs. The Api owns the library.
    unsafe {
        #[cfg(windows)]
        let lib = libloading::Library::from(libloading::os::windows::Library::load_with_flags(
            &path,
            libloading::os::windows::LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?);
        #[cfg(not(windows))]
        let lib = libloading::Library::new(&path)?;
        Ok(Api {
            open: *lib.get(b"sf_open")?,
            create: *lib.get(b"sf_create")?,
            sheet: *lib.get(b"sf_sheet")?,
            read: *lib.get(b"sf_read")?,
            emit: *lib.get(b"sf_emit")?,
            close: *lib.get(b"sf_close")?,
            _library: lib,
        })
    }
}

struct Handle {
    api: &'static Api,
    id: isize,
}
impl Handle {
    fn open(path: &Path, create: bool) -> Option<Self> {
        let api = api()?;
        let path = path.to_str()?;
        let open = if create { api.create } else { api.open };
        // SAFETY: the path bytes remain valid until the synchronous open returns.
        let id = unsafe { open(path.as_ptr(), path.len().try_into().ok()?) };
        (id != 0).then_some(Self { api, id })
    }
    fn close(&mut self) -> Result<()> {
        if self.id != 0 {
            // SAFETY: this handle has one owner, and is closed exactly once.
            let status = unsafe { (self.api.close)(std::mem::take(&mut self.id)) };
            ensure!(status == 0, "ExcelReader 关闭文件失败");
        }
        Ok(())
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(crate) struct Book {
    handle: Handle,
    pub names: Vec<String>,
}
pub(crate) struct Row<'a> {
    cells: &'a [Cell],
    epoch: bool,
}
impl Row<'_> {
    pub fn each(&self, mut f: impl FnMut(u32, DataRef<'_>) -> Result<()>) -> Result<()> {
        let mut prev = -1;
        for c in self.cells {
            ensure!(
                c.column > prev && c.column < 16384 && c.length >= 0,
                "无效的列位置或单元格长度"
            );
            prev = c.column;
            let text = || -> Result<&str> {
                if c.length == 0 {
                    return Ok("");
                }
                ensure!(!c.text.is_null(), "单元格缺少文本");
                // SAFETY: Read pins the validated backing span for this callback.
                let bytes = unsafe { std::slice::from_raw_parts(c.text, c.length as usize) };
                Ok(std::str::from_utf8(bytes)?)
            };
            let value = match c.kind {
                0 => continue,
                1 => DataRef::SharedString(text()?),
                2 | 3 => {
                    let n = if c.number.is_nan() {
                        text()?.parse::<f64>()?
                    } else {
                        c.number
                    };
                    ensure!(n.is_finite(), "数值不在可表示范围内");
                    if c.kind == 3 {
                        DataRef::DateTime(ExcelDateTime::new(
                            n,
                            ExcelDateTimeType::DateTime,
                            self.epoch,
                        ))
                    } else {
                        DataRef::Float(n)
                    }
                }
                4 => DataRef::Bool(match text()? {
                    "1" | "true" | "TRUE" => true,
                    "0" | "false" | "FALSE" => false,
                    _ => bail!("无效布尔值"),
                }),
                _ => bail!("使用兼容读取器解析特殊单元格"),
            };
            f(c.column as u32, value)?;
        }
        Ok(())
    }
}

impl Book {
    pub fn open(path: &Path) -> Option<Self> {
        let handle = Handle::open(path, false)?;
        let mut names = Vec::new();
        let mut bytes = [0u8; 512];
        loop {
            // SAFETY: sf_sheet writes at most the provided buffer size.
            let n = unsafe {
                (handle.api.sheet)(
                    handle.id,
                    names.len().try_into().ok()?,
                    bytes.as_mut_ptr(),
                    bytes.len() as i32,
                )
            };
            if n == 0 {
                break;
            }
            names.push(
                std::str::from_utf8(bytes.get(..usize::try_from(n).ok()?)?)
                    .ok()?
                    .to_owned(),
            );
        }
        if names.is_empty() {
            return None;
        }
        Some(Self { handle, names })
    }

    pub fn read<F>(&mut self, name: &str, visit: F) -> Result<()>
    where
        F: FnMut(u32, Row<'_>) -> Result<()>,
    {
        struct State<F> {
            visit: F,
            last: i32,
            error: Option<anyhow::Error>,
        }
        unsafe extern "C" fn receive<F: FnMut(u32, Row<'_>) -> Result<()>>(
            ctx: *mut c_void,
            index: i32,
            epoch: i32,
            ptr: *const Cell,
            count: i32,
        ) -> i32 {
            // SAFETY: sf_read invokes the callback synchronously on the calling
            // thread. Neither the state nor a borrowed cell can escape this call.
            let state = unsafe { &mut *ctx.cast::<State<F>>() };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ensure!(
                    index > state.last
                        && index < 1_048_576
                        && (1..=16384).contains(&count)
                        && !ptr.is_null(),
                    "无效的工作表行"
                );
                state.last = index;
                let cells = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
                (state.visit)(
                    index as u32,
                    Row {
                        cells,
                        epoch: epoch != 0,
                    },
                )
            }))
            .unwrap_or_else(|_| Err(anyhow!("工作表行处理异常")));
            state.error = result.err();
            i32::from(state.error.is_some())
        }
        let i = self
            .names
            .iter()
            .position(|x| x == name)
            .context("找不到工作表")?;
        let mut state = State {
            visit,
            last: -1,
            error: None,
        };
        // SAFETY: the callback and state have the same monomorphized type F.
        let status = unsafe {
            (self.handle.api.read)(
                self.handle.id,
                i as i32,
                (&mut state as *mut State<F>).cast(),
                receive::<F>,
            )
        };
        if let Some(e) = state.error {
            return Err(e);
        }
        ensure!(status == 0, "ExcelReader 读取工作表失败");
        Ok(())
    }
}

pub(crate) enum Value<'a> {
    Empty,
    Text(&'a str),
    Number(f64),
    Bool(bool),
    Date(f64, usize),
    Header(&'a str, f64),
}
pub(crate) struct Writer {
    handle: Handle,
    path: tempfile::TempPath,
}
impl Writer {
    pub fn create(output: &Path) -> Option<Self> {
        let dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let path = tempfile::NamedTempFile::new_in(dir).ok()?.into_temp_path();
        let handle = Handle::open(&path, true)?;
        Some(Self { handle, path })
    }
    pub fn emit<'a>(
        &mut self,
        new_sheet: usize,
        values: impl Iterator<Item = Result<Value<'a>>>,
    ) -> Result<()> {
        let cells = values
            .map(|v| {
                let (kind, number, text) = match v? {
                    Value::Empty => (0, 0.0, ""),
                    Value::Text(t) => (1, 0.0, t),
                    Value::Header(t, width) => (1, width, t),
                    Value::Number(n) => (2, n, ""),
                    Value::Bool(b) => (4, u8::from(b) as f64, ""),
                    Value::Date(n, style) => (10 + style as i32, n, ""),
                };
                Ok(Cell {
                    column: 0,
                    kind,
                    number,
                    text: text.as_ptr(),
                    length: text.len() as i32,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // SAFETY: all text is borrowed from the caller, the native row writer
        // consumes it before returning and keeps no pointers.
        let rc = unsafe {
            (self.handle.api.emit)(
                self.handle.id,
                new_sheet as i32,
                cells.as_ptr(),
                cells.len() as i32,
            )
        };
        ensure!(
            rc == 0,
            "ExcelReader 写入行失败，请检查磁盘空间或单元格内容"
        );
        Ok(())
    }
    pub fn save(mut self, output: &Path) -> Result<()> {
        self.handle.close()?;
        self.path
            .persist(output)
            .with_context(|| format!("无法保存 {}，请确认文件未被 Excel 占用", output.display()))?;
        Ok(())
    }
}
