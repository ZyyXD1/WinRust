use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::{
    Foundation::RECT as D2dRect,
    Graphics::{
        Direct2D::{
            Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F},
            D2D1CreateFactory, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
            D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
            D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE, D2D1_ROUNDED_RECT, ID2D1DCRenderTarget,
            ID2D1Factory, ID2D1SolidColorBrush,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
};
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::HDC};

struct Canvas {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
}

thread_local! {
    static CANVAS: RefCell<Option<Canvas>> = const { RefCell::new(None) };
    static READY: Cell<bool> = const { Cell::new(false) };
    static DRAWING: Cell<bool> = const { Cell::new(false) };
}

static REPORTED: AtomicBool = AtomicBool::new(false);

unsafe fn create() -> windows::core::Result<Canvas> {
    let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let properties = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let target = factory.CreateDCRenderTarget(&properties)?;
    let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
    Ok(Canvas { target, brush })
}

fn report(stage: &str, error: &windows::core::Error) {
    if REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let message = format!("topbar: Direct2D {stage} failed (0x{:08X})\n", error.code().0 as u32);
    let wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW(wide.as_ptr()); }
}

pub(crate) unsafe fn begin(dc: HDC, area: RECT) -> bool {
    let bound = D2dRect { left: area.left, top: area.top, right: area.right, bottom: area.bottom };
    let result = CANVAS.with_borrow_mut(|canvas| {
        if canvas.is_none() {
            *canvas = Some(unsafe { create()? });
        }
        let canvas = canvas.as_ref().unwrap();
        unsafe {
            canvas.target.BindDC(windows::Win32::Graphics::Gdi::HDC(dc), &bound)?;
        }
        Ok::<(), windows::core::Error>(())
    });
    match result {
        Ok(()) => {
            READY.set(true);
            DRAWING.set(false);
            true
        }
        Err(error) => {
            report("initialization", &error);
            CANVAS.with_borrow_mut(|canvas| *canvas = None);
            READY.set(false);
            false
        }
    }
}

pub(crate) unsafe fn fill(rect: RECT, color: u32, diameter: i32) -> bool {
    if !READY.get() {
        return false;
    }
    CANVAS.with_borrow(|canvas| {
        let Some(canvas) = canvas.as_ref() else { return false };
        if !DRAWING.get() {
            unsafe { canvas.target.BeginDraw(); }
            DRAWING.set(true);
        }
        let color = D2D1_COLOR_F {
            r: (color & 0xFF) as f32 / 255.0,
            g: ((color >> 8) & 0xFF) as f32 / 255.0,
            b: ((color >> 16) & 0xFF) as f32 / 255.0,
            a: 1.0,
        };
        let rect = D2D_RECT_F {
            left: rect.left as f32,
            top: rect.top as f32,
            right: rect.right as f32,
            bottom: rect.bottom as f32,
        };
        unsafe {
            canvas.brush.SetColor(&color);
            if diameter <= 0 {
                canvas.target.FillRectangle(&rect, &canvas.brush);
            } else {
                let radius = (diameter as f32 / 2.0).min(rect.right - rect.left).min(rect.bottom - rect.top);
                let rounded = D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius };
                canvas.target.FillRoundedRectangle(&rounded, &canvas.brush);
            }
        }
        true
    })
}

pub(crate) unsafe fn flush() {
    if !DRAWING.replace(false) {
        return;
    }
    let result = CANVAS.with_borrow(|canvas| canvas.as_ref().map(|canvas| unsafe { canvas.target.EndDraw(None, None) }));
    if let Some(Err(error)) = result {
        report("render", &error);
        CANVAS.with_borrow_mut(|canvas| *canvas = None);
        READY.set(false);
    }
}

pub(crate) unsafe fn end() {
    unsafe { flush(); }
    READY.set(false);
}
