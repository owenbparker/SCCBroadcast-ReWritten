//! The Windows implementation (GDI, PrintWindow, Windows Graphics Capture).

use super::{CaptureError, Rect, Result, RgbImage, WindowGrab};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use windows::core::{IInspectable, Interface, HSTRING};
use windows::Foundation::Metadata::ApiInformation;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{
    BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsWindow};

/// PW_CLIENTONLY | PW_RENDERFULLCONTENT (DirectX games come out too).
const PW_CLIENT_FULL: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(1 | 2);
const MAX_SESSIONS: usize = 8;

fn failed(what: &str, e: windows::core::Error) -> CaptureError {
    CaptureError::Failed(format!("{what}: {e}"))
}

fn no_wgc(what: &str, e: windows::core::Error) -> CaptureError {
    CaptureError::WgcUnavailable(format!("{what}: {e}"))
}

// --- real pixels --------------------------------------------------------------

/// This thread per-monitor DPI aware while alive (so window positions, sizes
/// and screen copies are all real pixels on every screen), then put back.
struct RealPixels(DPI_AWARENESS_CONTEXT);

impl RealPixels {
    fn new() -> Self {
        unsafe {
            let mut old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if old.0.is_null() {
                old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            }
            RealPixels(old)
        }
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut c_void)
}

fn header(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A 32-bit top-down DIB section selected into a memory DC; `copy` fills
/// it, then its pixels come back as RGB. Everything is freed on return.
unsafe fn with_dib(
    reference: Option<HDC>,
    width: i32,
    height: i32,
    copy: impl FnOnce(HDC) -> Result<bool>,
) -> Result<Option<RgbImage>> {
    let dc = CreateCompatibleDC(reference);
    if dc.is_invalid() {
        return Err(CaptureError::Failed("CreateCompatibleDC failed".into()));
    }
    let info = header(width, height);
    let mut bits: *mut c_void = std::ptr::null_mut();
    let out = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        Err(e) => Err(failed("CreateDIBSection", e)),
        Ok(bitmap) => {
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            let got = copy(dc).map(|ok| {
                ok.then(|| {
                    let _ = GdiFlush();
                    let (w, h) = (width as usize, height as usize);
                    let src = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
                    RgbImage {
                        width: w,
                        height: h,
                        rgb: scc_vision::bgrx_to_rgb(src, w, h, w * 4, Rect::new(0, 0, w as i64, h as i64)),
                    }
                })
            });
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            got
        }
    };
    let _ = DeleteDC(dc);
    out
}

/// The desktop area (left, top, right, bottom), real pixels, as RGB.
pub fn grab_box(left: i32, top: i32, right: i32, bottom: i32) -> Result<RgbImage> {
    let (width, height) = (right - left, bottom - top);
    if width <= 0 || height <= 0 {
        return Err(CaptureError::Failed(format!("empty box ({left}, {top}, {right}, {bottom})")));
    }
    let _dpi = RealPixels::new();
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(CaptureError::Failed("GetDC(screen) failed".into()));
        }
        let out = with_dib(Some(screen), width, height, |dc| {
            BitBlt(dc, 0, 0, width, height, Some(screen), left, top, SRCCOPY).map_err(|e| failed("BitBlt", e))?;
            Ok(true)
        });
        ReleaseDC(None, screen);
        out?.ok_or_else(|| CaptureError::Failed("screen copy failed".into()))
    }
}

fn client_area(h: HWND) -> Result<(POINT, i32, i32)> {
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return Err(CaptureError::Window("The window is closed".into()));
        }
        if IsIconic(h).as_bool() {
            return Err(CaptureError::Window("The window is minimised".into()));
        }
        let mut rect = RECT::default();
        GetClientRect(h, &mut rect).map_err(|e| failed("GetClientRect", e))?;
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(h, &mut origin).as_bool() {
            return Err(CaptureError::Failed("ClientToScreen failed".into()));
        }
        if rect.right <= 0 || rect.bottom <= 0 {
            return Err(CaptureError::Window("The window has no size".into()));
        }
        Ok((origin, rect.right, rect.bottom))
    }
}

/// The window's client area as Windows composes it (works while covered), or
/// None when that came back black (no picture).
pub fn print_window(window: isize) -> Result<Option<RgbImage>> {
    let _dpi = RealPixels::new();
    let h = hwnd(window);
    let (_, width, height) = client_area(h)?;
    let image = unsafe { with_dib(None, width, height, |dc| Ok(PrintWindow(h, dc, PW_CLIENT_FULL).as_bool()))? };
    Ok(image.filter(|img| !scc_vision::is_black(&img.rgb, img.width, img.height)))
}

// --- Windows Graphics Capture --------------------------------------------------

fn ensure_mta() {
    static MTA: Once = Once::new();
    // The process's multithreaded apartment kept alive, so WinRT works from
    // any thread (Python's threads don't initialise COM).
    MTA.call_once(|| unsafe {
        let _ = CoIncrementMTAUsage();
    });
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    d3d: IDirect3DDevice,
}

/// The newest frame the window has sent, kept (not copied) until a newer one
/// arrives: the pool's other buffer stays free for Windows to draw into.
struct Latest {
    frame: Option<Direct3D11CaptureFrame>,
    texture: Option<ID3D11Texture2D>,
    content: (i32, i32),
    pool_size: (i32, i32),
    at: Instant,
}

struct Session {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    latest: Arc<Mutex<Latest>>,
    closed: Arc<AtomicBool>,
    used: Instant,
}

impl Session {
    fn close(self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
        if let Ok(mut l) = self.latest.lock() {
            if let Some(f) = l.frame.take() {
                let _ = f.Close();
            }
            l.texture = None;
        }
        drop(self.item);
    }
}

#[derive(Default)]
struct State {
    gpu: Option<Gpu>,
    sessions: HashMap<isize, Session>,
    staging: HashMap<(u32, u32, usize), ID3D11Texture2D>,
}

// SAFETY: every Direct3D / WinRT object in here is only used with the STATE
// lock held (the device is also multithread-protected for the capture
// threads); WinRT capture objects are agile.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

fn create_gpu() -> Result<Gpu> {
    unsafe {
        let mut last = None;
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            match make_device(driver) {
                Ok(gpu) => return Ok(gpu),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| CaptureError::WgcUnavailable("no Direct3D 11 device".into())))
    }
}

unsafe fn make_device(driver: D3D_DRIVER_TYPE) -> Result<Gpu> {
    let mut device = None;
    let mut context = None;
    D3D11CreateDevice(
        None::<&IDXGIAdapter>,
        driver,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )
    .map_err(|e| no_wgc("D3D11CreateDevice", e))?;
    let device: ID3D11Device = device.ok_or_else(|| CaptureError::WgcUnavailable("no Direct3D 11 device".into()))?;
    let context = context.ok_or_else(|| CaptureError::WgcUnavailable("no Direct3D 11 context".into()))?;
    if let Ok(mt) = context.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }
    let dxgi: IDXGIDevice = device.cast().map_err(|e| no_wgc("IDXGIDevice", e))?;
    let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
        .and_then(|i| i.cast())
        .map_err(|e| no_wgc("CreateDirect3D11DeviceFromDXGIDevice", e))?;
    Ok(Gpu { device, context, d3d })
}

/// Ask once for borderless capture (Windows 11; unpackaged apps are allowed
/// without asking, but asking is harmless). Never waits long.
fn request_borderless() {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        if !wgc_borderless_supported() {
            return;
        }
        if let Ok(op) =
            GraphicsCaptureAccess::RequestAccessAsync(windows::Graphics::Capture::GraphicsCaptureAccessKind::Borderless)
        {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(300) {
                match op.GetResults() {
                    Ok(_) => break,
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
    });
}

fn start_session(gpu: &Gpu, window: isize) -> Result<Session> {
    ensure_mta();
    if !wgc_supported() {
        return Err(CaptureError::WgcUnavailable("not supported on this version of Windows".into()));
    }
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| no_wgc("GraphicsCaptureItem interop", e))?;
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForWindow(hwnd(window)) }.map_err(|e| no_wgc("capture item for the window", e))?;
    let size = item.Size().map_err(|e| no_wgc("capture item size", e))?;
    let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&gpu.d3d, format, 2, size)
        .map_err(|e| no_wgc("frame pool", e))?;
    let session = pool.CreateCaptureSession(&item).map_err(|e| no_wgc("capture session", e))?;
    // (both are newer than WGC itself: on older Windows these just fail)
    let _ = session.SetIsCursorCaptureEnabled(false);
    request_borderless();
    let _ = session.SetIsBorderRequired(false);

    let latest = Arc::new(Mutex::new(Latest {
        frame: None,
        texture: None,
        content: (0, 0),
        pool_size: (size.Width, size.Height),
        at: Instant::now(),
    }));
    let closed = Arc::new(AtomicBool::new(false));

    let keep = latest.clone();
    // (IDirect3DDevice is agile in WinRT, just not marked Send in Rust)
    struct Agile(IDirect3DDevice);
    unsafe impl Send for Agile {}
    impl Agile {
        fn get(&self) -> &IDirect3DDevice {
            &self.0
        }
    }
    let agile = Agile(gpu.d3d.clone());
    pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |sender, _| {
        let device = agile.get();
        let Some(pool) = sender.as_ref() else { return Ok(()) };
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(frame) = pool.TryGetNextFrame() {
            if let Some(old) = newest.replace(frame) {
                let _ = old.Close();
            }
        }
        let Some(frame) = newest else { return Ok(()) };
        let content = frame.ContentSize()?;
        let texture: ID3D11Texture2D =
            unsafe { frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
        let mut l = keep.lock().unwrap_or_else(|p| p.into_inner());
        if (content.Width, content.Height) != l.pool_size && content.Width > 0 && content.Height > 0 {
            // the window changed size: new buffers for the next frames
            pool.Recreate(device, format, 2, SizeInt32 { Width: content.Width, Height: content.Height })?;
            l.pool_size = (content.Width, content.Height);
        }
        if let Some(old) = l.frame.replace(frame) {
            let _ = old.Close();
        }
        l.texture = Some(texture);
        l.content = (content.Width, content.Height);
        l.at = Instant::now();
        Ok(())
    }))
    .map_err(|e| no_wgc("frame handler", e))?;

    let gone = closed.clone();
    item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
        gone.store(true, Ordering::SeqCst);
        Ok(())
    }))
    .map_err(|e| no_wgc("closed handler", e))?;

    session.StartCapture().map_err(|e| no_wgc("StartCapture", e))?;
    Ok(Session { item, pool, session, latest, closed, used: Instant::now() })
}

fn staging(state: &mut State, gpu_device: &ID3D11Device, w: u32, h: u32, k: usize) -> Result<ID3D11Texture2D> {
    if let Some(t) = state.staging.get(&(w, h, k)) {
        return Ok(t.clone());
    }
    if state.staging.len() > 64 {
        state.staging.clear();
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { gpu_device.CreateTexture2D(&desc, None, Some(&mut tex)) }.map_err(|e| failed("staging texture", e))?;
    let tex = tex.ok_or_else(|| CaptureError::Failed("no staging texture".into()))?;
    state.staging.insert((w, h, k), tex.clone());
    Ok(tex)
}

/// The window's frame bounds on screen (what WGC captures: the window without
/// its invisible resize borders and shadow).
fn frame_bounds(h: HWND) -> RECT {
    let mut rect = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(h, &mut rect);
        }
    }
    rect
}

/// Regions (client-area pixels) of the window's newest frame, via Windows
/// Graphics Capture. `regions` None: the whole client area. The first call
/// for a window starts its capture and waits up to `timeout_ms` for the first
/// frame.
pub fn grab_window(window: isize, regions: Option<&[Rect]>, timeout_ms: u32) -> Result<WindowGrab> {
    let _dpi = RealPixels::new();
    let h = hwnd(window);
    let (origin, cw, ch) = match client_area(h) {
        Ok(v) => v,
        Err(e) => {
            if matches!(&e, CaptureError::Window(m) if m.contains("closed")) {
                release_window(window);
            }
            return Err(e);
        }
    };
    let bounds = frame_bounds(h);
    let (offx, offy) = ((origin.x - bounds.left) as i64, (origin.y - bounds.top) as i64);
    let whole = [Rect::new(0, 0, cw as i64, ch as i64)];
    let regions = regions.unwrap_or(&whole);

    let mut guard = state();
    let state = guard.get_or_insert_with(State::default);
    if state.gpu.is_none() {
        ensure_mta();
        state.gpu = Some(create_gpu()?);
    }
    if state.sessions.get(&window).is_some_and(|s| s.closed.load(Ordering::SeqCst)) {
        if let Some(s) = state.sessions.remove(&window) {
            s.close();
        }
    }
    if !state.sessions.contains_key(&window) {
        if state.sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = state.sessions.iter().min_by_key(|(_, s)| s.used).map(|(k, _)| *k) {
                if let Some(s) = state.sessions.remove(&oldest) {
                    s.close();
                }
            }
        }
        let gpu = state.gpu.as_ref().expect("gpu");
        let session = start_session(gpu, window)?;
        state.sessions.insert(window, session);
    }
    let latest = {
        let s = state.sessions.get_mut(&window).expect("session");
        s.used = Instant::now();
        s.latest.clone()
    };

    // The first frame of a new capture takes a moment.
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    loop {
        if latest.lock().unwrap_or_else(|p| p.into_inner()).texture.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(CaptureError::Failed(format!(
                "no picture from the window within {timeout_ms} ms (is it drawing? WGC only sends a frame when it changes)"
            )));
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    let held = latest.lock().unwrap_or_else(|p| p.into_inner());
    let texture = held.texture.clone().expect("texture");
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    let tw = (held.content.0 as i64).min(desc.Width as i64);
    let th = (held.content.1 as i64).min(desc.Height as i64);
    let (device, context) = {
        let gpu = state.gpu.as_ref().expect("gpu");
        (gpu.device.clone(), gpu.context.clone())
    };

    // Copy every region off the GPU first, then read them all (one wait).
    struct Plan {
        out: RgbImage,
        copy: Option<(ID3D11Texture2D, i64, i64, i64, i64)>, // staging, dst x, dst y, width, height
    }
    let mut plans = Vec::with_capacity(regions.len());
    let mut same: HashMap<(u32, u32), usize> = HashMap::new();
    for r in regions {
        let (rw, rh) = (r.w.max(0), r.h.max(0));
        let mut plan = Plan { out: RgbImage::black(rw as usize, rh as usize), copy: None };
        let (sx, sy) = (r.x + offx, r.y + offy);
        let (ix0, iy0) = (sx.max(0), sy.max(0));
        let (ix1, iy1) = ((sx + rw).min(tw), (sy + rh).min(th));
        if rw > 0 && rh > 0 && ix0 < ix1 && iy0 < iy1 {
            let k = same.entry((rw as u32, rh as u32)).or_insert(0);
            let tex = staging(state, &device, rw as u32, rh as u32, *k)?;
            *k += 1;
            let area = D3D11_BOX {
                left: ix0 as u32,
                top: iy0 as u32,
                front: 0,
                right: ix1 as u32,
                bottom: iy1 as u32,
                back: 1,
            };
            unsafe {
                context.CopySubresourceRegion(
                    &tex,
                    0,
                    (ix0 - sx) as u32,
                    (iy0 - sy) as u32,
                    0,
                    &texture,
                    0,
                    Some(&area),
                );
            }
            plan.copy = Some((tex, ix0 - sx, iy0 - sy, ix1 - ix0, iy1 - iy0));
        }
        plans.push(plan);
    }
    for plan in plans.iter_mut() {
        let Some((tex, dx, dy, w, hgt)) = &plan.copy else { continue };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context.Map(tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| failed("Map", e))?;
            let pitch = mapped.RowPitch as usize;
            let src = mapped.pData as *const u8;
            let ow = plan.out.width;
            for row in 0..*hgt as usize {
                let y = *dy as usize + row;
                let line = std::slice::from_raw_parts(src.add(y * pitch), pitch);
                let dst = &mut plan.out.rgb[y * ow * 3..(y + 1) * ow * 3];
                for col in 0..*w as usize {
                    let x = *dx as usize + col;
                    dst[x * 3] = line[x * 4 + 2];
                    dst[x * 3 + 1] = line[x * 4 + 1];
                    dst[x * 3 + 2] = line[x * 4];
                }
            }
            context.Unmap(tex, 0);
        }
    }
    let age = held.at.elapsed().as_secs_f64() * 1000.0;
    drop(held);
    Ok(WindowGrab {
        regions: plans.into_iter().map(|p| p.out).collect(),
        client_width: cw as usize,
        client_height: ch as usize,
        frame_age_ms: age,
    })
}

/// Stop capturing a window (true if it was being captured).
pub fn release_window(window: isize) -> bool {
    let mut guard = state();
    match guard.as_mut().and_then(|s| s.sessions.remove(&window)) {
        Some(s) => {
            s.close();
            true
        }
        None => false,
    }
}

/// Stop every capture (how many there were).
pub fn release_all() -> usize {
    let mut guard = state();
    let Some(state) = guard.as_mut() else { return 0 };
    let n = state.sessions.len();
    for (_, s) in state.sessions.drain() {
        s.close();
    }
    state.staging.clear();
    n
}

/// Can Windows Graphics Capture be used on this PC?
pub fn wgc_supported() -> bool {
    ensure_mta();
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

/// Can the yellow capture border be turned off (Windows 11)?
pub fn wgc_borderless_supported() -> bool {
    ensure_mta();
    ApiInformation::IsPropertyPresent(
        &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
        &HSTRING::from("IsBorderRequired"),
    )
    .unwrap_or(false)
}
