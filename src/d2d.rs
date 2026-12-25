use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows_numerics::{Matrix3x2, Vector2 as D2D_POINT_2F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS, D2D1_LINE_JOIN_ROUND,
    D2D1_PRESENT_OPTIONS_IMMEDIATELY, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_core::{w, Interface, PCWSTR};

pub const CF_UNICODETEXT_ID: u32 = 13;

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub const fn rgb_f(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    rgba(r, g, b, 1.0)
}

fn with_utf16_slice<R>(text: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    if text.len() <= 128 {
        let mut buf = [0u16; 128];
        let mut n = 0usize;
        for u in text.encode_utf16() {
            buf[n] = u;
            n += 1;
        }
        f(&buf[..n])
    } else {
        let wide: Vec<u16> = text.encode_utf16().collect();
        f(&wide)
    }
}

pub fn parse_hex_color(s: &str) -> Option<D2D1_COLOR_F> {
    let hex = s.trim().trim_start_matches('#');
    if !hex.is_ascii() {
        return None;
    }
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(rgb_f(r, g, b))
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        Some(rgb_f(r, g, b))
    } else {
        None
    }
}

pub const fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

pub fn pt_in_rect(x: f32, y: f32, r: (f32, f32, f32, f32)) -> bool {
    x >= r.0 && x < r.2 && y >= r.1 && y < r.3
}

pub struct TextFormats {
    pub mono_36_med: IDWriteTextFormat,
    pub mono_28_med: IDWriteTextFormat,
    pub ui_13: IDWriteTextFormat,
    pub ui_13_semi: IDWriteTextFormat,
    pub ui_12: IDWriteTextFormat,
    pub ui_12_med: IDWriteTextFormat,
    pub ui_12_semi: IDWriteTextFormat,
    pub ui_11: IDWriteTextFormat,
    pub ui_11_semi: IDWriteTextFormat,
    pub ui_10_semi: IDWriteTextFormat,
    pub ui_10_lead: IDWriteTextFormat,
    pub mono_14: IDWriteTextFormat,
    pub mono_12: IDWriteTextFormat,
    pub mono_10: IDWriteTextFormat,
}

fn make_format(
    dw: &IDWriteFactory,
    family: PCWSTR,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    center_h: bool,
) -> windows_core::Result<IDWriteTextFormat> {
    unsafe {
        let fmt = dw.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-US"),
        )?;
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetTextAlignment(if center_h {
            DWRITE_TEXT_ALIGNMENT_CENTER
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        });
        if let Ok(ellipsis) = dw.CreateEllipsisTrimmingSign(&fmt) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, &ellipsis);
        }
        Ok(fmt)
    }
}

pub struct D2dShared {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    pub formats: TextFormats,
    pub round_stroke: Option<ID2D1StrokeStyle>,
    text_width_cache: RefCell<HashMap<usize, HashMap<String, f32>>>,
    text_width_count: Cell<usize>,
}

impl D2dShared {
    pub fn measure_text_width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let fmt_key = fmt.as_raw() as usize;
        if let Some(&cached) = self
            .text_width_cache
            .borrow()
            .get(&fmt_key)
            .and_then(|m| m.get(text))
        {
            return cached;
        }
        let measured = with_utf16_slice(text, |wide| unsafe {
            if let Ok(layout) = self.dw.CreateTextLayout(wide, fmt, 4096.0, 128.0) {
                let mut m = Default::default();
                if layout.GetMetrics(&mut m).is_ok() {
                    m.widthIncludingTrailingWhitespace
                } else {
                    text.chars().count() as f32 * 6.5
                }
            } else {
                text.chars().count() as f32 * 6.5
            }
        });
        let mut cache = self.text_width_cache.borrow_mut();
        if self.text_width_count.get() >= 512 {
            cache.clear();
            self.text_width_count.set(0);
        }
        let entry = cache.entry(fmt_key).or_default();
        if entry.insert(text.to_string(), measured).is_none() {
            self.text_width_count
                .set(self.text_width_count.get() + 1);
        }
        measured
    }
}

thread_local! {
    static D2D_SHARED: std::cell::RefCell<Option<Rc<D2dShared>>> = const { std::cell::RefCell::new(None) };
}

pub fn shared_d2d() -> Option<Rc<D2dShared>> {
    D2D_SHARED.with(|cell| {
        if let Some(ref existing) = *cell.borrow() {
            return Some(existing.clone());
        }
        let created = unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let ui = w!("Segoe UI");
            let mono = w!("Cascadia Mono");
            let formats = TextFormats {
                mono_36_med: make_format(&dw, mono, 36.0, DWRITE_FONT_WEIGHT_MEDIUM, false)
                    .or_else(|_| {
                        make_format(&dw, w!("Consolas"), 36.0, DWRITE_FONT_WEIGHT_MEDIUM, false)
                    })
                    .ok()?,
                mono_28_med: make_format(&dw, mono, 28.0, DWRITE_FONT_WEIGHT_MEDIUM, false)
                    .or_else(|_| {
                        make_format(&dw, w!("Consolas"), 28.0, DWRITE_FONT_WEIGHT_MEDIUM, false)
                    })
                    .ok()?,
                ui_13: make_format(&dw, ui, 13.0, DWRITE_FONT_WEIGHT_NORMAL, false).ok()?,
                ui_13_semi: make_format(&dw, ui, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false).ok()?,
                ui_12: make_format(&dw, ui, 12.0, DWRITE_FONT_WEIGHT_NORMAL, false).ok()?,
                ui_12_med: make_format(&dw, ui, 12.0, DWRITE_FONT_WEIGHT_MEDIUM, false).ok()?,
                ui_12_semi: make_format(&dw, ui, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false).ok()?,
                ui_11: make_format(&dw, ui, 11.0, DWRITE_FONT_WEIGHT_NORMAL, false).ok()?,
                ui_11_semi: make_format(&dw, ui, 11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false).ok()?,
                ui_10_semi: make_format(&dw, ui, 10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true).ok()?,
                ui_10_lead: make_format(&dw, ui, 10.0, DWRITE_FONT_WEIGHT_NORMAL, false).ok()?,
                mono_14: make_format(&dw, mono, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)
                    .or_else(|_| {
                        make_format(&dw, w!("Consolas"), 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)
                    })
                    .ok()?,
                mono_12: make_format(&dw, mono, 12.0, DWRITE_FONT_WEIGHT_NORMAL, false)
                    .or_else(|_| {
                        make_format(&dw, w!("Consolas"), 12.0, DWRITE_FONT_WEIGHT_NORMAL, false)
                    })
                    .ok()?,
                mono_10: make_format(&dw, mono, 10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)
                    .or_else(|_| {
                        make_format(&dw, w!("Consolas"), 10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)
                    })
                    .ok()?,
            };
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round_stroke = d2d.CreateStrokeStyle(&stroke_props, None).ok();
            Rc::new(D2dShared {
                d2d,
                dw,
                wic,
                formats,
                round_stroke,
                text_width_cache: RefCell::new(HashMap::new()),
                text_width_count: Cell::new(0),
            })
        };
        *cell.borrow_mut() = Some(created.clone());
        Some(created)
    })
}

pub fn create_hwnd_target(
    shared: &D2dShared,
    hwnd: HWND,
    width_px: u32,
    height_px: u32,
    dpi: f32,
) -> Option<ID2D1HwndRenderTarget> {
    let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        ..Default::default()
    };
    let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: D2D_SIZE_U {
            width: width_px.max(1),
            height: height_px.max(1),
        },
        presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    };
    unsafe {
        let rt = shared
            .d2d
            .CreateHwndRenderTarget(&rt_props, &hwnd_props)
            .ok()?;
        rt.SetDpi(dpi, dpi);
        Some(rt)
    }
}

pub fn resize_hwnd_target(rt: &ID2D1HwndRenderTarget, width_px: u32, height_px: u32, dpi: f32) {
    unsafe {
        let _ = rt.Resize(&D2D_SIZE_U {
            width: width_px.max(1),
            height: height_px.max(1),
        });
        rt.SetDpi(dpi, dpi);
    }
}

pub fn create_target_brush(rt: &ID2D1HwndRenderTarget) -> Option<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&rgb_f(255, 255, 255), None).ok() }
}

struct HwndTargetEntry {
    hwnd: isize,
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    w: u32,
    h: u32,
    dpi: f32,
}

#[derive(Default)]
pub struct D2dTargetPool {
    entries: Vec<HwndTargetEntry>,
}

impl D2dTargetPool {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn remove(&mut self, hwnd: HWND) {
        let key = hwnd.0 as isize;
        self.entries.retain(|e| e.hwnd != key);
    }

    pub fn with_target<F>(
        &mut self,
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        dpi: f32,
        shared: &D2dShared,
        f: F,
    ) -> bool
    where
        F: FnOnce(&ID2D1HwndRenderTarget, &ID2D1SolidColorBrush) -> bool,
    {
        let key = hwnd.0 as isize;
        let idx = if let Some(i) = self.entries.iter().position(|e| e.hwnd == key) {
            if self.entries[i].w != w_px
                || self.entries[i].h != h_px
                || (self.entries[i].dpi - dpi).abs() > 0.5
            {
                resize_hwnd_target(&self.entries[i].rt, w_px, h_px, dpi);
                self.entries[i].w = w_px;
                self.entries[i].h = h_px;
                self.entries[i].dpi = dpi;
            }
            i
        } else {
            let Some(rt) = create_hwnd_target(shared, hwnd, w_px, h_px, dpi) else {
                return false;
            };
            let Some(brush) = create_target_brush(&rt) else {
                return false;
            };
            self.entries.push(HwndTargetEntry {
                hwnd: key,
                rt,
                brush,
                w: w_px,
                h: h_px,
                dpi,
            });
            self.entries.len() - 1
        };
        let ok = f(&self.entries[idx].rt, &self.entries[idx].brush);
        if !ok {
            self.entries.remove(idx);
        }
        ok
    }
}

#[allow(clippy::too_many_arguments)]
pub fn with_popout_transform<F: FnOnce()>(
    rt: &ID2D1HwndRenderTarget,
    opacity: f32,
    scale: f32,
    pivot_x: f32,
    pivot_y: f32,
    offset_y: f32,
    bounds: (f32, f32, f32, f32),
    draw: F,
) {
    if opacity >= 0.999 && (scale - 1.0).abs() < 0.0005 && offset_y.abs() < 0.05 {
        draw();
        return;
    }
    let mat = Matrix3x2 {
        M11: scale,
        M12: 0.0,
        M21: 0.0,
        M22: scale,
        M31: pivot_x * (1.0 - scale),
        M32: pivot_y * (1.0 - scale) + offset_y,
    };
    unsafe {
        rt.SetTransform(&mat);
        if opacity < 0.999 {
            if let Ok(layer) = rt.CreateLayer(None) {
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: rect_f(
                        bounds.0 - 24.0,
                        bounds.1 - 24.0,
                        bounds.2 + 24.0,
                        bounds.3 + 24.0,
                    ),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: opacity.clamp(0.0, 1.0),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                    ..Default::default()
                };
                rt.PushLayer(&params, &layer);
                draw();
                rt.PopLayer();
            } else {
                draw();
            }
        } else {
            draw();
        }
        rt.SetTransform(&Matrix3x2::identity());
    }
}

pub struct DrawCtx<'a> {
    pub rt: &'a ID2D1HwndRenderTarget,
    pub shared: &'a D2dShared,
    pub brush: &'a ID2D1SolidColorBrush,
}

impl<'a> DrawCtx<'a> {
    pub fn from_cached(
        rt: &'a ID2D1HwndRenderTarget,
        shared: &'a D2dShared,
        brush: &'a ID2D1SolidColorBrush,
    ) -> Self {
        Self { rt, shared, brush }
    }

    pub fn set_color(&self, color: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&color);
        }
    }

    pub fn fill_rect(&self, l: f32, t: f32, r: f32, b: f32, color: D2D1_COLOR_F) {
        self.set_color(color);
        unsafe {
            self.rt.FillRectangle(&rect_f(l, t, r, b), self.brush);
        }
    }

    pub fn stroke_rect(&self, l: f32, t: f32, r: f32, b: f32, color: D2D1_COLOR_F, width: f32) {
        self.set_color(color);
        let half = width * 0.5;
        unsafe {
            self.rt.DrawRectangle(
                &rect_f(l + half, t + half, r - half, b - half),
                self.brush,
                width,
                None,
            );
        }
    }

    pub fn fill_rounded(&self, l: f32, t: f32, r: f32, b: f32, radius: f32, color: D2D1_COLOR_F) {
        self.set_color(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect_f(l, t, r, b),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.FillRoundedRectangle(&rr, self.brush);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded(
        &self,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        radius: f32,
        color: D2D1_COLOR_F,
        width: f32,
    ) {
        self.set_color(color);
        let half = width * 0.5;
        let rr = D2D1_ROUNDED_RECT {
            rect: rect_f(l + half, t + half, r - half, b - half),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.DrawRoundedRectangle(&rr, self.brush, width, None);
        }
    }

    pub fn draw_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, color: D2D1_COLOR_F, width: f32) {
        self.set_color(color);
        unsafe {
            self.rt.DrawLine(
                D2D_POINT_2F { X: x0, Y: y0 },
                D2D_POINT_2F { X: x1, Y: y1 },
                self.brush,
                width,
                None,
            );
        }
    }

    pub fn draw_line_round(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: D2D1_COLOR_F,
        width: f32,
    ) {
        self.set_color(color);
        unsafe {
            self.rt.DrawLine(
                D2D_POINT_2F { X: x0, Y: y0 },
                D2D_POINT_2F { X: x1, Y: y1 },
                self.brush,
                width,
                self.shared.round_stroke.as_ref(),
            );
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.set_color(color);
        unsafe {
            let el = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.rt.FillEllipse(&el, self.brush);
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F, width: f32) {
        self.set_color(color);
        unsafe {
            let el = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: D2D_POINT_2F { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.rt.DrawEllipse(&el, self.brush, width, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        color: D2D1_COLOR_F,
    ) {
        if r <= l || b <= t || text.is_empty() {
            return;
        }
        self.set_color(color);
        with_utf16_slice(text, |wide| unsafe {
            self.rt.DrawText(
                wide,
                fmt,
                &rect_f(l, t, r, b),
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_center(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        color: D2D1_COLOR_F,
    ) {
        let already_centered = unsafe { fmt.GetTextAlignment() } == DWRITE_TEXT_ALIGNMENT_CENTER;
        if already_centered {
            self.draw_text(text, fmt, l, t, r, b, color);
        } else {
            let max_w = (r - l).max(1.0);
            let tw = self.measure_text_width(text, fmt).min(max_w);
            let x = l + (max_w - tw) * 0.5;
            self.draw_text(text, fmt, x, t, r, b, color);
        }
    }

    pub fn measure_text_width(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        self.shared.measure_text_width(text, fmt)
    }

    pub fn create_layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> Option<IDWriteTextLayout> {
        with_utf16_slice(text, |wide| unsafe {
            self.shared
                .dw
                .CreateTextLayout(wide, fmt, max_w.max(1.0), max_h.max(1.0))
                .ok()
        })
    }

    pub fn draw_bitmap(&self, bmp: &ID2D1Bitmap, l: f32, t: f32, r: f32, b: f32, opacity: f32) {
        unsafe {
            self.rt.DrawBitmap(
                bmp,
                Some(&rect_f(l, t, r, b)),
                opacity,
                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    pub fn draw_brand_logo(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let l = cx - 5.5;
        let t = cy - 6.0;
        self.fill_rounded(l, t, l + 11.0, t + 2.2, 1.0, color);
        self.fill_rounded(l, t + 4.9, l + 8.5, t + 7.1, 1.0, color);
        self.fill_rounded(l, t + 9.8, l + 11.0, t + 12.0, 1.0, color);
        self.fill_rounded(l, t, l + 2.3, t + 12.0, 1.0, color);
    }

    pub fn draw_polyline_round(&self, pts: &[(f32, f32)], color: D2D1_COLOR_F, width: f32) {
        if pts.len() < 2 {
            return;
        }
        self.set_color(color);
        unsafe {
            let style = self.shared.round_stroke.as_ref();
            for pair in pts.windows(2) {
                self.rt.DrawLine(
                    D2D_POINT_2F { X: pair[0].0, Y: pair[0].1 },
                    D2D_POINT_2F { X: pair[1].0, Y: pair[1].1 },
                    self.brush,
                    width,
                    style,
                );
            }
        }
    }

    pub fn draw_icon_back(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[(cx + 2.2, cy - 4.4), (cx - 2.2, cy), (cx + 2.2, cy + 4.4)],
            color,
            1.6,
        );
    }

    pub fn draw_icon_forward(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[(cx - 2.2, cy - 4.4), (cx + 2.2, cy), (cx - 2.2, cy + 4.4)],
            color,
            1.6,
        );
    }

    pub fn draw_icon_reload(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let r = 4.9f32;
        const SEGS: usize = 24;
        let start_deg = 0.0f32;
        let sweep_deg = 315.0f32; // clockwise through bottom, left, top to top-right
        let mut pts = [(0.0f32, 0.0f32); SEGS + 1];
        for (i, pt) in pts.iter_mut().enumerate() {
            let deg = start_deg + sweep_deg * (i as f32 / SEGS as f32);
            let rad = deg.to_radians();
            *pt = (cx + r * rad.cos(), cy + r * rad.sin());
        }
        self.draw_polyline_round(&pts, color, 1.5);
        let (ex, ey) = pts[SEGS];
        self.draw_polyline_round(
            &[(ex, ey - 3.3), (ex, ey), (ex - 3.3, ey)],
            color,
            1.5,
        );
    }

    pub fn draw_icon_stop(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 3.8, cy - 3.8, cx + 3.8, cy + 3.8, color, 1.5);
        self.draw_line_round(cx + 3.8, cy - 3.8, cx - 3.8, cy + 3.8, color, 1.5);
    }

    pub fn draw_icon_lock(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_rounded(cx - 4.0, cy - 1.0, cx + 4.0, cy + 5.0, 1.2, color, 1.25);
        self.stroke_rounded(cx - 2.3, cy - 4.8, cx + 2.3, cy + 0.5, 2.2, color, 1.25);
    }

    pub fn draw_icon_shield(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let top = cy - 5.6;
        let mid = cy + 0.5;
        let bot = cy + 5.8;
        self.draw_line_round(cx, top, cx + 4.8, top + 1.9, color, 1.4);
        self.draw_line_round(cx + 4.8, top + 1.9, cx + 4.0, mid + 1.5, color, 1.4);
        self.draw_line_round(cx + 4.0, mid + 1.5, cx, bot, color, 1.4);
        self.draw_line_round(cx, bot, cx - 4.0, mid + 1.5, color, 1.4);
        self.draw_line_round(cx - 4.0, mid + 1.5, cx - 4.8, top + 1.9, color, 1.4);
        self.draw_line_round(cx - 4.8, top + 1.9, cx, top, color, 1.4);
    }

    pub fn draw_icon_plus(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 4.5, cy, cx + 4.5, cy, color, 1.4);
        self.draw_line_round(cx, cy - 4.5, cx, cy + 4.5, color, 1.4);
    }

    pub fn draw_icon_close(&self, cx: f32, cy: f32, half: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - half, cy - half, cx + half, cy + half, color, 1.3);
        self.draw_line_round(cx + half, cy - half, cx - half, cy + half, color, 1.3);
    }

    pub fn draw_icon_audio(&self, cx: f32, cy: f32, muted: bool, color: D2D1_COLOR_F) {
        self.fill_rect(cx - 4.2, cy - 1.8, cx - 2.0, cy + 1.8, color);
        self.draw_line_round(cx - 2.0, cy - 1.8, cx + 0.5, cy - 3.8, color, 1.2);
        self.draw_line_round(cx + 0.5, cy - 3.8, cx + 0.5, cy + 3.8, color, 1.2);
        self.draw_line_round(cx + 0.5, cy + 3.8, cx - 2.0, cy + 1.8, color, 1.2);
        if muted {
            self.draw_line_round(cx + 2.2, cy - 2.0, cx + 5.0, cy + 2.0, color, 1.2);
            self.draw_line_round(cx + 5.0, cy - 2.0, cx + 2.2, cy + 2.0, color, 1.2);
        } else {
            self.draw_line_round(cx + 2.8, cy - 2.2, cx + 3.6, cy, color, 1.2);
            self.draw_line_round(cx + 3.6, cy, cx + 2.8, cy + 2.2, color, 1.2);
        }
    }

    pub fn draw_icon_chevron_down(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 3.2, cy - 1.4, cx, cy + 1.8, color, 1.3);
        self.draw_line_round(cx, cy + 1.8, cx + 3.2, cy - 1.4, color, 1.3);
    }

    pub fn draw_icon_chevron_right(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 1.5, cy - 3.5, cx + 2.0, cy, color, 1.3);
        self.draw_line_round(cx + 2.0, cy, cx - 1.5, cy + 3.5, color, 1.3);
    }

    pub fn draw_icon_chevron_left(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx + 1.5, cy - 3.5, cx - 2.0, cy, color, 1.3);
        self.draw_line_round(cx - 2.0, cy, cx + 1.5, cy + 3.5, color, 1.3);
    }

    pub fn draw_icon_win_min(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line(cx - 5.0, cy + 0.5, cx + 5.0, cy + 0.5, color, 1.1);
    }

    pub fn draw_icon_win_max(&self, cx: f32, cy: f32, maximized: bool, color: D2D1_COLOR_F) {
        if maximized {
            self.stroke_rect(cx - 4.5, cy - 2.5, cx + 2.5, cy + 4.5, color, 1.1);
            self.draw_line(cx - 2.5, cy - 4.5, cx + 4.5, cy - 4.5, color, 1.1);
            self.draw_line(cx + 4.5, cy - 4.5, cx + 4.5, cy + 2.5, color, 1.1);
        } else {
            self.stroke_rect(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, color, 1.1);
        }
    }

    pub fn draw_icon_win_close(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, color, 1.15);
        self.draw_line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, color, 1.15);
    }

    pub fn draw_icon_window(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_rounded(cx - 5.0, cy - 4.2, cx + 5.0, cy + 4.2, 1.3, color, 1.2);
        self.draw_line(cx - 5.0, cy - 1.5, cx + 5.0, cy - 1.5, color, 1.1);
    }

    pub fn draw_icon_clock(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_circle(cx, cy, 5.2, color, 1.3);
        self.draw_polyline_round(&[(cx, cy - 3.0), (cx, cy), (cx + 2.2, cy + 1.4)], color, 1.3);
    }

    pub fn draw_icon_bookmark(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx - 3.6, cy - 5.0),
                (cx + 3.6, cy - 5.0),
                (cx + 3.6, cy + 5.2),
                (cx, cy + 2.6),
                (cx - 3.6, cy + 5.2),
                (cx - 3.6, cy - 5.0),
            ],
            color,
            1.3,
        );
    }

    /// Part of a circle, clockwise. 0 degrees points right.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_arc(&self, cx: f32, cy: f32, r: f32, start_deg: f32, sweep_deg: f32, color: D2D1_COLOR_F, width: f32) {
        if sweep_deg <= 0.5 {
            return;
        }
        let steps = (sweep_deg / 8.0).ceil().max(2.0) as usize;
        let pts: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let rad = (start_deg + sweep_deg * i as f32 / steps as f32).to_radians();
                (cx + r * rad.cos(), cy + r * rad.sin())
            })
            .collect();
        self.draw_polyline_round(&pts, color, width);
    }

    pub fn draw_icon_star(&self, cx: f32, cy: f32, color: D2D1_COLOR_F, filled: bool) {
        let star = |scale: f32, width: f32| {
            let pts: Vec<(f32, f32)> = (0..=10)
                .map(|i| {
                    let r = if i % 2 == 0 { 6.2 } else { 2.9 } * scale;
                    let rad = (i as f32 * 36.0 - 90.0).to_radians();
                    (cx + r * rad.cos(), cy + 0.5 + r * rad.sin())
                })
                .collect();
            self.draw_polyline_round(&pts, color, width);
        };
        star(1.0, 1.25);
        if filled {
            star(0.7, 2.0);
            star(0.35, 2.0);
        }
    }

    pub fn draw_icon_folder(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx - 5.6, cy - 4.2),
                (cx - 1.8, cy - 4.2),
                (cx - 0.2, cy - 2.4),
                (cx + 5.6, cy - 2.4),
                (cx + 5.6, cy + 4.4),
                (cx - 5.6, cy + 4.4),
                (cx - 5.6, cy - 4.2),
            ],
            color,
            1.25,
        );
    }

    /// A box with an arrow leaving it.
    pub fn draw_icon_open_page(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx - 0.4, cy - 3.4),
                (cx - 5.0, cy - 3.4),
                (cx - 5.0, cy + 5.0),
                (cx + 3.4, cy + 5.0),
                (cx + 3.4, cy + 0.6),
            ],
            color,
            1.25,
        );
        self.draw_line_round(cx - 1.0, cy + 1.0, cx + 5.0, cy - 5.0, color, 1.25);
        self.draw_polyline_round(&[(cx + 1.8, cy - 5.0), (cx + 5.0, cy - 5.0), (cx + 5.0, cy - 1.8)], color, 1.25);
    }

    pub fn draw_icon_pause(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 2.3, cy - 4.0, cx - 2.3, cy + 4.0, color, 1.8);
        self.draw_line_round(cx + 2.3, cy - 4.0, cx + 2.3, cy + 4.0, color, 1.8);
    }

    pub fn draw_icon_play(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[(cx - 2.8, cy - 4.4), (cx + 4.4, cy), (cx - 2.8, cy + 4.4), (cx - 2.8, cy - 4.4)],
            color,
            1.3,
        );
    }

    /// An empty page with a folded corner.
    pub fn draw_icon_file(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx + 1.2, cy - 5.4),
                (cx - 4.2, cy - 5.4),
                (cx - 4.2, cy + 5.4),
                (cx + 4.2, cy + 5.4),
                (cx + 4.2, cy - 2.4),
                (cx + 1.2, cy - 5.4),
                (cx + 1.2, cy - 2.4),
                (cx + 4.2, cy - 2.4),
            ],
            color,
            1.2,
        );
    }

    pub fn draw_icon_image(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_rounded(cx - 6.0, cy - 5.0, cx + 6.0, cy + 5.0, 1.6, color, 1.2);
        self.fill_circle(cx - 2.6, cy - 1.8, 1.1, color);
        self.draw_polyline_round(
            &[(cx - 5.4, cy + 3.6), (cx - 1.6, cy + 0.4), (cx + 0.6, cy + 2.2), (cx + 2.8, cy - 0.4), (cx + 5.6, cy + 2.4)],
            color,
            1.2,
        );
    }

    /// A box with a lid.
    pub fn draw_icon_archive(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_rounded(cx - 6.0, cy - 5.0, cx + 6.0, cy - 1.8, 0.8, color, 1.2);
        self.draw_polyline_round(
            &[(cx - 5.0, cy - 1.8), (cx - 5.0, cy + 5.2), (cx + 5.0, cy + 5.2), (cx + 5.0, cy - 1.8)],
            color,
            1.2,
        );
        self.draw_line_round(cx - 1.6, cy + 0.8, cx + 1.6, cy + 0.8, color, 1.2);
    }

    pub fn draw_icon_magnet(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_arc(cx, cy + 0.4, 4.6, 0.0, 180.0, color, 2.4);
        self.draw_line(cx - 4.6, cy + 0.6, cx - 4.6, cy - 2.4, color, 2.4);
        self.draw_line(cx + 4.6, cy + 0.6, cx + 4.6, cy - 2.4, color, 2.4);
        self.draw_line(cx - 4.6, cy - 3.6, cx - 4.6, cy - 5.4, color, 2.4);
        self.draw_line(cx + 4.6, cy - 3.6, cx + 4.6, cy - 5.4, color, 2.4);
    }

    pub fn draw_icon_download(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx, cy - 4.8, cx, cy + 2.0, color, 1.35);
        self.draw_polyline_round(
            &[(cx - 2.8, cy - 0.6), (cx, cy + 2.2), (cx + 2.8, cy - 0.6)],
            color,
            1.35,
        );
        self.draw_polyline_round(
            &[
                (cx - 5.0, cy + 2.2),
                (cx - 5.0, cy + 4.8),
                (cx + 5.0, cy + 4.8),
                (cx + 5.0, cy + 2.2),
            ],
            color,
            1.3,
        );
    }

    pub fn draw_icon_terminal(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[(cx - 4.4, cy - 3.0), (cx - 1.2, cy), (cx - 4.4, cy + 3.0)],
            color,
            1.35,
        );
        self.draw_line_round(cx + 0.5, cy + 3.2, cx + 4.8, cy + 3.2, color, 1.35);
    }

    pub fn draw_icon_bolt(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx + 0.8, cy - 5.2),
                (cx - 3.8, cy + 0.5),
                (cx + 0.2, cy + 0.5),
                (cx - 0.8, cy + 5.2),
                (cx + 3.8, cy - 0.5),
                (cx - 0.2, cy - 0.5),
                (cx + 0.8, cy - 5.2),
            ],
            color,
            1.25,
        );
    }

    pub fn draw_icon_gear(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.stroke_circle(cx, cy, 2.0, color, 1.25);
        self.stroke_circle(cx, cy, 4.1, color, 1.15);
        for i in 0..8 {
            let a = (i as f32) * std::f32::consts::FRAC_PI_4;
            let (sx, sy) = (a.cos(), a.sin());
            self.draw_line_round(
                cx + sx * 4.0,
                cy + sy * 4.0,
                cx + sx * 5.6,
                cy + sy * 5.6,
                color,
                1.35,
            );
        }
    }

    pub fn draw_icon_pencil(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx - 4.0, cy + 4.0),
                (cx - 3.2, cy + 1.4),
                (cx + 2.2, cy - 4.0),
                (cx + 4.0, cy - 2.2),
                (cx - 1.4, cy + 3.2),
                (cx - 4.0, cy + 4.0),
            ],
            color,
            1.15,
        );
    }

    pub fn draw_icon_trash(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_line_round(cx - 4.2, cy - 3.0, cx + 4.2, cy - 3.0, color, 1.15);
        self.draw_line_round(cx - 1.8, cy - 4.5, cx + 1.8, cy - 4.5, color, 1.15);
        self.draw_polyline_round(
            &[
                (cx - 3.2, cy - 2.8),
                (cx - 2.6, cy + 4.4),
                (cx + 2.6, cy + 4.4),
                (cx + 3.2, cy - 2.8),
            ],
            color,
            1.15,
        );
        self.draw_line_round(cx - 1.0, cy - 0.8, cx - 0.8, cy + 2.6, color, 1.05);
        self.draw_line_round(cx + 1.0, cy - 0.8, cx + 0.8, cy + 2.6, color, 1.05);
    }

    /// A page with lines of text.
    pub fn draw_icon_article(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.draw_polyline_round(
            &[
                (cx - 4.0, cy - 5.0),
                (cx + 4.0, cy - 5.0),
                (cx + 4.0, cy + 5.0),
                (cx - 4.0, cy + 5.0),
                (cx - 4.0, cy - 5.0),
            ],
            color,
            1.15,
        );
        self.draw_line_round(cx - 1.9, cy - 2.2, cx + 1.9, cy - 2.2, color, 1.05);
        self.draw_line_round(cx - 1.9, cy + 0.1, cx + 1.9, cy + 0.1, color, 1.05);
        self.draw_line_round(cx - 1.9, cy + 2.4, cx + 0.6, cy + 2.4, color, 1.05);
    }

    pub fn draw_icon_puzzle(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        // Minimal crisp puzzle-piece silhouette matching 12-13px toolbar icons
        self.draw_polyline_round(
            &[
                (cx - 4.4, cy - 3.6),
                (cx - 1.6, cy - 3.6),
                (cx - 1.6, cy - 4.8),
                (cx - 0.9, cy - 5.5),
                (cx + 0.9, cy - 5.5),
                (cx + 1.6, cy - 4.8),
                (cx + 1.6, cy - 3.6),
                (cx + 3.8, cy - 3.6),
                (cx + 3.8, cy - 1.4),
                (cx + 5.0, cy - 1.4),
                (cx + 5.6, cy - 0.7),
                (cx + 5.6, cy + 0.9),
                (cx + 5.0, cy + 1.6),
                (cx + 3.8, cy + 1.6),
                (cx + 3.8, cy + 4.4),
                (cx - 4.4, cy + 4.4),
                (cx - 4.4, cy + 1.4),
                (cx - 3.1, cy + 1.4),
                (cx - 2.6, cy + 0.7),
                (cx - 2.6, cy - 0.7),
                (cx - 3.1, cy - 1.4),
                (cx - 4.4, cy - 1.4),
                (cx - 4.4, cy - 3.6),
            ],
            color,
            1.2,
        );
    }

    pub fn draw_icon_pin(&self, cx: f32, cy: f32, color: D2D1_COLOR_F, filled: bool) {
        if filled {
            self.fill_rounded(cx - 2.8, cy - 4.4, cx + 2.8, cy - 0.8, 1.0, color);
            self.draw_line_round(cx - 4.0, cy - 0.4, cx + 4.0, cy - 0.4, color, 1.35);
            self.draw_line_round(cx, cy - 0.4, cx, cy + 5.0, color, 1.35);
        } else {
            self.stroke_rounded(cx - 2.6, cy - 4.4, cx + 2.6, cy - 0.8, 0.8, color, 1.15);
            self.draw_line_round(cx - 3.8, cy - 0.4, cx + 3.8, cy - 0.4, color, 1.2);
            self.draw_line_round(cx, cy - 0.4, cx, cy + 4.8, color, 1.2);
        }
    }
}

#[derive(Default)]
pub struct BitmapCache {
    entries: HashMap<u64, ID2D1Bitmap>,
    order: VecDeque<u64>,
}

fn hash_key(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl BitmapCache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub fn get_or_decode(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        shared: &D2dShared,
        data_uri: &str,
    ) -> Option<ID2D1Bitmap> {
        self.get_or_decode_inner(rt, shared, data_uri, false)
    }

    pub fn get_or_decode_grayscale(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        shared: &D2dShared,
        data_uri: &str,
    ) -> Option<ID2D1Bitmap> {
        self.get_or_decode_inner(rt, shared, data_uri, true)
    }

    fn get_or_decode_inner(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        shared: &D2dShared,
        data_uri: &str,
        grayscale: bool,
    ) -> Option<ID2D1Bitmap> {
        if data_uri.is_empty() || !data_uri.starts_with("data:image/") {
            return None;
        }
        let base_key = hash_key(data_uri);
        let key = if grayscale {
            base_key ^ 0x9e37_79b9_7f4a_7c15
        } else {
            base_key
        };
        if let Some(bmp) = self.entries.get(&key) {
            return Some(bmp.clone());
        }
        let comma = data_uri.find(',')?;
        let header = &data_uri[..comma];
        if !header.contains(";base64") {
            return None;
        }
        let bytes = crate::webview::decode_base64(&data_uri[comma + 1..])?;
        let bmp = if grayscale {
            decode_image_bytes_grayscale(rt, shared, &bytes)?
        } else {
            decode_image_bytes(rt, shared, &bytes)?
        };
        if self.entries.len() >= 128 {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key);
        self.entries.insert(key, bmp.clone());
        Some(bmp)
    }
}

fn grayscale_pbgra_in_place(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let b = px[0] as u32;
        let g = px[1] as u32;
        let r = px[2] as u32;
        let a = px[3] as u32;
        let luma = ((r * 54 + g * 183 + b * 19 + 128) >> 8).min(a) as u8;
        px[0] = luma;
        px[1] = luma;
        px[2] = luma;
    }
}

fn decode_image_bytes_grayscale(
    rt: &ID2D1HwndRenderTarget,
    shared: &D2dShared,
    bytes: &[u8],
) -> Option<ID2D1Bitmap> {
    unsafe {
        let stream = shared.wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = shared
            .wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = shared.wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        converter.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return None;
        }
        let stride = w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(h as usize)?;
        let mut buf = vec![0u8; len];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut buf)
            .ok()?;
        grayscale_pbgra_in_place(&mut buf);
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(
            D2D_SIZE_U {
                width: w,
                height: h,
            },
            Some(buf.as_ptr() as *const _),
            stride,
            &props,
        )
        .ok()
    }
}

fn decode_image_bytes(
    rt: &ID2D1HwndRenderTarget,
    shared: &D2dShared,
    bytes: &[u8],
) -> Option<ID2D1Bitmap> {
    unsafe {
        let stream = shared.wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = shared
            .wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = shared.wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        rt.CreateBitmapFromWicBitmap(&converter, None).ok()
    }
}

#[derive(Debug, Clone, Default)]
pub struct NativeTextInput {
    pub text: String,
    pub caret: usize,  // byte offset, always char boundary
    pub anchor: usize, // byte offset, always char boundary
    pub scroll_x: f32,
    pub focused: bool,
    pub caret_visible: bool,
    pub placeholder: String,
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut i = idx.min(s.len()).saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 {
        let p = prev_char_boundary(s, i);
        if !s[p..i].chars().next().is_some_and(|c| c.is_whitespace() || c == '/' || c == '.' || c == '-') {
            break;
        }
        i = p;
    }
    while i > 0 {
        let p = prev_char_boundary(s, i);
        if s[p..i].chars().next().is_some_and(|c| c.is_whitespace() || c == '/' || c == '.' || c == '-') {
            break;
        }
        i = p;
    }
    i
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() {
        let n = next_char_boundary(s, i);
        if s[i..n].chars().next().is_some_and(|c| c.is_whitespace() || c == '/' || c == '.' || c == '-') {
            break;
        }
        i = n;
    }
    while i < s.len() {
        let n = next_char_boundary(s, i);
        if !s[i..n].chars().next().is_some_and(|c| c.is_whitespace() || c == '/' || c == '.' || c == '-') {
            break;
        }
        i = n;
    }
    i
}

fn byte_to_utf16_pos(s: &str, byte_idx: usize) -> u32 {
    s[..byte_idx.min(s.len())].encode_utf16().count() as u32
}

fn utf16_to_byte_pos(s: &str, utf16_idx: u32) -> usize {
    let mut count = 0u32;
    for (bi, ch) in s.char_indices() {
        if count >= utf16_idx {
            return bi;
        }
        count += ch.len_utf16() as u32;
    }
    s.len()
}

impl NativeTextInput {
    pub fn new(placeholder: &str) -> Self {
        Self {
            placeholder: placeholder.to_string(),
            caret_visible: true,
            ..Default::default()
        }
    }

    pub fn set_text(&mut self, s: &str) {
        self.text = s.to_string();
        self.caret = self.text.len();
        self.anchor = self.text.len();
        self.scroll_x = 0.0;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
        self.caret_visible = true;
    }

    pub fn select_word_at(&mut self, byte_idx: usize) {
        if self.text.is_empty() {
            self.anchor = 0;
            self.caret = 0;
            return;
        }
        let is_delim = |c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '/' | '?' | '&' | '=' | '#' | '.' | ':' | '-' | '_' | ',' | ';' | '@' | '+'
                )
        };
        let mut idx = byte_idx.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        // Pick the char at `idx`, or immediately before `idx` if at end of string
        let target_char = self.text[idx..]
            .chars()
            .next()
            .or_else(|| self.text[..idx].chars().last());
        let Some(ch) = target_char else {
            return;
        };
        let want_delim = is_delim(ch);
        let mut start = idx;
        while start > 0 {
            let Some(prev) = self.text[..start].chars().last() else {
                break;
            };
            if is_delim(prev) != want_delim {
                break;
            }
            start -= prev.len_utf8();
        }
        let mut end = idx;
        while end < self.text.len() {
            let Some(next) = self.text[end..].chars().next() else {
                break;
            };
            if is_delim(next) != want_delim {
                break;
            }
            end += next.len_utf8();
        }
        self.anchor = start;
        self.caret = end;
        self.caret_visible = true;
    }

    pub fn selection_range(&self) -> (usize, usize) {
        if self.anchor <= self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    pub fn selected_text(&self) -> &str {
        let (a, b) = self.selection_range();
        &self.text[a..b]
    }

    pub fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (a, b) = self.selection_range();
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
        self.caret_visible = true;
        true
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.delete_selection();
        let pos = self.caret.min(self.text.len());
        self.text.insert_str(pos, s);
        let new_pos = pos + s.len();
        self.caret = new_pos;
        self.anchor = new_pos;
        self.caret_visible = true;
    }

    pub fn backspace(&mut self, ctrl: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        let prev = if ctrl {
            prev_word_boundary(&self.text, self.caret)
        } else {
            prev_char_boundary(&self.text, self.caret)
        };
        self.text.replace_range(prev..self.caret, "");
        self.caret = prev;
        self.anchor = prev;
        self.caret_visible = true;
        true
    }

    pub fn delete(&mut self, ctrl: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.caret >= self.text.len() {
            return false;
        }
        let next = if ctrl {
            next_word_boundary(&self.text, self.caret)
        } else {
            next_char_boundary(&self.text, self.caret)
        };
        self.text.replace_range(self.caret..next, "");
        self.caret_visible = true;
        true
    }

    pub fn move_left(&mut self, shift: bool, ctrl: bool) {
        if !shift && self.has_selection() {
            let (a, _) = self.selection_range();
            self.caret = a;
            self.anchor = a;
        } else {
            self.caret = if ctrl {
                prev_word_boundary(&self.text, self.caret)
            } else {
                prev_char_boundary(&self.text, self.caret)
            };
            if !shift {
                self.anchor = self.caret;
            }
        }
        self.caret_visible = true;
    }

    pub fn move_right(&mut self, shift: bool, ctrl: bool) {
        if !shift && self.has_selection() {
            let (_, b) = self.selection_range();
            self.caret = b;
            self.anchor = b;
        } else {
            self.caret = if ctrl {
                next_word_boundary(&self.text, self.caret)
            } else {
                next_char_boundary(&self.text, self.caret)
            };
            if !shift {
                self.anchor = self.caret;
            }
        }
        self.caret_visible = true;
    }

    pub fn move_home(&mut self, shift: bool) {
        self.caret = 0;
        if !shift {
            self.anchor = 0;
        }
        self.caret_visible = true;
    }

    pub fn move_end(&mut self, shift: bool) {
        self.caret = self.text.len();
        if !shift {
            self.anchor = self.caret;
        }
        self.caret_visible = true;
    }

    pub fn apply_inline_autocomplete(&mut self, typed: &str, full: &str) -> bool {
        if !self.focused
            || typed.is_empty()
            || typed.chars().any(char::is_whitespace)
            || self.text != typed
            || !full.starts_with(typed)
            || full.len() <= typed.len()
        {
            return false;
        }
        self.text = full.to_string();
        self.anchor = typed.len();
        self.caret = full.len();
        true
    }

    #[cfg(test)]
    pub fn at_end(&self) -> bool {
        self.caret == self.text.len() && self.anchor == self.text.len()
    }

    pub fn copy_to_clipboard(&self, hwnd: HWND) {
        let sel = self.selected_text();
        if sel.is_empty() {
            return;
        }
        let mut wide: Vec<u16> = sel.encode_utf16().collect();
        wide.push(0);
        unsafe {
            if OpenClipboard(Some(hwnd)).is_err() {
                return;
            }
            let _ = EmptyClipboard();
            let byte_len = wide.len() * 2;
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                let ptr = GlobalLock(hmem) as *mut u16;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                    let _ = GlobalUnlock(hmem);
                    if SetClipboardData(
                        CF_UNICODETEXT_ID,
                        Some(windows::Win32::Foundation::HANDLE(hmem.0)),
                    )
                    .is_err()
                    {
                        let _ = GlobalFree(Some(HGLOBAL(hmem.0)));
                    }
                } else {
                    let _ = GlobalFree(Some(HGLOBAL(hmem.0)));
                }
            }
            let _ = CloseClipboard();
        }
    }

    pub fn cut_to_clipboard(&mut self, hwnd: HWND) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.copy_to_clipboard(hwnd);
        self.delete_selection()
    }

    pub fn paste_from_clipboard(&mut self, hwnd: HWND) -> bool {
        let text = unsafe {
            if OpenClipboard(Some(hwnd)).is_err() {
                return false;
            }
            let mut out = String::new();
            if let Ok(handle) = GetClipboardData(CF_UNICODETEXT_ID) {
                let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
                let ptr = GlobalLock(hmem) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 65536 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    out = String::from_utf16_lossy(slice)
                        .replace(['\r', '\n'], " ");
                    let _ = GlobalUnlock(hmem);
                }
            }
            let _ = CloseClipboard();
            out
        };
        if text.is_empty() {
            return false;
        }
        self.insert_str(&text);
        true
    }

    pub fn hit_test_x(&self, shared: &D2dShared, fmt: &IDWriteTextFormat, local_x: f32) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        with_utf16_slice(&self.text, |wide| unsafe {
            let Ok(layout) = shared.dw.CreateTextLayout(wide, fmt, 8192.0, 64.0) else {
                return self.text.len();
            };
            let mut trailing = windows_core::BOOL(0);
            let mut inside = windows_core::BOOL(0);
            let mut metrics = DWRITE_HIT_TEST_METRICS::default();
            if layout
                .HitTestPoint(
                    (local_x + self.scroll_x).max(0.0),
                    32.0,
                    &mut trailing,
                    &mut inside,
                    &mut metrics,
                )
                .is_ok()
            {
                let pos = metrics.textPosition + if trailing.as_bool() { metrics.length } else { 0 };
                return utf16_to_byte_pos(&self.text, pos);
            }
            self.text.len()
        })
    }

    pub fn draw(
        &mut self,
        ctx: &DrawCtx<'_>,
        fmt: &IDWriteTextFormat,
        rect: (f32, f32, f32, f32),
        colors: TextInputColors,
    ) {
        let (l, t, r, b) = rect;
        let view_w = (r - l).max(4.0);
        let h = (b - t).max(4.0);
        if self.text.is_empty() {
            self.scroll_x = 0.0;
            if !self.placeholder.is_empty() {
                ctx.draw_text(&self.placeholder, fmt, l, t, r, b, colors.placeholder);
            }
            if self.focused && self.caret_visible {
                ctx.fill_rect(l, t + 4.0, l + 1.5, b - 4.0, colors.caret);
            }
            return;
        }

        let Some(layout) = ctx.create_layout(&self.text, fmt, 8192.0, h) else {
            ctx.draw_text(&self.text, fmt, l, t, r, b, colors.text);
            return;
        };

        let caret_u16 = byte_to_utf16_pos(&self.text, self.caret);
        let mut caret_x = 0.0f32;
        let mut caret_y = 0.0f32;
        let mut hm = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestTextPosition(caret_u16, false, &mut caret_x, &mut caret_y, &mut hm);
        }
        // Keep caret visible within [l, r]; anchor select-all at start so domain stays visible
        if self.anchor == 0 && self.caret == self.text.len() {
            self.scroll_x = 0.0;
        } else if caret_x - self.scroll_x > view_w - 4.0 {
            self.scroll_x = (caret_x - view_w + 12.0).max(0.0);
        } else if caret_x - self.scroll_x < 0.0 {
            self.scroll_x = (caret_x - 8.0).max(0.0);
        }

        unsafe {
            ctx.rt.PushAxisAlignedClip(
                &rect_f(l, t, r, b),
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }

        if self.focused && self.has_selection() {
            let (sa, sb) = self.selection_range();
            let u16_a = byte_to_utf16_pos(&self.text, sa);
            let u16_b = byte_to_utf16_pos(&self.text, sb);
            let (mut x0, mut y0, mut x1, mut y1) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let mut m0 = DWRITE_HIT_TEST_METRICS::default();
            let mut m1 = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = layout.HitTestTextPosition(u16_a, false, &mut x0, &mut y0, &mut m0);
                let _ = layout.HitTestTextPosition(u16_b, false, &mut x1, &mut y1, &mut m1);
            }
            ctx.fill_rect(
                l + x0 - self.scroll_x,
                t + 3.0,
                l + x1 - self.scroll_x,
                b - 3.0,
                colors.selection,
            );
        }

        ctx.set_color(colors.text);
        unsafe {
            ctx.rt.DrawTextLayout(
                D2D_POINT_2F {
                    X: l - self.scroll_x,
                    Y: t,
                },
                &layout,
                ctx.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }

        if self.focused && self.caret_visible {
            let cx = l + caret_x - self.scroll_x;
            ctx.fill_rect(cx, t + 4.0, cx + 1.5, b - 4.0, colors.caret);
        }

        unsafe {
            ctx.rt.PopAxisAlignedClip();
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TextInputColors {
    pub text: D2D1_COLOR_F,
    pub placeholder: D2D1_COLOR_F,
    pub selection: D2D1_COLOR_F,
    pub caret: D2D1_COLOR_F,
}

impl TextInputColors {
    pub const DEFAULT_DARK: Self = Self {
        text: rgb_f(241, 245, 249),
        placeholder: rgb_f(100, 116, 139),
        selection: rgba(96, 165, 250, 0.35),
        caret: rgb_f(241, 245, 249),
    };
}

pub struct VsyncTicker {
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for VsyncTicker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VsyncTicker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl VsyncTicker {
    pub fn new() -> Self {
        Self {
            running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn start(&self, hwnd: HWND, msg_id: u32) {
        use std::sync::atomic::Ordering;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::Graphics::Dwm::DwmFlush;
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.pending.store(false, Ordering::Release);
        let running = self.running.clone();
        let pending = self.pending.clone();
        let raw_hwnd = hwnd.0 as isize;
        let spawned = std::thread::Builder::new()
            .name("edgey-vsync".to_string())
            .spawn(move || {
                while running.load(Ordering::Relaxed) {
                    let res = unsafe { DwmFlush() };
                    if res.is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    if !pending.swap(true, Ordering::AcqRel) {
                        let h = HWND(raw_hwnd as *mut _);
                        let posted = unsafe { PostMessageW(Some(h), msg_id, WPARAM(0), LPARAM(0)) };
                        if posted.is_err() {
                            running.store(false, Ordering::SeqCst);
                            pending.store(false, Ordering::Release);
                            break;
                        }
                    }
                }
            });
        if spawned.is_err() {
            self.running.store(false, Ordering::SeqCst);
            self.pending.store(false, Ordering::Release);
        }
    }

    pub fn ack_frame(&self) {
        self.pending.store(false, std::sync::atomic::Ordering::Release);
    }

    pub fn stop(&self) {
        use std::sync::atomic::Ordering;
        self.running.store(false, Ordering::SeqCst);
        self.pending.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_text_input_edit_select_and_autocomplete() {
        let mut inp = NativeTextInput::new("Search...");
        inp.focused = true;
        inp.insert_str("git");
        assert_eq!(inp.text, "git");
        assert!(inp.at_end());

        // Valid inline autocomplete
        assert!(inp.apply_inline_autocomplete("git", "github.com"));
        assert_eq!(inp.text, "github.com");
        assert_eq!(inp.selected_text(), "hub.com");

        // Reject autocomplete when whitespace present or prefix mismatch
        inp.set_text("g ");
        assert!(!inp.apply_inline_autocomplete("g ", "github.com"));
        assert_eq!(inp.text, "g ");

        // Word backspace & selection
        inp.set_text("hello world");
        assert!(inp.backspace(true));
        assert_eq!(inp.text, "hello ");
        inp.select_all();
        assert_eq!(inp.selected_text(), "hello ");
        inp.insert_str("rust");
        assert_eq!(inp.text, "rust");
        inp.move_left(true, false);
        assert_eq!(inp.selected_text(), "t");
        inp.move_home(false);
        assert_eq!(inp.caret, 0);
        inp.move_end(true);
        assert_eq!(inp.selected_text(), "rust");

        // Token selection for URL segments
        inp.set_text("https://github.com/robbss/edgey-browser");
        inp.select_word_at(10); // inside "github"
        assert_eq!(inp.selected_text(), "github");
        inp.select_word_at(20); // inside "robbss"
        assert_eq!(inp.selected_text(), "robbss");
        inp.select_word_at(6); // inside "://"
        assert_eq!(inp.selected_text(), "://");
    }

    #[test]
    fn hex_color_parsing() {
        let c = parse_hex_color("#10b981").unwrap();
        assert!((c.r - 16.0 / 255.0).abs() < 0.01);
        assert!((c.g - 185.0 / 255.0).abs() < 0.01);
        assert!(parse_hex_color("nope").is_none());
        assert!(parse_hex_color("€€").is_none());
        assert!(parse_hex_color("€").is_none());
    }

    #[test]
    fn grayscale_pbgra_converts_colors_and_preserves_alpha() {
        let mut pixels = vec![
            0, 0, 255, 255,     // pure red (opaque) -> luma 54
            0, 255, 0, 255,     // pure green (opaque) -> luma 182
            255, 0, 0, 255,     // pure blue (opaque) -> luma 19
            200, 100, 50, 0,    // fully transparent -> luma clamped to 0, alpha 0
            0, 0, 100, 100,     // premultiplied red (alpha 100) -> luma <= 100, alpha 100
        ];
        grayscale_pbgra_in_place(&mut pixels);
        assert_eq!(&pixels[0..4], &[54, 54, 54, 255]);
        assert_eq!(&pixels[4..8], &[182, 182, 182, 255]);
        assert_eq!(&pixels[8..12], &[19, 19, 19, 255]);
        assert_eq!(&pixels[12..16], &[0, 0, 0, 0]);
        assert_eq!(pixels[19], 100);
        assert_eq!(pixels[16], pixels[17]);
        assert_eq!(pixels[17], pixels[18]);
        assert!(pixels[16] <= pixels[19]);
    }
}
