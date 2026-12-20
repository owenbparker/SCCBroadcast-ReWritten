//! Text recognition with Windows' built-in OCR (Windows.Media.Ocr), the same
//! engine and output as `reader.WindowsOcr` in the Python app.
//!
//! On other operating systems every function returns [`OcrError::Unsupported`].

/// A recognised word and the centre of its bounding box, in the picture's
/// pixels: `(text, x_centre, y_centre)`.
pub type Word = (String, f64, f64);

/// A recognised word and its bounding box: `(text, x, y, width, height)`.
pub type WordBox = (String, f64, f64, f64, f64);

/// A recognised line: its text (Windows' `OcrLine.Text`) and its words.
pub type Line = (String, Vec<WordBox>);

#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("Windows only")]
    Unsupported,
    /// No recogniser for en-US or any of the user's languages.
    #[error("{0}")]
    NoEngine(String),
    #[error("{0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, OcrError>;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{available, engine_language, lines, max_image_dimension, word_boxes, words};

#[cfg(not(windows))]
mod other {
    use super::*;

    /// Words in a picture: `pixels` is (height, width, channels) rows
    /// `stride` bytes apart, channels 1 (grey), 3 (RGB) or 4 (RGBA).
    pub fn words(_pixels: &[u8], _width: usize, _height: usize, _channels: usize, _stride: usize) -> Result<Vec<Word>> {
        Err(OcrError::Unsupported)
    }
    /// Words with their bounding boxes: `(text, x, y, width, height)`.
    pub fn word_boxes(_pixels: &[u8], _width: usize, _height: usize, _channels: usize, _stride: usize) -> Result<Vec<WordBox>> {
        Err(OcrError::Unsupported)
    }
    /// The lines of text, each with its words.
    pub fn lines(_pixels: &[u8], _width: usize, _height: usize, _channels: usize, _stride: usize) -> Result<Vec<Line>> {
        Err(OcrError::Unsupported)
    }
    pub fn available() -> bool {
        false
    }
    pub fn engine_language() -> Option<String> {
        None
    }
    pub fn max_image_dimension() -> Option<u32> {
        None
    }
}

#[cfg(not(windows))]
pub use other::*;
