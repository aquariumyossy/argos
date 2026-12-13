//! PP-OCRv6 small or medium through ONNX Runtime loaded by absolute path.
//! Tiny is not offered: its dictionary cannot read Japanese.

use std::path::Path;
use std::sync::OnceLock;

use image::RgbImage;
use ndarray::Array4;
use parking_lot::Mutex;

use super::download::{self, model_paths, Tier};
use super::layout::WordBox;
use super::preprocess::{
    boxes_from_map, crop_for_recognition, ctc_decode, det_input, det_resize, rec_input,
    rgb_from_bytes,
};
use super::runtime::check_runtime;
use super::skip::skip_reason;
use super::storage::runtime_dll_path;
use super::windows_ocr::{from_words, skipped, RecognizedPage};

#[allow(dead_code)]
struct Loaded {
    env: ort::environment::Environment,
    det: Mutex<ort::session::Session>,
    rec: Mutex<ort::session::Session>,
    dict: Vec<String>,
    tier: Tier,
    dll: std::path::PathBuf,
}

/// `ort` 2.0.0-rc.15 allows one environment per process. A tier change rebuilds
/// the sessions and keeps that environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TierLoad {
    Ready,
    NewSessions,
    NewEnvironment,
    /// A different DLL is already bound. A second `init_from` would fail.
    WrongDll,
}

pub(crate) fn plan_tier_load(
    loaded_tier: Option<Tier>,
    same_dll: Option<bool>,
    next: Tier,
) -> TierLoad {
    match (loaded_tier, same_dll) {
        (Some(have), Some(true)) if have == next => TierLoad::Ready,
        (Some(_), Some(true)) => TierLoad::NewSessions,
        (Some(_), Some(false)) => TierLoad::WrongDll,
        _ => TierLoad::NewEnvironment,
    }
}

fn env_slot() -> &'static Mutex<Option<(std::path::PathBuf, ort::environment::Environment)>> {
    static ENV: OnceLock<Mutex<Option<(std::path::PathBuf, ort::environment::Environment)>>> =
        OnceLock::new();
    ENV.get_or_init(|| Mutex::new(None))
}

fn slot() -> &'static Mutex<Option<Loaded>> {
    static SLOT: OnceLock<Mutex<Option<Loaded>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn recognize(ocr_dir: &Path, tier: Tier, bytes: &[u8]) -> Result<RecognizedPage, String> {
    let image = rgb_from_bytes(bytes)?;
    if let Some(reason) = skip_reason(image.width(), image.height()) {
        return Ok(skipped(reason));
    }
    ensure(ocr_dir, tier)?;
    let words = detect_and_read(&image)?;
    Ok(from_words(words))
}

fn ensure(ocr_dir: &Path, tier: Tier) -> Result<(), String> {
    let dll = runtime_dll_path(ocr_dir);
    if !dll.is_absolute() {
        return Err(
            "ONNX Runtime は絶対パスで読み込みます。相対パスでは System32 の DLL を掴むことがあるため、高精度OCRは使いません。"
                .into(),
        );
    }
    let (loaded_tier, same_dll) = {
        let guard = slot().lock();
        match guard.as_ref() {
            Some(loaded) => (Some(loaded.tier), Some(loaded.dll == dll)),
            None => (None, None),
        }
    };
    match plan_tier_load(loaded_tier, same_dll, tier) {
        TierLoad::Ready => return Ok(()),
        TierLoad::WrongDll => {
            return Err(
                "ONNX Runtime はプロセスにつき一度だけ初期化できます。別の DLL には切り替えられないため、高精度OCRは使いません。"
                    .into(),
            );
        }
        TierLoad::NewSessions | TierLoad::NewEnvironment => {}
    }
    let env = shared_environment(&dll)?;
    let mut guard = slot().lock();
    if guard
        .as_ref()
        .is_some_and(|loaded| loaded.tier == tier && loaded.dll == dll)
    {
        return Ok(());
    }
    let (det_path, rec_path, dict_path) = model_paths(ocr_dir, tier);
    let dict = download::load_dict(&dict_path)?;
    let det = ort::session::Session::builder(&env)
        .map_err(|err| format!("検出モデルを開けません（{err}）。"))?
        .commit_from_file(&det_path)
        .map_err(|err| format!("検出モデルを開けません（{err}）。"))?;
    let rec = ort::session::Session::builder(&env)
        .map_err(|err| format!("認識モデルを開けません（{err}）。"))?
        .commit_from_file(&rec_path)
        .map_err(|err| format!("認識モデルを開けません（{err}）。"))?;
    *guard = Some(Loaded {
        env,
        det: Mutex::new(det),
        rec: Mutex::new(rec),
        dict,
        tier,
        dll,
    });
    Ok(())
}

fn shared_environment(dll: &Path) -> Result<ort::environment::Environment, String> {
    let mut slot = env_slot().lock();
    if let Some((have, env)) = slot.as_ref() {
        if have == dll {
            return Ok(env.clone());
        }
        return Err(
            "ONNX Runtime はプロセスにつき一度だけ初期化できます。別の DLL には切り替えられないため、高精度OCRは使いません。"
                .into(),
        );
    }
    let report = super::runtime::check_runtime_cached(dll)?;
    let env = ort::init_from(dll)
        .map_err(|err| runtime_load_error(&err.to_string()))?
        .build()
        .map_err(|err| {
            format!("ONNX Runtime を初期化できませんでした（{err}）。高精度OCRは使いません。")
        })?;
    let again = check_runtime(dll)?;
    if again.version != report.version {
        return Err(format!(
            "ONNX Runtime のバージョン確認が一致しません（{} と {}）。高精度OCRは使いません。",
            report.version, again.version
        ));
    }
    *slot = Some((dll.to_path_buf(), env.clone()));
    Ok(env)
}

fn runtime_load_error(detail: &str) -> String {
    if detail.contains("1.17") || detail.to_ascii_lowercase().contains("system32") {
        format!(
            "ONNX Runtime のバージョンが一致しません。Windows の System32 にある古い DLL（1.17.1 など）は使いません。詳細: {detail}"
        )
    } else {
        format!("ONNX Runtime を読み込めませんでした（{detail}）。高精度OCRは使いません。")
    }
}

fn detect_and_read(image: &RgbImage) -> Result<Vec<WordBox>, String> {
    let guard = slot().lock();
    let Some(loaded) = guard.as_ref() else {
        return Err("高精度OCRの準備ができていません。".into());
    };
    let size = det_resize(image.width(), image.height());
    let input = det_input(image, size);
    let det_out = run_nchw(
        &mut loaded.det.lock(),
        input,
        size.height as usize,
        size.width as usize,
    )?;
    let (map, map_h, map_w) = squeeze_map(&det_out);
    let boxes = boxes_from_map(
        &map,
        map_w,
        map_h,
        image.width(),
        image.height(),
        0.2,
        0.45,
        1.4,
    );
    let mut words = Vec::new();
    for raw in boxes {
        let crop = crop_for_recognition(
            image,
            raw.x.round().max(0.0) as u32,
            raw.y.round().max(0.0) as u32,
            raw.w.round().max(1.0) as u32,
            raw.h.round().max(1.0) as u32,
        );
        let (rec_data, width) = rec_input(&crop);
        let rec_out = run_nchw(&mut loaded.rec.lock(), rec_data, 48, width as usize)?;
        let text = decode_rec(&rec_out, &loaded.dict);
        if text.trim().is_empty() {
            continue;
        }
        words.push(WordBox {
            text,
            x: raw.x,
            y: raw.y,
            w: raw.w,
            h: raw.h,
        });
    }
    Ok(words)
}

struct TensorOut {
    shape: Vec<usize>,
    data: Vec<f32>,
}

fn run_nchw(
    session: &mut ort::session::Session,
    data: Vec<f32>,
    height: usize,
    width: usize,
) -> Result<TensorOut, String> {
    let array = Array4::from_shape_vec((1, 3, height, width), data)
        .map_err(|err| format!("入力を用意できません（{err}）。"))?;
    let tensor = ort::value::TensorRef::from_array_view(&array)
        .map_err(|err| format!("入力を用意できません（{err}）。"))?;
    let outputs = session
        .run(ort::inputs![tensor])
        .map_err(|err| format!("推論に失敗しました（{err}）。"))?;
    let (shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|err| format!("推論結果を読めませんでした（{err}）。"))?;
    Ok(TensorOut {
        shape: shape.iter().map(|dim| *dim as usize).collect(),
        data: data.to_vec(),
    })
}

fn squeeze_map(tensor: &TensorOut) -> (Vec<f32>, usize, usize) {
    let shape = &tensor.shape;
    let (height, width) = if shape.len() >= 2 {
        (shape[shape.len() - 2], shape[shape.len() - 1])
    } else {
        (1, tensor.data.len())
    };
    let plane = height.saturating_mul(width).max(1);
    let data = if tensor.data.len() >= plane {
        tensor.data[tensor.data.len() - plane..].to_vec()
    } else {
        tensor.data.clone()
    };
    (data, height, width)
}

fn decode_rec(tensor: &TensorOut, dict: &[String]) -> String {
    let classes = tensor.shape.last().copied().unwrap_or(0);
    if classes == 0 || tensor.data.is_empty() {
        return String::new();
    }
    let time = tensor.data.len() / classes;
    let mut ids = Vec::with_capacity(time);
    for step in 0..time {
        let row = &tensor.data[step * classes..(step + 1) * classes];
        let mut best = 0usize;
        let mut best_value = f32::MIN;
        for (index, value) in row.iter().enumerate() {
            if *value > best_value {
                best_value = *value;
                best = index;
            }
        }
        ids.push(best);
    }
    ctc_decode(&ids, dict)
}

#[cfg(test)]
mod tests {
    use super::{plan_tier_load, Tier, TierLoad};

    fn switch(state: &mut Option<Tier>, builds: &mut u32, sessions: &mut u32, next: Tier) {
        match plan_tier_load(*state, state.map(|_| true), next) {
            TierLoad::Ready => {}
            TierLoad::NewSessions => {
                *sessions += 1;
                *state = Some(next);
            }
            TierLoad::NewEnvironment => {
                *builds += 1;
                *sessions += 1;
                *state = Some(next);
            }
            TierLoad::WrongDll => panic!("same dll"),
        }
    }

    #[test]
    fn switching_small_and_medium_builds_the_environment_once() {
        assert_eq!(plan_tier_load(None, None, Tier::Small), TierLoad::NewEnvironment);
        assert_eq!(
            plan_tier_load(Some(Tier::Small), Some(true), Tier::Small),
            TierLoad::Ready
        );
        assert_eq!(
            plan_tier_load(Some(Tier::Small), Some(true), Tier::Medium),
            TierLoad::NewSessions
        );
        assert_eq!(
            plan_tier_load(Some(Tier::Medium), Some(true), Tier::Small),
            TierLoad::NewSessions
        );
        assert_eq!(
            plan_tier_load(Some(Tier::Small), Some(false), Tier::Medium),
            TierLoad::WrongDll
        );

        let mut state = None;
        let mut builds = 0;
        let mut sessions = 0;
        switch(&mut state, &mut builds, &mut sessions, Tier::Small);
        switch(&mut state, &mut builds, &mut sessions, Tier::Medium);
        switch(&mut state, &mut builds, &mut sessions, Tier::Small);
        assert_eq!(builds, 1, "a second environment is not allowed");
        assert_eq!(sessions, 3);
        assert_eq!(state, Some(Tier::Small));
    }
}
