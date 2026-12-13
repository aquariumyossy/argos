//! Load ONNX Runtime by absolute path and check which build actually loaded.
//!
//! Newer Windows 11 images ship `onnxruntime.dll` 1.17.1 in `System32`. A
//! name-only `LoadLibrary` can bind that copy instead of the DLL Argos
//! downloaded. This module loads the absolute path, reads the version from
//! that module, and refuses a mismatch instead of running on the wrong DLL.
//!
//! Verify on a Windows PC with:
//! `cargo run --example ocr-runtime-check -- <absolute path to onnxruntime.dll>`

use std::ffi::CStr;
use std::path::{Path, PathBuf};

/// ONNX Runtime build Argos downloads. `ort` 2.0.0-rc.15 talks to API 1.31.
pub const EXPECTED_ORT_VERSION: &str = "1.31.0";
pub const EXPECTED_ORT_PREFIX: &str = "1.31.";

/// Version string Windows 11 puts in `C:\Windows\System32\onnxruntime.dll`.
pub const SYSTEM32_ORT_VERSION_PREFIX: &str = "1.17.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeReport {
    pub version: String,
    pub loaded_path: PathBuf,
}

/// Decide whether the module that actually loaded is the one we asked for.
pub fn assess_runtime(
    requested: &Path,
    loaded: &Path,
    version: &str,
) -> Result<RuntimeReport, String> {
    if !requested.is_absolute() {
        return Err(
            "ONNX Runtime は絶対パスで読み込みます。相対パスでは System32 の DLL を掴むことがあるため、高精度OCRは使いません。"
                .into(),
        );
    }
    let version = version.trim();
    if version.is_empty() {
        return Err(
            "ONNX Runtime のバージョン文字列を読めませんでした。高精度OCRは使いません。".into(),
        );
    }
    if !same_library_path(requested, loaded) {
        return Err(format!(
            "ダウンロードした ONNX Runtime ではなく、別のファイルが読み込まれました。読み込まれた場所: {}（バージョン {version}）。Windows の System32 にある古い onnxruntime.dll（1.17.1 など）は使いません。高精度OCRは使いません。",
            loaded.display()
        ));
    }
    if !version.starts_with(EXPECTED_ORT_PREFIX) {
        let why = if version.starts_with(SYSTEM32_ORT_VERSION_PREFIX) {
            "Windows の System32 に入っている古い onnxruntime.dll と同じ版です。"
        } else {
            "ダウンロードした 1.31 系ではありません。"
        };
        return Err(format!(
            "ONNX Runtime のバージョンが一致しません。必要なのは {EXPECTED_ORT_VERSION} 系ですが、読み込まれたのは {version}（{}）です。{why}この状態では高精度OCRは使いません。",
            loaded.display()
        ));
    }
    Ok(RuntimeReport {
        version: version.to_string(),
        loaded_path: loaded.to_path_buf(),
    })
}

/// Load `path` and report the version exported by that module.
pub fn check_runtime(path: &Path) -> Result<RuntimeReport, String> {
    let loaded = load_version(path)?;
    assess_runtime(path, &loaded.0, &loaded.1)
}

/// Skip LoadLibrary when the DLL's path, size, and mtime are unchanged.
pub fn check_runtime_cached(path: &Path) -> Result<RuntimeReport, String> {
    check_runtime_cached_inner(path, false)
}

pub fn check_runtime_fresh(path: &Path) -> Result<RuntimeReport, String> {
    check_runtime_cached_inner(path, true)
}

fn check_runtime_cached_inner(path: &Path, force: bool) -> Result<RuntimeReport, String> {
    let meta = std::fs::metadata(path).ok();
    let key = meta.as_ref().map(|meta| {
        (
            path.to_path_buf(),
            meta.len(),
            meta.modified().ok(),
        )
    });
    if !force {
        if let Some(key) = &key {
            if let Some(hit) = runtime_cache().lock().as_ref() {
                if hit.key == *key {
                    return hit.report.clone();
                }
            }
        }
    }
    let report = check_runtime(path);
    if let Some(key) = key {
        *runtime_cache().lock() = Some(RuntimeCache { key, report: report.clone() });
    }
    report
}

struct RuntimeCache {
    key: (PathBuf, u64, Option<std::time::SystemTime>),
    report: Result<RuntimeReport, String>,
}

fn runtime_cache() -> &'static parking_lot::Mutex<Option<RuntimeCache>> {
    static CACHE: parking_lot::Mutex<Option<RuntimeCache>> = parking_lot::Mutex::new(None);
    &CACHE
}

fn same_library_path(requested: &Path, loaded: &Path) -> bool {
    let requested = canonical_or_raw(requested);
    let loaded = canonical_or_raw(loaded);
    if requested == loaded {
        return true;
    }
    norm_key(&requested) == norm_key(&loaded)
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn norm_key(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_string();
    }
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

#[repr(C)]
struct OrtApiBase {
    _get_api: unsafe extern "C" fn(u32) -> *const std::ffi::c_void,
    get_version_string: unsafe extern "C" fn() -> *const std::ffi::c_char,
}

fn version_from_base(base: *const OrtApiBase) -> Result<String, String> {
    if base.is_null() {
        return Err("ONNX Runtime の OrtGetApiBase が空でした。この DLL は使いません。".into());
    }
    let text = unsafe {
        let ptr = ((*base).get_version_string)();
        if ptr.is_null() {
            return Err(
                "ONNX Runtime のバージョン文字列が空でした。高精度OCRは使いません。".into(),
            );
        }
        CStr::from_ptr(ptr)
            .to_str()
            .map_err(|_| {
                "ONNX Runtime のバージョン文字列を読めませんでした。高精度OCRは使いません。"
                    .to_string()
            })?
            .to_string()
    };
    Ok(text)
}

#[cfg(windows)]
fn load_version(path: &Path) -> Result<(PathBuf, String), String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    if !path.is_absolute() {
        return Err(
            "ONNX Runtime は絶対パスで読み込みます。相対パスでは System32 の DLL を掴むことがあるため、高精度OCRは使いません。"
                .into(),
        );
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(wide.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    }
    .map_err(|err| {
        format!(
            "ONNX Runtime を読み込めませんでした（{err}）。パス: {}。System32 の DLL には切り替えません。",
            path.display()
        )
    })?;
    let loaded_path = unsafe {
        let mut buf = vec![0u16; 32_768];
        let n = GetModuleFileNameW(Some(module), &mut buf);
        if n == 0 || n as usize >= buf.len() {
            let _ = FreeLibrary(module);
            return Err(
                "読み込んだ ONNX Runtime のファイルパスを確認できませんでした。高精度OCRは使いません。"
                    .into(),
            );
        }
        PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]))
    };
    let version = unsafe {
        let proc = GetProcAddress(module, PCSTR(b"OrtGetApiBase\0".as_ptr()));
        let Some(proc) = proc else {
            let _ = FreeLibrary(module);
            return Err(format!(
                "読み込んだファイルに OrtGetApiBase がありません（{}）。ONNX Runtime ではないため使いません。",
                loaded_path.display()
            ));
        };
        let get_base: unsafe extern "C" fn() -> *const OrtApiBase = std::mem::transmute(proc);
        let result = version_from_base(get_base());
        let _ = FreeLibrary(module);
        result?
    };
    Ok((loaded_path, version))
}

#[cfg(not(windows))]
fn load_version(path: &Path) -> Result<(PathBuf, String), String> {
    if !path.is_absolute() {
        return Err("ONNX Runtime は絶対パスで読み込みます。相対パスは使いません。".into());
    }
    let lib = unsafe { libloading::Library::new(path) }.map_err(|err| {
        format!(
            "ONNX Runtime を読み込めませんでした（{err}）。パス: {}",
            path.display()
        )
    })?;
    let version = unsafe {
        let sym: libloading::Symbol<unsafe extern "C" fn() -> *const OrtApiBase> = lib
            .get(b"OrtGetApiBase")
            .map_err(|_| {
                format!(
                    "読み込んだファイルに OrtGetApiBase がありません（{}）。ONNX Runtime ではないため使いません。",
                    path.display()
                )
            })?;
        version_from_base(sym())?
    };
    let loaded = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    drop(lib);
    Ok((loaded, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abs(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"C:\ocr-test\{name}"))
        } else {
            PathBuf::from(format!("/tmp/ocr-test/{name}"))
        }
    }

    #[test]
    fn system32_version_and_path_are_rejected() {
        let requested = abs("onnxruntime.dll");
        let system32 = if cfg!(windows) {
            PathBuf::from(r"C:\Windows\System32\onnxruntime.dll")
        } else {
            PathBuf::from("/usr/lib/system32/onnxruntime.dll")
        };
        let err = assess_runtime(&requested, &system32, "1.17.1").unwrap_err();
        assert!(err.contains("1.17.1"), "{err}");
        assert!(
            err.contains("System32") || err.contains("別のファイル"),
            "{err}"
        );
        assert!(err.contains("高精度OCRは使いません"), "{err}");
    }

    #[test]
    fn matching_131_is_accepted_and_a_substituted_117_is_not() {
        let path = abs("onnxruntime.dll");
        let ok = assess_runtime(&path, &path, "1.31.0").unwrap();
        assert_eq!(ok.version, "1.31.0");
        let patch = assess_runtime(&path, &path, "1.31.1").unwrap();
        assert_eq!(patch.version, "1.31.1");
        let wrong = assess_runtime(&path, &path, "1.17.1").unwrap_err();
        assert!(wrong.contains("1.17.1"), "{wrong}");
        assert!(wrong.contains("1.31"), "{wrong}");
        assert!(wrong.contains("高精度OCRは使いません"), "{wrong}");
        let relative = assess_runtime(Path::new("onnxruntime.dll"), &path, "1.31.0").unwrap_err();
        assert!(relative.contains("絶対パス"), "{relative}");
        let empty = assess_runtime(&path, &path, "  ").unwrap_err();
        assert!(empty.contains("バージョン"), "{empty}");
    }

    #[test]
    fn loaded_library_reports_its_own_version_string() {
        let dir = std::env::temp_dir().join(format!("argos-ort-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dll = match std::process::Command::new("rustc")
            .arg("--version")
            .status()
        {
            Ok(status) if status.success() => compile_probe(&dir, "1.17.1"),
            _ => {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        let err = check_runtime(&dll).unwrap_err();
        assert!(
            err.contains("1.17.1"),
            "version must come from the loaded library, got: {err}"
        );
        assert!(err.contains("高精度OCRは使いません"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn compile_probe(dir: &Path, version: &str) -> PathBuf {
        let src = dir.join("probe.rs");
        let code = format!(
            r#"
#[repr(C)]
pub struct OrtApiBase {{
    get_api: unsafe extern "C" fn(u32) -> *const (),
    get_version_string: unsafe extern "C" fn() -> *const i8,
}}
unsafe extern "C" fn get_api(_: u32) -> *const () {{
    std::ptr::null()
}}
unsafe extern "C" fn version() -> *const i8 {{
    static V: &[u8] = b"{version}\0";
    V.as_ptr() as *const i8
}}
static API: OrtApiBase = OrtApiBase {{
    get_api,
    get_version_string: version,
}};
#[no_mangle]
pub unsafe extern "C" fn OrtGetApiBase() -> *const OrtApiBase {{
    &API
}}
"#
        );
        std::fs::write(&src, &code).unwrap();
        let file_name = if cfg!(windows) {
            "probe.dll"
        } else {
            "libprobe.so"
        };
        let out = dir.join(file_name);
        let status = std::process::Command::new("rustc")
            .args([
                "--edition",
                "2021",
                "--crate-type",
                "cdylib",
                "-C",
                "rpath=yes",
            ])
            .arg("-o")
            .arg(&out)
            .arg(&src)
            .status()
            .expect("rustc");
        assert!(status.success(), "rustc probe failed");
        assert!(out.is_absolute(), "{}", out.display());
        out
    }
}
