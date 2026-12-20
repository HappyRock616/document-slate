//! The text-recognition (OCR) models: loaded once, the first time OCR runs.
//!
//! Android: from the APK's assets (Gradle packages `DocumentSlate/assets/models/`; two ONNX files, about 12 MB, CC-BY-SA-4.0, see
//! ATTRIBUTION). Desktop test build: from `$DS_OCR_MODELS`, else `DocumentSlate/assets/models/`.
//! The engine checks each file's SHA-256 before using it. Call [`ensure`] off the UI thread.

use std::io::Read;

/// Shown when a build has no model files (OCR then does nothing else).
pub const MISSING: &str = "Text recognition isn't installed in this build (the OCR model files are missing)";

/// Load the models if they aren't loaded yet.
pub fn ensure() -> Result<(), String> {
    if slate_pdf::ocr_models_ready() {
        return Ok(());
    }
    let det = read(slate_pdf::DETECTION_MODEL)?;
    let rec = read(slate_pdf::RECOGNITION_MODEL)?;
    slate_pdf::install_ocr_models(det, rec).map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
fn read(name: &str) -> Result<Vec<u8>, String> {
    let app = crate::android_bridge::app().ok_or(MISSING)?;
    let path = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
    let mut asset = app.asset_manager().open(&path).ok_or(MISSING)?;
    let mut bytes = Vec::new();
    asset.read_to_end(&mut bytes).map_err(|e| format!("couldn't read {name}: {e}"))?;
    Ok(bytes)
}

#[cfg(not(target_os = "android"))]
fn read(name: &str) -> Result<Vec<u8>, String> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("DS_OCR_MODELS") {
        dirs.push(std::path::PathBuf::from(d));
    }
    dirs.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/models"));
    for d in dirs {
        if let Ok(mut f) = std::fs::File::open(d.join(name)) {
            let mut bytes = Vec::new();
            f.read_to_end(&mut bytes).map_err(|e| format!("couldn't read {name}: {e}"))?;
            return Ok(bytes);
        }
    }
    Err(MISSING.into())
}
