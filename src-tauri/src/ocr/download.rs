//! Download PP-OCRv6 (Apache-2.0) and ONNX Runtime into the per-user folder.
//! Tiny is intentionally absent: that recognition dictionary cannot read Japanese.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::storage::{model_dir, runtime_dir, runtime_dll_path, shared_provider_dll_name};

pub const ORT_VERSION: &str = "1.31.0";
const ORT_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-win-x64-1.31.0.zip";
const ORT_SHA256: &str = "3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195";
const ORT_ZIP_BYTES: u64 = 82_887_349;
const ORT_DLL_SHA256: &str = "0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c";
const ORT_SHARED_SHA256: &str = "e45d471ea2a842b268c51291b96d53568b0dae10807f43d1fb7dc0eb84e83723";

#[cfg(test)]
const SMALL_REV: &str = "28fe5895c24fd108c19eb3e8479f4ab385fbfc62";
#[cfg(test)]
const SMALL_REC_REV: &str = "b8f84f0b80c529de40b4fbb3544b84fa7233a513";
#[cfg(test)]
const MEDIUM_REV: &str = "61323801669c338b7891481ec7bac61ce31b576a";
#[cfg(test)]
const MEDIUM_REC_REV: &str = "50c7eacafc52fa7bcf4194e8cd08e46f8558504b";

const SMALL_DET_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/28fe5895c24fd108c19eb3e8479f4ab385fbfc62/inference.onnx";
const SMALL_DET_SHA256: &str = "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e";
const SMALL_REC_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.onnx";
const SMALL_REC_SHA256: &str = "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634";
const SMALL_YML_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.yml";
const SMALL_YML_SHA256: &str = "ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1";
/// Parsed `dict.txt` for both small and medium. A file from before the
/// full-width space was kept does not match, so those characters are not shifted.
const DICT_SHA256: &str = "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d";

const MEDIUM_DET_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/resolve/61323801669c338b7891481ec7bac61ce31b576a/inference.onnx";
const MEDIUM_DET_SHA256: &str = "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1";
const MEDIUM_REC_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/50c7eacafc52fa7bcf4194e8cd08e46f8558504b/inference.onnx";
const MEDIUM_REC_SHA256: &str = "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba";
const MEDIUM_YML_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/50c7eacafc52fa7bcf4194e8cd08e46f8558504b/inference.yml";
const MEDIUM_YML_SHA256: &str = "991b700facf5b50a7de193468207d5f4255b538dde0d312ae3b7c7a9b6873129";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Small,
    Medium,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
        }
    }

    pub fn engine_name(self) -> &'static str {
        match self {
            Self::Small => "ppocr-small",
            Self::Medium => "ppocr-medium",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "small" | "ppocr-small" => Some(Self::Small),
            "medium" | "ppocr-medium" => Some(Self::Medium),
            _ => None,
        }
    }
}

pub fn tier_ready(ocr_dir: &Path, tier: Tier) -> bool {
    let dir = model_dir(ocr_dir, tier.as_str());
    dir.join("det.onnx").is_file()
        && dir.join("rec.onnx").is_file()
        && cached_sha_eq(&dir.join("dict.txt"), DICT_SHA256)
}

pub fn runtime_ready(ocr_dir: &Path) -> bool {
    cached_sha_eq(&runtime_dll_path(ocr_dir), ORT_DLL_SHA256)
        && cached_sha_eq(
            &runtime_dir(ocr_dir).join(shared_provider_dll_name()),
            ORT_SHARED_SHA256,
        )
}

pub fn download_tier(
    ocr_dir: &Path,
    tier: Tier,
    mut on_progress: impl FnMut(f32, &str),
) -> Result<(), String> {
    fs::create_dir_all(ocr_dir).map_err(|err| format!("保存先を作れません（{err}）。"))?;
    if !runtime_ready(ocr_dir) {
        on_progress(0.0, "ONNX Runtime をダウンロードしています");
        download_runtime(ocr_dir, |fraction| {
            on_progress(fraction * 0.45, "ONNX Runtime をダウンロードしています");
        })?;
    }
    let (det_url, det_hash, rec_url, rec_hash, yml_url, yml_hash) = match tier {
        Tier::Small => (
            SMALL_DET_URL,
            SMALL_DET_SHA256,
            SMALL_REC_URL,
            SMALL_REC_SHA256,
            SMALL_YML_URL,
            SMALL_YML_SHA256,
        ),
        Tier::Medium => (
            MEDIUM_DET_URL,
            MEDIUM_DET_SHA256,
            MEDIUM_REC_URL,
            MEDIUM_REC_SHA256,
            MEDIUM_YML_URL,
            MEDIUM_YML_SHA256,
        ),
    };
    let dir = model_dir(ocr_dir, tier.as_str());
    fs::create_dir_all(&dir).map_err(|err| format!("保存先を作れません（{err}）。"))?;
    on_progress(0.5, "検出モデルをダウンロードしています");
    download_verified(&dir.join("det.onnx"), det_url, det_hash, |fraction| {
        on_progress(0.5 + fraction * 0.2, "検出モデルをダウンロードしています");
    })?;
    on_progress(0.72, "認識モデルをダウンロードしています");
    download_verified(&dir.join("rec.onnx"), rec_url, rec_hash, |fraction| {
        on_progress(0.72 + fraction * 0.23, "認識モデルをダウンロードしています");
    })?;
    on_progress(0.96, "辞書をダウンロードしています");
    let yml_path = dir.join("inference.yml");
    download_verified(&yml_path, yml_url, yml_hash, |_| {})?;
    let yml = fs::read_to_string(&yml_path).map_err(|err| format!("辞書を読めません（{err}）。"))?;
    let chars = super::dict::parse_character_dict(&yml)?;
    let mut dict_text = String::new();
    for ch in chars {
        dict_text.push_str(&ch);
        dict_text.push('\n');
    }
    let dict_path = dir.join("dict.txt");
    write_atomic(&dict_path, dict_text.as_bytes())?;
    if file_sha256(&dict_path).ok().as_deref() != Some(DICT_SHA256) {
        let _ = fs::remove_file(&dict_path);
        return Err(
            "認識辞書の照合に失敗しました。配布された辞書が想定と違うため、高精度OCRは使いません。"
                .into(),
        );
    }
    let _ = fs::remove_file(&yml_path);
    on_progress(1.0, "ダウンロードが完了しました");
    Ok(())
}

fn download_runtime(ocr_dir: &Path, on_progress: impl FnMut(f32)) -> Result<(), String> {
    let dir = runtime_dir(ocr_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("保存先を作れません（{err}）。"))?;
    let zip_path = ocr_dir.join("onnxruntime.zip.partial");
    download_verified(&zip_path, ORT_URL, ORT_SHA256, on_progress)?;
    let file = File::open(&zip_path).map_err(|err| format!("展開できません（{err}）。"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|err| format!("展開できません（{err}）。"))?;
    extract_named(
        &mut archive,
        "onnxruntime.dll",
        &runtime_dll_path(ocr_dir),
        Some(ORT_DLL_SHA256),
    )?;
    extract_named(
        &mut archive,
        "onnxruntime_providers_shared.dll",
        &dir.join(shared_provider_dll_name()),
        Some(ORT_SHARED_SHA256),
    )?;
    let _ = fs::remove_file(&zip_path);
    if !runtime_dll_path(ocr_dir).is_file() {
        return Err(format!(
            "展開後に ONNX Runtime {ORT_VERSION} の onnxruntime.dll が見つかりません。"
        ));
    }
    Ok(())
}

fn extract_named(
    archive: &mut zip::ZipArchive<File>,
    suffix: &str,
    dest: &Path,
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    let name = names
        .into_iter()
        .find(|name| name.replace('\\', "/").ends_with(&format!("/{suffix}")) || name == suffix)
        .ok_or_else(|| format!("{suffix} が配布物にありません。"))?;
    let mut entry = archive
        .by_name(&name)
        .map_err(|err| format!("{suffix} を展開できません（{err}）。"))?;
    let mut bytes = Vec::new();
    std::io::copy(&mut entry, &mut bytes)
        .map_err(|err| format!("{suffix} を展開できません（{err}）。"))?;
    if let Some(expected) = expected_sha256 {
        let actual = sha256_hex_of(&bytes);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "{suffix} の照合に失敗しました。配布物の中身が想定と違います。"
            ));
        }
    }
    write_atomic(dest, &bytes)?;
    clear_sha_cache();
    Ok(())
}

/// `with_extension("partial")` leaves `onnxruntime.zip.partial` unchanged.
pub fn download_partial_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download");
    dest.with_file_name(format!("{name}.download"))
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let partial = download_partial_path(dest);
    fs::write(&partial, bytes).map_err(|err| format!("保存できません（{err}）。"))?;
    fs::rename(&partial, dest).map_err(|err| format!("保存できません（{err}）。"))?;
    Ok(())
}

fn download_verified(
    dest: &Path,
    url: &str,
    sha256_hex: &str,
    on_progress: impl FnMut(f32),
) -> Result<(), String> {
    if dest.is_file() && file_sha256(dest).ok().as_deref() == Some(sha256_hex) {
        return Ok(());
    }
    let bytes = download_bytes(url, on_progress)?;
    if url == ORT_URL && (bytes.len() as u64) + 4096 < ORT_ZIP_BYTES {
        return Err("ONNX Runtime のダウンロードが途中で切れました。".into());
    }
    let actual = sha256_hex_of(&bytes);
    if !actual.eq_ignore_ascii_case(sha256_hex) {
        return Err(format!(
            "ダウンロードしたファイルの照合に失敗しました。期待した値と違います（{url}）。"
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let partial = download_partial_path(dest);
    fs::write(&partial, &bytes).map_err(|err| format!("保存できません（{err}）。"))?;
    fs::rename(&partial, dest).map_err(|err| format!("保存できません（{err}）。"))?;
    Ok(())
}

fn download_bytes(url: &str, mut on_progress: impl FnMut(f32)) -> Result<Vec<u8>, String> {
    let response = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|err| err.to_string())?
        .get(url)
        .send()
        .map_err(|err| format!("ダウンロードできません（{err}）。"))?;
    if !response.status().is_success() {
        return Err(format!(
            "ダウンロードできません（HTTP {}）。",
            response.status()
        ));
    }
    let total = response.content_length().unwrap_or(0);
    let mut reader = response;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| format!("ダウンロードできません（{err}）。"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if total > 0 {
            on_progress((bytes.len() as f32 / total as f32).min(1.0));
        }
    }
    Ok(bytes)
}

fn cached_sha_eq(path: &Path, expected: &str) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let key = format!(
        "{}:{}:{:?}",
        path.display(),
        meta.len(),
        meta.modified().ok()
    );
    if let Some(hit) = sha_cache().lock().iter().find(|(cached, _)| cached == &key) {
        return hit.1;
    }
    let ok = file_sha256(path)
        .ok()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(expected));
    sha_cache().lock().push((key, ok));
    if sha_cache().lock().len() > 16 {
        sha_cache().lock().remove(0);
    }
    ok
}

fn sha_cache() -> &'static parking_lot::Mutex<Vec<(String, bool)>> {
    static CACHE: parking_lot::Mutex<Vec<(String, bool)>> = parking_lot::Mutex::new(Vec::new());
    &CACHE
}

fn clear_sha_cache() {
    sha_cache().lock().clear();
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    Ok(sha256_hex_of(&bytes))
}

fn sha256_hex_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn load_dict(path: &Path) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("辞書を読めません（{err}）。"))?;
    let chars: Vec<String> = text
        .lines()
        .map(|line| line.to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if chars.is_empty() {
        return Err("認識辞書が空です。".into());
    }
    Ok(chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_package_is_the_pinned_official_zip() {
        assert_eq!(ORT_ZIP_BYTES, 82_887_349);
        assert_eq!(ORT_SHA256.len(), 64);
        assert!(ORT_URL.contains("1.31.0"));
        assert!(!SMALL_DET_URL.contains("/resolve/main/"));
        assert!(SMALL_DET_URL.contains(SMALL_REV));
        assert!(SMALL_YML_URL.contains(SMALL_REC_REV));
        assert!(MEDIUM_DET_URL.contains(MEDIUM_REV));
        assert!(MEDIUM_YML_URL.contains(MEDIUM_REC_REV));
        assert_eq!(SMALL_YML_SHA256.len(), 64);
        assert_eq!(ORT_DLL_SHA256.len(), 64);
        assert!(Tier::parse("tiny").is_none());
        assert!(Tier::parse("ppocr-small").is_some());
        assert_eq!(DICT_SHA256.len(), 64);
        // small と medium の inference.yml は同じ文字リストになり、照合値も同じ。
        assert!(SMALL_YML_SHA256 != MEDIUM_YML_SHA256);
    }

    #[test]
    fn a_dictionary_missing_the_pinned_text_is_not_ready() {
        let dir = std::env::temp_dir().join(format!(
            "argos-dict-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let model = model_dir(&dir, "small");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("det.onnx"), b"det").unwrap();
        std::fs::write(model.join("rec.onnx"), b"rec").unwrap();
        std::fs::write(model.join("dict.txt"), "あ\n").unwrap();
        assert!(!tier_ready(&dir, Tier::Small));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_download_path_is_not_the_destination() {
        let dest = Path::new("ocr").join("onnxruntime.zip.partial");
        let partial = download_partial_path(&dest);
        assert_ne!(partial, dest);
        assert_eq!(
            partial.file_name().and_then(|name| name.to_str()),
            Some("onnxruntime.zip.partial.download")
        );
    }
}

pub fn model_paths(ocr_dir: &Path, tier: Tier) -> (PathBuf, PathBuf, PathBuf) {
    let dir = model_dir(ocr_dir, tier.as_str());
    (
        dir.join("det.onnx"),
        dir.join("rec.onnx"),
        dir.join("dict.txt"),
    )
}
