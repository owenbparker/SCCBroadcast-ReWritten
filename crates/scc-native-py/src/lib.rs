//! `scc_native`: the Python extension the current (Python) SCC Broadcast
//! Engine uses for its screen readers' hot paths. Every heavy function runs
//! with the GIL released, so the engine's HTTP servers keep running while a
//! frame is matched, captured or read.
//!
//! See python/INTEGRATION.md for where each function plugs into reader.py.

use std::borrow::Cow;

use numpy::ndarray::{Array2, Array3, ArrayViewD};
use numpy::{
    AllowTypeChange, IntoPyArray, PyArray2, PyArray3, PyArrayLike2, PyArrayLikeDyn, PyReadonlyArrayDyn,
    PyUntypedArrayMethods,
};
use pyo3::create_exception;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use scc_capture::{CaptureError, Rect};
use scc_vision::{Bank, Windows};

create_exception!(
    scc_native,
    WgcUnavailable,
    PyRuntimeError,
    "Windows Graphics Capture can't be used on this PC: capture another way."
);
create_exception!(scc_native, WindowUnavailable, PyRuntimeError, "The window is closed, minimised or has no size.");

fn capture_err(e: CaptureError) -> PyErr {
    match e {
        CaptureError::Unsupported => PyRuntimeError::new_err("Windows only"),
        CaptureError::WgcUnavailable(m) => {
            WgcUnavailable::new_err(format!("Windows Graphics Capture unavailable: {m}"))
        }
        CaptureError::Window(m) => WindowUnavailable::new_err(m),
        CaptureError::Failed(m) => PyRuntimeError::new_err(m),
    }
}

fn ocr_err(e: scc_ocr::OcrError) -> PyErr {
    PyRuntimeError::new_err(e.to_string())
}

fn shape_err(e: scc_vision::ShapeError) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// A view's values in row-major order: borrowed when already contiguous,
/// copied otherwise (call without the GIL).
fn flat<'a, T: Copy>(v: &'a ArrayViewD<'a, T>) -> Cow<'a, [T]> {
    match v.as_slice() {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(v.iter().copied().collect()),
    }
}

/// ((A, O) scores, (A, O) pixels compared).
type Scores<'py> = (Bound<'py, PyArray2<f64>>, Bound<'py, PyArray2<f64>>);

type F64Like<'py> = PyArrayLikeDyn<'py, f64, AllowTypeChange>;

/// The four arrays of a templates() / windows() tuple.
fn four<'py>(obj: &Bound<'py, PyAny>, what: &str) -> PyResult<[PyArrayLike2<'py, f64, AllowTypeChange>; 4]> {
    let t = obj
        .cast::<PyTuple>()
        .map_err(|_| PyValueError::new_err(format!("{what} must be the 4-tuple reader.{what}() returns")))?;
    if t.len() != 4 {
        return Err(PyValueError::new_err(format!("{what} must be a 4-tuple, got {} items", t.len())));
    }
    Ok([t.get_item(0)?.extract()?, t.get_item(1)?.extract()?, t.get_item(2)?.extract()?, t.get_item(3)?.extract()?])
}

fn rows_cols(a: &PyArrayLike2<'_, f64, AllowTypeChange>) -> (usize, usize) {
    let s = a.shape();
    (s[0], s[1])
}

fn out2<'py>(py: Python<'py>, v: Vec<f64>, rows: usize, cols: usize) -> PyResult<Bound<'py, PyArray2<f64>>> {
    Ok(Array2::from_shape_vec((rows, cols), v).map_err(|e| PyValueError::new_err(e.to_string()))?.into_pyarray(py))
}

fn rgb_array<'py>(py: Python<'py>, img: scc_capture::RgbImage) -> PyResult<Bound<'py, PyArray3<u8>>> {
    Ok(Array3::from_shape_vec((img.height, img.width, 3), img.rgb)
        .map_err(|e| PyValueError::new_err(e.to_string()))?
        .into_pyarray(py))
}

/// The package version.
#[pyfunction]
fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// What works on this machine: {"matching", "grab_box", "print_window",
/// "wgc", "wgc_borderless", "ocr", "ocr_language", ...}.
#[pyfunction]
fn capabilities(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let windows = cfg!(windows);
    let (wgc, borderless, ocr, lang, maxdim) = py.detach(|| {
        (
            scc_capture::wgc_supported(),
            scc_capture::wgc_borderless_supported(),
            scc_ocr::available(),
            scc_ocr::engine_language(),
            scc_ocr::max_image_dimension(),
        )
    });
    let d = PyDict::new(py);
    d.set_item("version", env!("CARGO_PKG_VERSION"))?;
    d.set_item("platform", std::env::consts::OS)?;
    d.set_item("matching", true)?;
    d.set_item("grab_box", windows)?;
    d.set_item("print_window", windows)?;
    d.set_item("wgc", wgc)?;
    d.set_item("wgc_borderless", borderless)?;
    d.set_item("ocr", ocr)?;
    d.set_item("ocr_language", lang)?;
    d.set_item("ocr_max_dimension", maxdim)?;
    d.set_item("dxgi", false)?;
    Ok(d)
}

// --- matching -------------------------------------------------------------------

/// reader.templates(rgb, mask), natively: rgb (A, n, 3), mask (A, n) ->
/// (mask, tflat (A, 3n), tsum (A, n), tsq (A, n)), all float64.
#[pyfunction]
fn templates<'py>(py: Python<'py>, rgb: F64Like<'py>, mask: F64Like<'py>) -> PyResult<Bound<'py, PyTuple>> {
    let (a, n) = {
        let s = mask.shape();
        if s.len() != 2 {
            return Err(PyValueError::new_err("mask must be (A, n)"));
        }
        (s[0], s[1])
    };
    let (rv, mv) = (rgb.as_array(), mask.as_array());
    let p = py.detach(|| scc_vision::templates(&flat(&rv), &flat(&mv), a, n)).map_err(shape_err)?;
    PyTuple::new(
        py,
        [out2(py, p.weight, a, n)?, out2(py, p.flat, a, 3 * n)?, out2(py, p.sum, a, n)?, out2(py, p.sq, a, n)?],
    )
}

/// reader.windows(win, inside), natively: win (O, n, 3), inside (O, n) ->
/// (flat (O, 3n), inside, wsum (O, n), wsq (O, n)), all float64.
#[pyfunction]
fn windows<'py>(py: Python<'py>, win: F64Like<'py>, inside: F64Like<'py>) -> PyResult<Bound<'py, PyTuple>> {
    let s = inside.shape();
    if s.len() != 2 {
        return Err(PyValueError::new_err("inside must be (O, n)"));
    }
    let (o, n) = (s[0], s[1]);
    let (wv, iv) = (win.as_array(), inside.as_array());
    let p = py.detach(|| scc_vision::windows(&flat(&wv), &flat(&iv), o, n)).map_err(shape_err)?;
    PyTuple::new(
        py,
        [out2(py, p.flat, o, 3 * n)?, out2(py, p.weight, o, n)?, out2(py, p.sum, o, n)?, out2(py, p.sq, o, n)?],
    )
}

/// reader.ncc_many(win, inside, bank, prepared=None), natively and without
/// the GIL: the same ((A, O) scores, (A, O) pixels compared), float64.
///
/// bank is the tuple reader.templates() (or scc_native.templates()) returns;
/// prepared, if given, the tuple reader.windows() returns (then win and
/// inside are ignored and may be None).
#[pyfunction]
#[pyo3(signature = (win, inside, bank, prepared=None))]
fn ncc_many<'py>(
    py: Python<'py>,
    win: Option<F64Like<'py>>,
    inside: Option<F64Like<'py>>,
    bank: &Bound<'py, PyAny>,
    prepared: Option<&Bound<'py, PyAny>>,
) -> PyResult<Scores<'py>> {
    let [mask, tflat, tsum, tsq] = four(bank, "templates")?;
    let (a, n) = rows_cols(&mask);
    let bank_views = (mask.as_array(), tflat.as_array(), tsum.as_array(), tsq.as_array());

    let prep = match prepared {
        Some(p) if !p.is_none() => Some(four(p, "windows")?),
        _ => None,
    };
    let (scores, counts, o) = if let Some([pflat, pinside, pwsum, pwsq]) = &prep {
        let (o, _) = rows_cols(pinside);
        let views = (pflat.as_array(), pinside.as_array(), pwsum.as_array(), pwsq.as_array());
        let (s, c) = py
            .detach(|| {
                let (m, tf, ts, tq) = (&bank_views.0, &bank_views.1, &bank_views.2, &bank_views.3);
                let (m, tf, ts, tq) = (cow2(m), cow2(tf), cow2(ts), cow2(tq));
                let (wf, wi, ws, wq) = (cow2(&views.0), cow2(&views.1), cow2(&views.2), cow2(&views.3));
                let b = Bank { count: a, n, mask: &m, tflat: &tf, tsum: &ts, tsq: &tq };
                let w = Windows { count: o, n: wi.len() / o.max(1), flat: &wf, inside: &wi, wsum: &ws, wsq: &wq };
                scc_vision::ncc_many(&b, &w)
            })
            .map_err(shape_err)?;
        (s, c, o)
    } else {
        let (win, inside) = match (win, inside) {
            (Some(w), Some(i)) => (w, i),
            _ => return Err(PyValueError::new_err("give win and inside, or prepared")),
        };
        let s = inside.shape();
        if s.len() != 2 {
            return Err(PyValueError::new_err("inside must be (O, n)"));
        }
        let o = s[0];
        let (wv, iv) = (win.as_array(), inside.as_array());
        let (s, c) = py
            .detach(|| {
                let (m, tf, ts, tq) =
                    (cow2(&bank_views.0), cow2(&bank_views.1), cow2(&bank_views.2), cow2(&bank_views.3));
                let (wf, wi) = (flat(&wv), flat(&iv));
                let (ws, wq) = scc_vision::pixel_sums(&wf);
                let b = Bank { count: a, n, mask: &m, tflat: &tf, tsum: &ts, tsq: &tq };
                let w = Windows { count: o, n: wi.len() / o.max(1), flat: &wf, inside: &wi, wsum: &ws, wsq: &wq };
                scc_vision::ncc_many(&b, &w)
            })
            .map_err(shape_err)?;
        (s, c, o)
    };
    Ok((out2(py, scores, a, o)?, out2(py, counts, a, o)?))
}

fn cow2<'a>(v: &'a numpy::ndarray::ArrayView2<'a, f64>) -> Cow<'a, [f64]> {
    match v.as_slice() {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(v.iter().copied().collect()),
    }
}

enum Pixels<'py> {
    U8(PyReadonlyArrayDyn<'py, u8>),
    F32(PyReadonlyArrayDyn<'py, f32>),
    F64(F64Like<'py>),
}

fn pixels<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Pixels<'py>> {
    if let Ok(a) = obj.extract::<PyReadonlyArrayDyn<'py, u8>>() {
        return Ok(Pixels::U8(a));
    }
    if let Ok(a) = obj.extract::<PyReadonlyArrayDyn<'py, f32>>() {
        return Ok(Pixels::F32(a));
    }
    Ok(Pixels::F64(obj.extract()?))
}

fn hwc(shape: &[usize]) -> PyResult<(usize, usize, usize)> {
    match shape {
        [h, w] => Ok((*h, *w, 1)),
        [h, w, c] => Ok((*h, *w, *c)),
        _ => Err(PyValueError::new_err(format!("expected an (H, W) or (H, W, C) picture, got shape {shape:?}"))),
    }
}

thread_local! {
    // Reused window buffers for ncc_patches (a few MB: allocating them fresh
    // each call cost as much as the matching, in page faults).
    static SCRATCH: std::cell::RefCell<scc_vision::Prepared> = std::cell::RefCell::new(scc_vision::Prepared::default());
}

fn patches<T: Copy + Into<f64> + Sync>(
    v: ArrayViewD<'_, T>,
    origins: &[(i64, i64)],
    h: usize,
    w: usize,
    bank: &BankViews<'_>,
    a: usize,
    n: usize,
) -> Result<(Vec<f64>, Vec<f64>), scc_vision::ShapeError> {
    let shape = v.shape().to_vec();
    let (hh, ww, c) = match shape.as_slice() {
        [a, b] => (*a, *b, 1),
        [a, b, c] => (*a, *b, *c),
        _ => (0, 0, 0),
    };
    SCRATCH.with(|cell| {
        let mut wins = cell.borrow_mut();
        scc_vision::windows_from_image_into(&mut wins, &flat(&v), hh, ww, c, origins, h, w)?;
        let (m, tf, ts, tq) = (cow2(&bank.0), cow2(&bank.1), cow2(&bank.2), cow2(&bank.3));
        let b = Bank { count: a, n, mask: &m, tflat: &tf, tsum: &ts, tsq: &tq };
        scc_vision::ncc_many(&b, &wins.as_windows())
    })
}

/// NCC of windows cut straight from a picture against a template bank,
/// without the GIL and without building the windows in numpy.
///
/// image: (H, W) or (H, W, C>=3) uint8/float32/float64 (only the first
/// three channels count); origins: [(y, x), ...] each window's top-left
/// (may hang off the picture: pixels off it don't count, like the padded
/// windows in reader._identify_agent); size: (h, w) of every window (h*w
/// must be the bank's n). Returns ((A, O) scores, (A, O) pixels compared),
/// exactly ncc_many(windows, inside, bank) for those windows.
#[pyfunction]
fn ncc_patches<'py>(
    py: Python<'py>,
    image: &Bound<'py, PyAny>,
    origins: Vec<(i64, i64)>,
    size: (usize, usize),
    bank: &Bound<'py, PyAny>,
) -> PyResult<Scores<'py>> {
    let [mask, tflat, tsum, tsq] = four(bank, "templates")?;
    let (a, n) = rows_cols(&mask);
    let (h, w) = size;
    if h * w != n {
        return Err(PyValueError::new_err(format!("size {h}x{w} isn't the templates' {n} pixels")));
    }
    let img = pixels(image)?;
    let shape = match &img {
        Pixels::U8(x) => x.shape().to_vec(),
        Pixels::F32(x) => x.shape().to_vec(),
        Pixels::F64(x) => x.shape().to_vec(),
    };
    hwc(&shape)?;
    let bank_views = (mask.as_array(), tflat.as_array(), tsum.as_array(), tsq.as_array());
    let o = origins.len();
    let (s, c) = match &img {
        Pixels::U8(x) => {
            let v = x.as_array();
            py.detach(|| patches(v, &origins, h, w, &bank_views, a, n))
        }
        Pixels::F32(x) => {
            let v = x.as_array();
            py.detach(|| patches(v, &origins, h, w, &bank_views, a, n))
        }
        Pixels::F64(x) => {
            let v = x.as_array();
            py.detach(|| patches(v, &origins, h, w, &bank_views, a, n))
        }
    }
    .map_err(shape_err)?;
    Ok((out2(py, s, a, o)?, out2(py, c, a, o)?))
}

type BankViews<'a> = (
    numpy::ndarray::ArrayView2<'a, f64>,
    numpy::ndarray::ArrayView2<'a, f64>,
    numpy::ndarray::ArrayView2<'a, f64>,
    numpy::ndarray::ArrayView2<'a, f64>,
);

/// Packed BGRX/BGRA bytes (a GDI/PrintWindow/DXGI buffer) to an (h, w, 3)
/// RGB uint8 array, optionally only box = (x, y, w, h) of it (off-picture
/// parts black). stride defaults to width * 4.
#[pyfunction]
#[pyo3(signature = (data, width, height, stride=None, r#box=None))]
fn bgrx_to_rgb<'py>(
    py: Python<'py>,
    data: &[u8],
    width: usize,
    height: usize,
    stride: Option<usize>,
    r#box: Option<(i64, i64, i64, i64)>,
) -> PyResult<Bound<'py, PyArray3<u8>>> {
    let stride = stride.unwrap_or(width * 4);
    if height > 0 && data.len() < stride * (height - 1) + width * 4 {
        return Err(PyValueError::new_err(format!(
            "{} bytes is too few for {width}x{height} (stride {stride})",
            data.len()
        )));
    }
    let (x, y, w, h) = r#box.unwrap_or((0, 0, width as i64, height as i64));
    let rgb = py.detach(|| scc_vision::bgrx_to_rgb(data, width, height, stride, Rect::new(x, y, w, h)));
    rgb_array(py, scc_capture::RgbImage { width: w.max(0) as usize, height: h.max(0) as usize, rgb })
}

// --- capture ----------------------------------------------------------------------

/// The desktop area (left, top, right, bottom) in real pixels, as an
/// (h, w, 3) RGB uint8 array (GDI BitBlt of just that area).
#[pyfunction]
fn grab_box(py: Python<'_>, left: i32, top: i32, right: i32, bottom: i32) -> PyResult<Bound<'_, PyArray3<u8>>> {
    let img = py.detach(|| scc_capture::grab_box(left, top, right, bottom)).map_err(capture_err)?;
    rgb_array(py, img)
}

/// The window's client area as Windows composes it (PrintWindow with
/// PW_RENDERFULLCONTENT; works while it is covered), or None if that came
/// back black.
#[pyfunction]
fn print_window(py: Python<'_>, hwnd: isize) -> PyResult<Option<Bound<'_, PyArray3<u8>>>> {
    let img = py.detach(|| scc_capture::print_window(hwnd)).map_err(capture_err)?;
    img.map(|i| rgb_array(py, i)).transpose()
}

/// Regions of a window's newest frame through Windows Graphics Capture:
/// regions = [(x, y, w, h), ...] in client-area pixels (real pixels).
/// Returns ([(h, w, 3) RGB uint8 arrays, in order], (client_width,
/// client_height)). Parts of a region outside the window come out black.
///
/// A capture is kept running per window (start: up to timeout_ms for the
/// first frame). Raises WgcUnavailable when WGC can't be used (fall back to
/// another capture), WindowUnavailable when the window is closed/minimised.
#[pyfunction]
#[pyo3(signature = (hwnd, regions, timeout_ms=1000))]
#[allow(clippy::type_complexity)]
fn grab_window<'py>(
    py: Python<'py>,
    hwnd: isize,
    regions: Vec<(i64, i64, i64, i64)>,
    timeout_ms: u32,
) -> PyResult<(Vec<Bound<'py, PyArray3<u8>>>, (usize, usize))> {
    let rects: Vec<Rect> = regions.iter().map(|&(x, y, w, h)| Rect::new(x, y, w, h)).collect();
    let got = py.detach(|| scc_capture::grab_window(hwnd, Some(&rects), timeout_ms)).map_err(capture_err)?;
    let size = (got.client_width, got.client_height);
    let arrays = got.regions.into_iter().map(|i| rgb_array(py, i)).collect::<PyResult<Vec<_>>>()?;
    Ok((arrays, size))
}

/// The window's whole client area through Windows Graphics Capture, as an
/// (h, w, 3) RGB uint8 array. (See grab_window.)
#[pyfunction]
#[pyo3(signature = (hwnd, timeout_ms=1000))]
fn grab_window_full(py: Python<'_>, hwnd: isize, timeout_ms: u32) -> PyResult<Bound<'_, PyArray3<u8>>> {
    let got = py.detach(|| scc_capture::grab_window(hwnd, None, timeout_ms)).map_err(capture_err)?;
    let img = got.regions.into_iter().next().unwrap_or_default();
    rgb_array(py, img)
}

/// Stop capturing a window (True if it was being captured).
#[pyfunction]
fn release_window(py: Python<'_>, hwnd: isize) -> bool {
    py.detach(|| scc_capture::release_window(hwnd))
}

/// Stop every window capture; returns how many there were.
#[pyfunction]
fn release_all(py: Python<'_>) -> usize {
    py.detach(scc_capture::release_all)
}

// --- OCR --------------------------------------------------------------------------

/// Words in a picture with Windows' text recognition: image is an (H, W)
/// grey or (H, W, 3/4) RGB(A) uint8 array. Returns [(text, x_centre,
/// y_centre), ...] in the picture's pixels, like reader.WindowsOcr._words.
#[pyfunction]
fn ocr_words<'py>(py: Python<'py>, image: PyReadonlyArrayDyn<'py, u8>) -> PyResult<Vec<(String, f64, f64)>> {
    let (h, w, c) = hwc(image.shape())?;
    let v: ArrayViewD<'_, u8> = image.as_array();
    py.detach(|| {
        let data = flat(&v);
        scc_ocr::words(&data, w, h, c, w * c)
    })
    .map_err(ocr_err)
}

/// Can Windows text recognition be used here?
#[pyfunction]
fn ocr_available(py: Python<'_>) -> bool {
    py.detach(scc_ocr::available)
}

#[pymodule]
fn scc_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("WgcUnavailable", py.get_type::<WgcUnavailable>())?;
    m.add("WindowUnavailable", py.get_type::<WindowUnavailable>())?;
    m.add_function(wrap_pyfunction!(version, m)?)?;
    m.add_function(wrap_pyfunction!(capabilities, m)?)?;
    m.add_function(wrap_pyfunction!(templates, m)?)?;
    m.add_function(wrap_pyfunction!(windows, m)?)?;
    m.add_function(wrap_pyfunction!(ncc_many, m)?)?;
    m.add_function(wrap_pyfunction!(ncc_patches, m)?)?;
    m.add_function(wrap_pyfunction!(bgrx_to_rgb, m)?)?;
    m.add_function(wrap_pyfunction!(grab_box, m)?)?;
    m.add_function(wrap_pyfunction!(print_window, m)?)?;
    m.add_function(wrap_pyfunction!(grab_window, m)?)?;
    m.add_function(wrap_pyfunction!(grab_window_full, m)?)?;
    m.add_function(wrap_pyfunction!(release_window, m)?)?;
    m.add_function(wrap_pyfunction!(release_all, m)?)?;
    m.add_function(wrap_pyfunction!(ocr_words, m)?)?;
    m.add_function(wrap_pyfunction!(ocr_available, m)?)?;
    Ok(())
}
