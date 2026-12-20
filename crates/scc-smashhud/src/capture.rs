//! Port of apps/smashhud/smashhud/capture.py: where the game's picture comes
//! from (Windows): a capture card or virtual camera (OBS Virtual Camera,
//! vMix's External output), a window (a projector or multiview), or a whole
//! screen. Each gives RGB frames.
//!
//! A capture card can usually only be opened by one program: if vMix or OBS
//! already uses it, point the reader at their virtual camera or a projector
//! window instead.
//!
//! The Python opens capture devices with OpenCV (DirectShow); here they're
//! read with Media Foundation (the same devices, in the same order, asked
//! for 1080p and turned into RGB by Windows' own video processor). Elsewhere
//! than Windows no device opens (as OpenCV finds none on a PC without one).

use crate::py::repr_str;
use parking_lot::Mutex;
use scc_capture::RgbImage;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Value};

/// `sources()`: what can be read: {"devices": [{index, label}], "windows": [titles], "screens": [labels]}.
pub fn sources() -> Value {
    json!({"devices": devices(6), "windows": windows(), "screens": screens()})
}

/// `devices(most)`: capture devices by number: the ones that open and give a picture.
pub fn devices(most: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for i in 0..most {
        if let Ok(dev) = mf::Device::open(i) {
            out.push(json!({"index": i, "label": format!("Capture device {} ({}x{})", i + 1, dev.width, dev.height)}));
        }
    }
    out
}

/// `windows()`: the titles of the visible windows (not minimised).
pub fn windows() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible};
        unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
            let found = &mut *(data.0 as *mut Vec<String>);
            let n = GetWindowTextLengthW(h);
            if n > 0 && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                let mut buf = vec![0u16; n as usize + 1];
                let got = GetWindowTextW(h, &mut buf);
                let title = String::from_utf16_lossy(&buf[..got.max(0) as usize]);
                let title = title.trim().to_string();
                if !title.is_empty() && !found.contains(&title) && title != "Program Manager" {
                    found.push(title);
                }
            }
            BOOL(1)
        }
        let mut found: Vec<String> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
        }
        found
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// `monitors()`: each screen's (x, y, width, height), the main screen first.
pub fn monitors() -> Vec<(i32, i32, i32, i32)> {
    scc_shared::screengrab::monitors()
}

/// `screens()`.
pub fn screens() -> Vec<String> {
    monitors().iter().enumerate().map(|(i, (_x, _y, w, h))| format!("Screen {} ({}x{})", i + 1, w, h)).collect()
}

/// `Source`: frames from one source: grab() -> (RGB picture, None) or (None, reason).
pub struct Source {
    pub spec: Value,
    pub kind: Value,
    cap: Mutex<Option<mf::Device>>,
    log: Option<std::sync::Arc<scc_core::log::Log>>,
}

impl Source {
    pub fn new(spec: &Value, log: Option<std::sync::Arc<scc_core::log::Log>>) -> Source {
        let spec = if spec.is_object() { spec.clone() } else { json!({}) };
        let kind = spec.get("kind").filter(|k| truthy(k)).cloned().unwrap_or(json!("device"));
        Source { spec, kind, cap: Mutex::new(None), log }
    }

    /// `grab()`: real pixels on every screen, whatever its scaling.
    pub fn grab(&self) -> Result<RgbImage, String> {
        let mut cap = self.cap.lock();
        scc_shared::dpi::real_pixels(|| match self.kind.as_str() {
            Some("device") => self.device(&mut cap),
            Some("window") => self.window(),
            Some("screen") => self.screen(),
            _ => Err(format!("unknown source {}", match &self.kind {
                Value::String(s) => repr_str(s),
                other => py_str(other),
            })),
        })
    }

    /// `close()`.
    pub fn close(&self) {
        *self.cap.lock() = None;
    }

    fn index(&self, key: &str) -> Result<i64, String> {
        let v = self.spec.get(key).cloned().unwrap_or(Value::Null);
        if !truthy(&v) {
            return Ok(0);
        }
        crate::py::to_int(&v).map_err(|e| format!("couldn't read the picture ({})", e))
    }

    fn device(&self, cap: &mut Option<mf::Device>) -> Result<RgbImage, String> {
        let index = self.index("index")?;
        if cap.is_none() {
            // Ask for 1080p; the device gives what it can.
            match usize::try_from(index).ok().map(mf::Device::open) {
                Some(Ok(dev)) => *cap = Some(dev),
                _ => {
                    return Err(format!(
                        "capture device {} won't open (is vMix or OBS using it? Use their virtual camera or a projector window instead)",
                        index + 1
                    ))
                }
            }
            if let Some(l) = &self.log {
                l.info(format!("Reading capture device {}", index + 1));
            }
        }
        match cap.as_mut().and_then(|d| d.read()) {
            Some(img) => Ok(img),
            None => {
                *cap = None;
                Err(format!("capture device {} gave no picture", index + 1))
            }
        }
    }

    fn window(&self) -> Result<RgbImage, String> {
        let title = self.spec.get("window").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let title = title.trim().to_string();
        if title.is_empty() {
            return Err("pick a window to read".into());
        }
        #[cfg(not(windows))]
        {
            Err("windows can only be read on Windows".into())
        }
        #[cfg(windows)]
        {
            use windows::core::HSTRING;
            use windows::Win32::Foundation::{POINT, RECT};
            use windows::Win32::Graphics::Gdi::ClientToScreen;
            use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect, IsIconic};
            let hwnd = match unsafe { FindWindowW(None, &HSTRING::from(title.as_str())) } {
                Ok(h) if !h.0.is_null() => h,
                _ => return Err(format!("window \"{}\" not found", title)),
            };
            if unsafe { IsIconic(hwnd).as_bool() } {
                return Err(format!("\"{}\" is minimised", title));
            }
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            let (width, height) = (rect.right, rect.bottom);
            if width < 200 || height < 120 {
                return Err(format!("\"{}\" is too small", title));
            }
            if let Ok(Some(img)) = scc_capture::print_window(hwnd.0 as isize) {
                return Ok(img);
            }
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                let _ = ClientToScreen(hwnd, &mut pt);
            }
            scc_capture::grab_box(pt.x, pt.y, pt.x + width, pt.y + height).map_err(|e| format!("couldn't read the picture ({})", e))
        }
    }

    fn screen(&self) -> Result<RgbImage, String> {
        let mons = monitors();
        if mons.is_empty() {
            return Err("no screens found".into());
        }
        let i = self.index("screen")?;
        let (x, y, w, h) = if i >= 0 && (i as usize) < mons.len() {
            mons[i as usize]
        } else if i < 0 && ((-i) as usize) <= mons.len() {
            mons[mons.len() - (-i) as usize] // (Python's mons[-1])
        } else {
            mons[0]
        };
        scc_capture::grab_box(x, y, x + w, y + h).map_err(|e| format!("couldn't read the picture ({})", e))
    }
}

/// Capture devices through Media Foundation.
#[cfg(windows)]
mod mf {
    use scc_capture::RgbImage;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

    pub struct Device {
        reader: IMFSourceReader,
        source: IMFMediaSource,
        pub width: usize,
        pub height: usize,
        stride: i32,
    }

    // SAFETY: Media Foundation's source reader and media source are
    // free-threaded; the Device is only used behind the Source's lock.
    unsafe impl Send for Device {}

    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    fn startup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        ONCE.call_once(|| unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        });
    }

    /// The video capture devices' activation objects, in Windows' order.
    fn activates() -> windows::core::Result<Vec<IMFActivate>> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
            attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            MFEnumDeviceSources(&attrs, &mut list, &mut n)?;
            let mut out = Vec::new();
            for i in 0..n as usize {
                if let Some(a) = (*list.add(i)).take() {
                    out.push(a);
                }
            }
            if !list.is_null() {
                CoTaskMemFree(Some(list as *const _));
            }
            Ok(out)
        }
    }

    fn size_of(t: &IMFMediaType) -> (usize, usize) {
        let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        ((v >> 32) as usize, (v & 0xffff_ffff) as usize)
    }

    impl Device {
        /// The device number `index`, opened (asked for 1920x1080), giving RGB.
        pub fn open(index: usize) -> Result<Device, String> {
            startup();
            let list = activates().map_err(|e| e.to_string())?;
            let act = list.get(index).ok_or_else(|| "no such device".to_string())?;
            unsafe {
                let source: IMFMediaSource = act.ActivateObject().map_err(|e| e.to_string())?;
                let made = (|| -> windows::core::Result<Device> {
                    let mut attrs: Option<IMFAttributes> = None;
                    MFCreateAttributes(&mut attrs, 1)?;
                    let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
                    attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
                    let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)?;
                    // (1080p when the device has it: its first 1920x1080 type)
                    let mut i = 0;
                    while let Ok(t) = reader.GetNativeMediaType(STREAM, i) {
                        if size_of(&t) == (1920, 1080) {
                            let _ = reader.SetCurrentMediaType(STREAM, None, &t);
                            break;
                        }
                        i += 1;
                    }
                    let rgb = MFCreateMediaType()?;
                    rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                    reader.SetCurrentMediaType(STREAM, None, &rgb)?;
                    let _ = reader.SetStreamSelection(STREAM, true);
                    let cur = reader.GetCurrentMediaType(STREAM)?;
                    let (width, height) = size_of(&cur);
                    let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((width * 4) as i32);
                    Ok(Device { reader, source: source.clone(), width, height, stride })
                })();
                match made {
                    Ok(d) if d.width > 0 && d.height > 0 => Ok(d),
                    Ok(_) => {
                        let _ = source.Shutdown();
                        Err("no picture size".into())
                    }
                    Err(e) => {
                        let _ = source.Shutdown();
                        Err(e.to_string())
                    }
                }
            }
        }

        /// The next frame (BGRX -> RGB), or None.
        pub fn read(&mut self) -> Option<RgbImage> {
            unsafe {
                // (a few tries: the first reads after opening can be stream ticks without a sample)
                for _ in 0..20 {
                    let mut flags = 0u32;
                    let mut sample: Option<IMFSample> = None;
                    self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)).ok()?;
                    if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 | MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                        return None;
                    }
                    if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                        if let Ok(cur) = self.reader.GetCurrentMediaType(STREAM) {
                            let (w, h) = size_of(&cur);
                            self.width = w;
                            self.height = h;
                            self.stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((w * 4) as i32);
                        }
                    }
                    let Some(sample) = sample else { continue };
                    let buf = sample.ConvertToContiguousBuffer().ok()?;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut len = 0u32;
                    buf.Lock(&mut ptr, None, Some(&mut len)).ok()?;
                    let (w, h) = (self.width, self.height);
                    let row = self.stride.unsigned_abs() as usize;
                    let out = if ptr.is_null() || row < w * 4 || (len as usize) < row * h {
                        None
                    } else {
                        let data = std::slice::from_raw_parts(ptr, len as usize);
                        let mut img = RgbImage::black(w, h);
                        for y in 0..h {
                            let sy = if self.stride < 0 { h - 1 - y } else { y };
                            let src = &data[sy * row..sy * row + w * 4];
                            let dst = &mut img.rgb[y * w * 3..(y + 1) * w * 3];
                            for (d, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                                d[0] = s[2];
                                d[1] = s[1];
                                d[2] = s[0];
                            }
                        }
                        Some(img)
                    };
                    let _ = buf.Unlock();
                    return out;
                }
                None
            }
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            unsafe {
                let _ = self.source.Shutdown();
            }
        }
    }
}

/// No capture devices off Windows.
#[cfg(not(windows))]
mod mf {
    use scc_capture::RgbImage;

    pub struct Device {
        pub width: usize,
        pub height: usize,
    }

    impl Device {
        pub fn open(_index: usize) -> Result<Device, String> {
            Err("no capture devices".into())
        }
        pub fn read(&mut self) -> Option<RgbImage> {
            None
        }
    }
}
