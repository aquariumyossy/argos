//! Load one ONNX Runtime library by absolute path and print the version that
//! actually loaded.
//!
//! ```text
//! cargo run --manifest-path src-tauri/Cargo.toml --example ocr-runtime-check -- C:\Users\...\AppData\Local\Argos\ocr\onnxruntime\onnxruntime.dll
//! ```
//!
//! Exit 0 prints the version and the module path. Exit 1 prints a Japanese
//! reason and means Argos will not use that DLL (wrong file, System32 1.17.1,
//! or a version other than 1.31.x).

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!(
            "使い方: ocr-runtime-check <onnxruntime.dll の絶対パス>\n\
例: ocr-runtime-check %LOCALAPPDATA%\\Argos\\ocr\\onnxruntime\\onnxruntime.dll"
        );
        std::process::exit(2);
    };
    match argos_lib::ocr::check_runtime(std::path::Path::new(&path)) {
        Ok(report) => {
            println!("ONNX Runtime {}", report.version);
            println!("読み込んだファイル: {}", report.loaded_path.display());
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
