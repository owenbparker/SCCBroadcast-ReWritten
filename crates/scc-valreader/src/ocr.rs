//! Port of `reader.WindowsOcr`: text recognition through Windows.Media.Ocr
//! (crates/scc-ocr), remembering the last pieces of text read by their
//! pixels. The reader takes any [`Ocr`], so tests and the parity harness
//! give it recorded answers.

use crate::pil::Image;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

/// A recognised word and the centre of its box: (text, x, y) in the
/// picture's pixels.
pub type Word = (String, f64, f64);

/// What the reader needs from text recognition (`ocr.words(image)`).
pub trait Ocr: Send + Sync {
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>>;
}

impl<T: Ocr + ?Sized> Ocr for Arc<T> {
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>> {
        (**self).words(image)
    }
}

type MemoKey = (crate::pil::Mode, (usize, usize), Vec<u8>);

/// Windows' built-in text recognition (en-US, else the user's languages).
pub struct WindowsOcr {
    memo: Mutex<VecDeque<(MemoKey, Vec<Word>)>>,
    recognise: Recogniser,
}

/// What reads the pixels (Windows' recogniser; another in tests).
pub type Recogniser = Box<dyn Fn(&Image) -> anyhow::Result<Vec<Word>> + Send + Sync>;

fn windows_words(image: &Image) -> anyhow::Result<Vec<Word>> {
    Ok(scc_ocr::words(&image.data, image.width, image.height, image.channels(), image.width * image.channels())?)
}

impl WindowsOcr {
    /// The last pieces of text read, by their pixels.
    pub const MEMO: usize = 48;

    /// Err with the Python app's words when there's no recogniser.
    pub fn new() -> anyhow::Result<WindowsOcr> {
        if !scc_ocr::available() {
            anyhow::bail!("Windows text recognition isn't installed for any of your languages");
        }
        Ok(WindowsOcr { memo: Mutex::new(VecDeque::new()), recognise: Box::new(windows_words) })
    }

    /// The same memory and timing round another recogniser (tests).
    pub fn with_recogniser(recognise: Recogniser) -> WindowsOcr {
        WindowsOcr { memo: Mutex::new(VecDeque::new()), recognise }
    }
}

impl Ocr for WindowsOcr {
    /// [(text, x_centre, y_centre)] in the image's pixels. The same pixels
    /// read again give the text read then.
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>> {
        let times = crate::times();
        {
            let memo = self.memo.lock();
            if let Some((_, done)) = memo.iter().find(|(k, _)| k.0 == image.mode && k.1 == image.size() && k.2 == image.data) {
                times.add("ocr.remembered", 0.0);
                return Ok(done.clone());
            }
        }
        let out = times.time("ocr", || (self.recognise)(image))?;
        let mut memo = self.memo.lock();
        if memo.len() >= Self::MEMO {
            memo.pop_front();
        }
        memo.push_back(((image.mode, image.size(), image.data.clone()), out.clone()));
        Ok(out)
    }
}
