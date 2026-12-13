//! Per-user OCR files. Models and ONNX Runtime live under the local app-data
//! directory (`%LOCALAPPDATA%\Argos` on Windows), not the install folder, so an
//! update or reinstall does not delete them.

use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = "Argos";
pub const OCR_DIR_NAME: &str = "ocr";
pub const RUNTIME_DIR_NAME: &str = "onnxruntime";

pub fn ocr_dir_from_local_data_dir(local_data: &Path) -> PathBuf {
    local_data.join(APP_DIR_NAME).join(OCR_DIR_NAME)
}

/// `%LOCALAPPDATA%\Argos\ocr` on Windows. This is not the roaming profile and
/// not the directory that contains the installed executable.
pub fn default_ocr_dir() -> Result<PathBuf, String> {
    let root = dirs::data_local_dir().ok_or_else(|| {
        "利用者ごとの保存先（ローカルアプリデータ）が見つかりません。高精度OCRのファイルは置きません。"
            .to_string()
    })?;
    Ok(ocr_dir_from_local_data_dir(&root))
}

pub fn runtime_dir(ocr_dir: &Path) -> PathBuf {
    ocr_dir.join(RUNTIME_DIR_NAME)
}

pub fn runtime_dll_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    }
}

pub fn runtime_dll_path(ocr_dir: &Path) -> PathBuf {
    runtime_dir(ocr_dir).join(runtime_dll_name())
}

pub fn shared_provider_dll_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime_providers_shared.dll"
    } else {
        "libonnxruntime_providers_shared.so"
    }
}

pub fn model_dir(ocr_dir: &Path, tier: &str) -> PathBuf {
    ocr_dir.join(format!("ppocr-{tier}"))
}

/// True when `path` is inside `install_dir`. Used to keep downloads out of the
/// install tree.
pub fn is_inside(path: &Path, ancestor: &Path) -> bool {
    let path = normalize_for_compare(path);
    let ancestor = normalize_for_compare(ancestor);
    if ancestor.as_os_str().is_empty() {
        return false;
    }
    path.starts_with(&ancestor)
}

fn normalize_for_compare(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .unwrap_or(text);
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    if cfg!(windows) {
        PathBuf::from(text.to_ascii_lowercase())
    } else {
        PathBuf::from(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_storage_is_under_local_app_data_not_the_install_folder() {
        let local = PathBuf::from("Users").join("local");
        let install = PathBuf::from("Program Files").join("Argos");
        let dir = ocr_dir_from_local_data_dir(&local);
        assert_eq!(dir, local.join("Argos").join("ocr"));
        assert!(dir.starts_with(&local));
        assert!(!is_inside(&dir, &install));
        assert!(!is_inside(&dir, &install.join("Argos")));
        let dll = runtime_dll_path(&dir);
        assert!(dll.starts_with(&dir));
        assert!(dll.ends_with(runtime_dll_name()));
        assert!(!is_inside(&dll, &install));
    }

    #[test]
    fn windows_runtime_name_is_the_dll_not_a_path_next_to_system32() {
        let local = PathBuf::from(r"C:\Users\user\AppData\Local");
        let dir = ocr_dir_from_local_data_dir(&local);
        let dll = runtime_dll_path(&dir);
        let rendered = dll.to_string_lossy().replace('/', "\\");
        assert!(rendered.contains(r"AppData\Local\Argos\ocr\onnxruntime"));
        assert!(!rendered.to_ascii_lowercase().contains(r"\windows\system32"));
        assert!(!rendered.to_ascii_lowercase().contains(r"\program files"));
    }
}
