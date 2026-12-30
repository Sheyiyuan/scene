//! Offline PP-OCRv5 ONNX model management, SHA256 verification, and inference.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::config::OcrConfig;
use crate::image_io::RgbaImage;

pub use super::OCR_COMPILED_IN;
use super::{OcrResult, VisionError};

/// Resolved filesystem paths to the three PP-OCR ONNX models (detection, orientation, recognition).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrModelPaths {
    pub det: PathBuf,
    pub cls: PathBuf,
    pub rec: PathBuf,
}

impl OcrModelPaths {
    /// Construct model file paths inside `dir`.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            det: dir.join(DET_MODEL.filename),
            cls: dir.join(CLS_MODEL.filename),
            rec: dir.join(REC_MODEL.filename),
        }
    }

    /// Parent directory containing the detection model.
    pub fn dir(&self) -> Option<&Path> {
        self.det.parent()
    }
}

#[allow(dead_code)]
struct ModelSpec {
    filename: &'static str,
    url: &'static str,
    sha256: &'static str,
}

const DET_MODEL: ModelSpec = ModelSpec {
    filename: "ch_PP-OCRv5_det_mobile.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
    sha256: "4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae",
};

const REC_MODEL: ModelSpec = ModelSpec {
    filename: "ch_PP-OCRv5_rec_mobile.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
    sha256: "5825fc7ebf84ae7a412be049820b4d86d77620f204a041697b0494669b1742c5",
};

const CLS_MODEL: ModelSpec = ModelSpec {
    filename: "ch_ppocr_mobile_v2.0_cls_mobile.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/cls/ch_ppocr_mobile_v2.0_cls_mobile.onnx",
    sha256: "e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c",
};

fn absolute_dir(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if raw == "~"
        && let Some(h) = home
    {
        return h.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(h) = home
    {
        return h.join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(feature = "ocr")]
fn current_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and is thread-safe.
    unsafe { libc::geteuid() }
}

#[cfg(feature = "ocr")]
fn is_valid_model_file(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0 && m.uid() == current_uid())
}

#[cfg(not(feature = "ocr"))]
fn is_valid_model_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn all_models_present(paths: &OcrModelPaths) -> bool {
    is_valid_model_file(&paths.det)
        && is_valid_model_file(&paths.cls)
        && is_valid_model_file(&paths.rec)
}

/// Resolve existing local OCR models or the target directory where missing models should live.
///
/// Lookup priority:
/// 1. `config.model_dir` (when configured and all three model files exist)
/// 2. `$XDG_DATA_HOME/scene/models/ocr` (or `~/.local/share/scene/models/ocr`)
/// 3. Shared `$XDG_DATA_HOME/skypath/models/ocr` (or `~/.local/share/skypath/models/ocr`)
/// 4. Target download path under `$XDG_DATA_HOME/scene/models/ocr` (or `~/.local/share/scene/models/ocr`)
///
/// Returns `(paths, all_ready)`.
pub fn resolve_existing_or_target_paths(
    config: &OcrConfig,
) -> Result<(OcrModelPaths, bool), VisionError> {
    let xdg = absolute_dir(env::var_os("XDG_DATA_HOME"));
    let home = absolute_dir(env::var_os("HOME"));
    resolve_existing_or_target_paths_with_env(config, xdg.as_deref(), home.as_deref())
}

pub(crate) fn resolve_existing_or_target_paths_with_env(
    config: &OcrConfig,
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<(OcrModelPaths, bool), VisionError> {
    if let Some(raw_dir) = config.model_dir_str() {
        let custom_dir = expand_tilde(raw_dir, home);
        let custom_paths = OcrModelPaths::in_dir(&custom_dir);
        if all_models_present(&custom_paths) {
            return Ok((custom_paths, true));
        }
    }

    let data_base = xdg_data_home
        .filter(|p| p.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|p| p.is_absolute())
                .map(|h| h.join(".local").join("share"))
        });

    if let Some(base) = data_base {
        let scene_dir = base.join("scene").join("models").join("ocr");
        let scene_paths = OcrModelPaths::in_dir(&scene_dir);
        if all_models_present(&scene_paths) {
            return Ok((scene_paths, true));
        }

        let skypath_dir = base.join("skypath").join("models").join("ocr");
        let skypath_paths = OcrModelPaths::in_dir(&skypath_dir);
        if all_models_present(&skypath_paths) {
            return Ok((skypath_paths, true));
        }

        return Ok((scene_paths, false));
    }

    if let Some(raw_dir) = config.model_dir_str() {
        let custom_dir = expand_tilde(raw_dir, home);
        return Ok((OcrModelPaths::in_dir(&custom_dir), false));
    }

    Err(VisionError::ModelDirUnavailable(
        "set XDG_DATA_HOME, HOME, or [ocr].model_dir to locate OCR models".to_owned(),
    ))
}

/// Fast filesystem check indicating whether all required OCR models are already available locally.
#[cfg(feature = "ocr")]
pub fn models_ready(config: &OcrConfig) -> bool {
    resolve_existing_or_target_paths(config).is_ok_and(|(_, ready)| ready)
}

/// Fast filesystem check (always `false` when compiled without the `ocr` feature).
#[cfg(not(feature = "ocr"))]
pub fn models_ready(_config: &OcrConfig) -> bool {
    false
}

/// Explicitly download any missing PP-OCRv5 ONNX models using system `curl` (falling back to `wget`),
/// verifying exact SHA256 digests before atomically installing them.
///
/// Reuses existing local models immediately if all three files are already present.
#[cfg(feature = "ocr")]
pub fn download_models(config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
    imp::download_models(config)
}

/// Stub returning [`VisionError::FeatureDisabled`] when compiled without the `ocr` feature.
#[cfg(not(feature = "ocr"))]
pub fn download_models(_config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
    Err(VisionError::FeatureDisabled)
}

/// Ensure all required PP-OCRv5 ONNX models are present locally.
///
/// Missing models are only downloaded when `config.auto_download` is `true`; otherwise this
/// returns [`VisionError::ModelsMissing`]. Call [`download_models`] for explicit manual download.
#[cfg(feature = "ocr")]
pub async fn ensure_models(config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
    imp::ensure_models_blocking(config)
}

/// Stub returning [`VisionError::FeatureDisabled`] when compiled without the `ocr` feature.
#[cfg(not(feature = "ocr"))]
pub async fn ensure_models(_config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
    Err(VisionError::FeatureDisabled)
}

/// Run offline PaddleOCR on a straight-alpha RGBA8 image using already-resolved model paths.
#[cfg(feature = "ocr")]
pub fn recognize_rgba_with_paths(
    img: &RgbaImage,
    paths: &OcrModelPaths,
) -> Result<OcrResult, VisionError> {
    imp::recognize_rgba_with_paths(img, paths)
}

/// Stub returning [`VisionError::FeatureDisabled`] when compiled without the `ocr` feature.
#[cfg(not(feature = "ocr"))]
pub fn recognize_rgba_with_paths(
    _img: &RgbaImage,
    _paths: &OcrModelPaths,
) -> Result<OcrResult, VisionError> {
    Err(VisionError::FeatureDisabled)
}

/// Blocking convenience wrapper suitable for CLI commands and background worker threads.
///
/// Reuses existing local models completely offline when present. When models are missing, returns
/// [`VisionError::ModelsMissing`] unless `config.auto_download` is explicitly enabled.
#[cfg(feature = "ocr")]
pub fn recognize_rgba_blocking(
    img: &RgbaImage,
    config: &OcrConfig,
) -> Result<OcrResult, VisionError> {
    imp::recognize_rgba_blocking(img, config)
}

/// Stub returning [`VisionError::FeatureDisabled`] when compiled without the `ocr` feature.
#[cfg(not(feature = "ocr"))]
pub fn recognize_rgba_blocking(
    _img: &RgbaImage,
    _config: &OcrConfig,
) -> Result<OcrResult, VisionError> {
    Err(VisionError::FeatureDisabled)
}

#[cfg(feature = "ocr")]
mod imp {
    use std::fmt::Write as _;
    use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
    use std::io::{self, Read};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    use paddle_ocr_rs::ocr_lite::OcrLite;
    use sha2::{Digest, Sha256};

    use super::{
        CLS_MODEL, DET_MODEL, ModelSpec, OcrModelPaths, REC_MODEL, current_uid,
        is_valid_model_file, resolve_existing_or_target_paths,
    };
    use crate::config::OcrConfig;
    use crate::image_io::RgbaImage;
    use crate::vision::{OcrResult, OcrTextBlock, VisionError, assemble_reading_order};

    const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    static DOWNLOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    static OCR_ENGINE: OnceLock<Mutex<Option<(OcrModelPaths, OcrLite)>>> = OnceLock::new();

    fn ensure_private_dir(dir: &Path) -> Result<(), VisionError> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != current_uid() {
            return Err(VisionError::ModelDirUnavailable(format!(
                "OCR model directory {} must be owned by the current user",
                dir.display()
            )));
        }
        let _ = fs::set_permissions(dir, Permissions::from_mode(0o700));
        Ok(())
    }

    pub(super) fn ensure_models_blocking(config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
        let (paths, ready) = resolve_existing_or_target_paths(config)?;
        if ready {
            return Ok(paths);
        }
        if !config.auto_download {
            let missing_dir = paths
                .dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| paths.det.clone());
            return Err(VisionError::ModelsMissing(missing_dir));
        }
        download_models(config)
    }

    pub(super) fn download_models(config: &OcrConfig) -> Result<OcrModelPaths, VisionError> {
        let (paths, ready) = resolve_existing_or_target_paths(config)?;
        if ready {
            return Ok(paths);
        }

        let lock = DOWNLOAD_LOCK.get_or_init(|| Mutex::new(()));
        let _guard = lock
            .lock()
            .map_err(|_| VisionError::Download("OCR download lock poisoned".to_owned()))?;

        // Re-check after acquiring lock in case another thread completed the download.
        let (paths, ready) = resolve_existing_or_target_paths(config)?;
        if ready {
            return Ok(paths);
        }

        let target_dir = paths.dir().ok_or_else(|| {
            VisionError::ModelDirUnavailable("invalid OCR model destination path".to_owned())
        })?;
        ensure_private_dir(target_dir)?;

        for (spec, dest) in [
            (&DET_MODEL, &paths.det),
            (&CLS_MODEL, &paths.cls),
            (&REC_MODEL, &paths.rec),
        ] {
            if is_valid_model_file(dest) {
                continue;
            }
            download_and_verify(spec, dest)?;
        }

        Ok(paths)
    }

    fn download_and_verify(spec: &ModelSpec, dest: &Path) -> Result<(), VisionError> {
        let parent = dest.parent().ok_or_else(|| {
            VisionError::ModelDirUnavailable("invalid model destination path".to_owned())
        })?;
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(
            ".{}.tmp.{}.{seq}",
            spec.filename,
            std::process::id()
        ));

        // Pre-create with 0o600 and O_NOFOLLOW to guard against symlink/permission races.
        {
            let file = OpenOptions::new()
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .create_new(true)
                .open(&tmp)?;
            let _ = file.set_permissions(Permissions::from_mode(0o600));
        }

        if let Err(err) = fetch_to_path(spec, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        let verify_res = verify_downloaded_file(spec, &tmp);
        if let Err(err) = verify_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp, dest) {
            let _ = fs::remove_file(&tmp);
            return Err(VisionError::Io(err));
        }
        Ok(())
    }

    fn fetch_to_path(spec: &ModelSpec, tmp: &Path) -> Result<(), VisionError> {
        let max_bytes = MAX_MODEL_BYTES.to_string();
        let curl_attempt = Command::new("curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "180",
                "--max-filesize",
                &max_bytes,
                "-o",
            ])
            .arg(tmp)
            .arg(spec.url)
            .output();

        match curl_attempt {
            Ok(out) => {
                if out.status.success() {
                    return Ok(());
                }
                let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let msg = if detail.is_empty() {
                    format!("curl failed for {} ({})", spec.filename, out.status)
                } else {
                    format!(
                        "curl failed for {} ({}): {detail}",
                        spec.filename, out.status
                    )
                };
                Err(VisionError::Download(msg))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let wget_attempt = Command::new("wget")
                    .args(["-q", "--timeout=15", "-O"])
                    .arg(tmp)
                    .arg(spec.url)
                    .output();
                match wget_attempt {
                    Ok(out) => {
                        if out.status.success() {
                            return Ok(());
                        }
                        let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                        let msg = if detail.is_empty() {
                            format!("wget failed for {} ({})", spec.filename, out.status)
                        } else {
                            format!(
                                "wget failed for {} ({}): {detail}",
                                spec.filename, out.status
                            )
                        };
                        Err(VisionError::Download(msg))
                    }
                    Err(wget_err) if wget_err.kind() == io::ErrorKind::NotFound => {
                        Err(VisionError::DownloaderUnavailable)
                    }
                    Err(wget_err) => Err(VisionError::Download(format!(
                        "failed to invoke wget for {}: {wget_err}",
                        spec.filename
                    ))),
                }
            }
            Err(err) => Err(VisionError::Download(format!(
                "failed to invoke curl for {}: {err}",
                spec.filename
            ))),
        }
    }

    fn verify_downloaded_file(spec: &ModelSpec, tmp: &Path) -> Result<(), VisionError> {
        let meta = tmp.symlink_metadata()?;
        if !meta.is_file() || meta.uid() != current_uid() {
            return Err(VisionError::Download(format!(
                "downloaded temp file for {} is not a regular user-owned file",
                spec.filename
            )));
        }
        let len = meta.len();
        if len == 0 {
            return Err(VisionError::Download(format!(
                "downloaded model {} is empty",
                spec.filename
            )));
        }
        if len > MAX_MODEL_BYTES {
            return Err(VisionError::Download(format!(
                "model {} exceeds max size ({len} bytes > {MAX_MODEL_BYTES})",
                spec.filename
            )));
        }
        let _ = fs::set_permissions(tmp, Permissions::from_mode(0o600));

        let mut file = File::open(tmp)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_MODEL_BYTES {
                return Err(VisionError::Download(format!(
                    "model {} exceeded max size limit during verification",
                    spec.filename
                )));
            }
            hasher.update(&buf[..n]);
        }

        let digest_hex = format_hex(&hasher.finalize());
        if !digest_hex.eq_ignore_ascii_case(spec.sha256) {
            return Err(VisionError::ChecksumMismatch {
                file: spec.filename.to_owned(),
                expected: spec.sha256.to_owned(),
                actual: digest_hex,
            });
        }
        Ok(())
    }

    fn format_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    fn rgba_to_rgb_on_white(img: &RgbaImage) -> Result<Vec<u8>, VisionError> {
        let w = img.width as usize;
        let h = img.height as usize;
        if w == 0 || h == 0 {
            return Err(VisionError::InvalidImage(format!(
                "zero dimension {}x{}",
                img.width, img.height
            )));
        }
        let expected = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| VisionError::InvalidImage("image dimensions overflow".to_owned()))?;
        if img.pixels.len() != expected {
            return Err(VisionError::InvalidImage(format!(
                "expected {expected} RGBA bytes, got {}",
                img.pixels.len()
            )));
        }

        let mut rgb = Vec::with_capacity(w * h * 3);
        for px in img.pixels.as_chunks::<4>().0 {
            let [r, g, b, a] = *px;
            if a == 255 {
                rgb.extend_from_slice(&[r, g, b]);
            } else {
                let alpha = a as u32;
                let inv = 255 - alpha;
                rgb.push(((r as u32 * alpha + 255 * inv + 127) / 255) as u8);
                rgb.push(((g as u32 * alpha + 255 * inv + 127) / 255) as u8);
                rgb.push(((b as u32 * alpha + 255 * inv + 127) / 255) as u8);
            }
        }
        Ok(rgb)
    }

    pub(super) fn recognize_rgba_with_paths(
        img: &RgbaImage,
        paths: &OcrModelPaths,
    ) -> Result<OcrResult, VisionError> {
        let rgb = rgba_to_rgb_on_white(img)?;
        let rgb_img = image::RgbImage::from_raw(img.width, img.height, rgb).ok_or_else(|| {
            VisionError::InvalidImage("failed to construct RGB image for OCR".to_owned())
        })?;

        let slot = OCR_ENGINE.get_or_init(|| Mutex::new(None));
        let mut guard = slot
            .lock()
            .map_err(|_| VisionError::EngineInit("OCR engine lock poisoned".to_owned()))?;

        let needs_init = guard
            .as_ref()
            .is_none_or(|(loaded_paths, _)| loaded_paths != paths);
        if needs_init {
            let det = paths
                .det
                .to_str()
                .ok_or_else(|| VisionError::EngineInit("non-UTF-8 det model path".to_owned()))?;
            let cls = paths
                .cls
                .to_str()
                .ok_or_else(|| VisionError::EngineInit("non-UTF-8 cls model path".to_owned()))?;
            let rec = paths
                .rec
                .to_str()
                .ok_or_else(|| VisionError::EngineInit("non-UTF-8 rec model path".to_owned()))?;
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2)
                .clamp(1, 4);

            let mut ocr = OcrLite::new();
            ocr.init_models(det, cls, rec, threads).map_err(|e| {
                VisionError::EngineInit(format!("failed to initialize PaddleOCR ONNX models: {e}"))
            })?;
            *guard = Some((paths.clone(), ocr));
        }

        let (_, ocr) = guard
            .as_mut()
            .ok_or_else(|| VisionError::EngineInit("OCR engine uninitialized".to_owned()))?;
        let res = ocr
            .detect(&rgb_img, 32, 1280, 0.5, 0.3, 1.6, false, false)
            .map_err(|e| VisionError::Inference(format!("{e}")))?;

        let mut blocks = Vec::with_capacity(res.text_blocks.len());
        for block in res.text_blocks {
            if block.box_points.is_empty() {
                continue;
            }
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            for pt in &block.box_points {
                let x = pt.x as i32;
                let y = pt.y as i32;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            blocks.push(OcrTextBlock {
                text: block.text,
                confidence: block.text_score,
                px_rect: [min_x, min_y, max_x, max_y],
            });
        }

        Ok(assemble_reading_order(blocks))
    }

    pub(super) fn recognize_rgba_blocking(
        img: &RgbaImage,
        config: &OcrConfig,
    ) -> Result<OcrResult, VisionError> {
        let paths = ensure_models_blocking(config)?;
        recognize_rgba_with_paths(img, &paths)
    }
}
