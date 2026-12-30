//! Dedicated non-blocking background OCR worker bridged into `calloop`.

use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use crate::{
    config::OcrConfig,
    image_io::RgbaImage,
    vision::{OcrResult, VisionError, ocr},
};

/// Identifies which UI surface submitted an asynchronous OCR job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionTarget {
    Overlay { session_id: u64, job_id: u64 },
    Pin { pin_id: u64, job_id: u64 },
}

/// Completed OCR result delivered back to the main `calloop` event loop.
#[derive(Debug)]
pub struct VisionOcrCompletion {
    pub target: VisionTarget,
    pub image_size: (u32, u32),
    pub result: Result<OcrResult, VisionError>,
}

struct VisionOcrJob {
    target: VisionTarget,
    image: RgbaImage,
    config: OcrConfig,
}

/// Single-thread background OCR worker keeping PaddleOCR inference completely off the Wayland loop.
pub struct VisionWorker {
    tx: Option<mpsc::Sender<VisionOcrJob>>,
    thread: Option<JoinHandle<()>>,
    next_job_id: u64,
}

impl VisionWorker {
    /// Spawn the background OCR worker thread delivering results into `done_tx`.
    pub fn new(done_tx: calloop::channel::Sender<VisionOcrCompletion>) -> Self {
        let (tx, rx) = mpsc::channel::<VisionOcrJob>();
        let thread = thread::Builder::new()
            .name("scene-ocr".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let image_size = (job.image.width, job.image.height);
                    let result = ocr::recognize_rgba_blocking(&job.image, &job.config);
                    if done_tx
                        .send(VisionOcrCompletion {
                            target: job.target,
                            image_size,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();

        Self {
            tx: thread.is_some().then_some(tx),
            thread,
            next_job_id: 1,
        }
    }

    /// Enqueue an overlay OCR job and return its monotonic job ID.
    pub fn submit_overlay_ocr(
        &mut self,
        session_id: u64,
        image: RgbaImage,
        config: OcrConfig,
    ) -> Option<u64> {
        let job_id = self.alloc_job_id();
        self.submit(
            VisionTarget::Overlay { session_id, job_id },
            image,
            config,
            job_id,
        )
    }

    /// Enqueue a floating pin OCR job and return its monotonic job ID.
    pub fn submit_pin_ocr(
        &mut self,
        pin_id: u64,
        image: RgbaImage,
        config: OcrConfig,
    ) -> Option<u64> {
        let job_id = self.alloc_job_id();
        self.submit(VisionTarget::Pin { pin_id, job_id }, image, config, job_id)
    }

    fn alloc_job_id(&mut self) -> u64 {
        let id = self.next_job_id;
        self.next_job_id += 1;
        id
    }

    fn submit(
        &self,
        target: VisionTarget,
        image: RgbaImage,
        config: OcrConfig,
        job_id: u64,
    ) -> Option<u64> {
        let tx = self.tx.as_ref()?;
        tx.send(VisionOcrJob {
            target,
            image,
            config,
        })
        .ok()
        .map(|()| job_id)
    }
}

impl Drop for VisionWorker {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
