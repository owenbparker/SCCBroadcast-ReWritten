use super::{Line, OcrError, Result, Word, WordBox};
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::sync::Once;

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::CoIncrementMTAUsage;

fn ensure_apartment() {
    thread_local! { static DONE: Once = const { Once::new() }; }
    // Keep the process's implicit multithreaded apartment alive, so WinRT
    // works on a thread nobody initialised COM on, WITHOUT putting the
    // calling thread itself in an apartment: Python code on the same thread
    // may still CoInitialize it as single-threaded later (comtypes, which
    // dxcam imports, does on import and fails if the thread were already MTA:
    // "Cannot change thread mode after it is set").
    DONE.with(|once| {
        once.call_once(|| unsafe {
            let _ = CoIncrementMTAUsage();
        })
    });
}

thread_local! {
    // One engine per thread (OcrEngine is agile, but recognitions running at
    // once on one engine aren't documented as safe; an engine is cheap).
    // Never released: a thread-local's destructor runs at thread or process
    // exit, when releasing a WinRT object can crash the process (the app's
    // smoke test ended with 0xC0000409 after it had passed). The reader's
    // threads live as long as the app, so nothing builds up.
    static ENGINE: RefCell<Option<ManuallyDrop<OcrEngine>>> = const { RefCell::new(None) };
}

fn create() -> Result<OcrEngine> {
    ensure_apartment();
    let en = Language::CreateLanguage(&HSTRING::from("en-US")).ok();
    if let Some(engine) = en.and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok()) {
        return Ok(engine);
    }
    OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| OcrError::NoEngine("Windows text recognition isn't installed for any of your languages".into()))
}

fn with_engine<T>(f: impl FnOnce(&OcrEngine) -> Result<T>) -> Result<T> {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(ManuallyDrop::new(create()?));
        }
        f(slot.as_ref().expect("engine"))
    })
}

fn failed(what: &str, e: windows::core::Error) -> OcrError {
    OcrError::Failed(format!("{what}: {e}"))
}

/// Words in a picture: `pixels` is (height, width, channels) rows `stride`
/// bytes apart, channels 1 (grey), 2 (grey + alpha), 3 (RGB) or 4 (RGBA).
pub fn words(pixels: &[u8], width: usize, height: usize, channels: usize, stride: usize) -> Result<Vec<Word>> {
    Ok(word_boxes(pixels, width, height, channels, stride)?
        .into_iter()
        .map(|(text, x, y, w, h)| (text, x + w / 2.0, y + h / 2.0))
        .collect())
}

/// Words in a picture with their bounding boxes (`(text, x, y, width,
/// height)`, what Python's `WindowsOcr.words` gives).
pub fn word_boxes(pixels: &[u8], width: usize, height: usize, channels: usize, stride: usize) -> Result<Vec<WordBox>> {
    Ok(lines(pixels, width, height, channels, stride)?.into_iter().flat_map(|(_, words)| words).collect())
}

/// The lines of text in a picture, each with its words and their boxes
/// (Python's `OcrResult.lines`: `line.text`, `line.words`).
pub fn lines(pixels: &[u8], width: usize, height: usize, channels: usize, stride: usize) -> Result<Vec<Line>> {
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }
    if !(1..=4).contains(&channels)
        || stride < width * channels
        || pixels.len() < stride * (height - 1) + width * channels
    {
        return Err(OcrError::Failed(format!(
            "bad picture: {width}x{height}x{channels}, stride {stride}, {} bytes",
            pixels.len()
        )));
    }
    let bgra = scc_vision::to_bgra(pixels, width, height, channels, stride);
    with_engine(|engine| {
        let writer = DataWriter::new().map_err(|e| failed("DataWriter", e))?;
        writer.WriteBytes(&bgra).map_err(|e| failed("WriteBytes", e))?;
        let buffer = writer.DetachBuffer().map_err(|e| failed("DetachBuffer", e))?;
        let bitmap =
            SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, width as i32, height as i32)
                .map_err(|e| failed("SoftwareBitmap", e))?;
        let result =
            engine.RecognizeAsync(&bitmap).and_then(|op| op.join()).map_err(|e| failed("RecognizeAsync", e))?;
        let mut out = Vec::new();
        for line in result.Lines().map_err(|e| failed("Lines", e))? {
            let mut words = Vec::new();
            for word in line.Words().map_err(|e| failed("Words", e))? {
                let r = word.BoundingRect().map_err(|e| failed("BoundingRect", e))?;
                let text = word.Text().map_err(|e| failed("Text", e))?.to_string_lossy();
                words.push((text, r.X as f64, r.Y as f64, r.Width as f64, r.Height as f64));
            }
            let text = line.Text().map_err(|e| failed("Text", e))?.to_string_lossy();
            out.push((text, words));
        }
        Ok(out)
    })
}

/// Is Windows text recognition usable here?
pub fn available() -> bool {
    with_engine(|_| Ok(())).is_ok()
}

/// The language tag of the recogniser in use (e.g. "en-US").
pub fn engine_language() -> Option<String> {
    with_engine(|e| {
        e.RecognizerLanguage()
            .and_then(|l| l.LanguageTag())
            .map(|t| t.to_string_lossy())
            .map_err(|e| failed("RecognizerLanguage", e))
    })
    .ok()
}

/// The biggest width or height the recogniser takes.
pub fn max_image_dimension() -> Option<u32> {
    ensure_apartment();
    OcrEngine::MaxImageDimension().ok()
}
