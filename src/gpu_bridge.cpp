#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <d2d1_1.h>
#include <dwrite.h>
#include <dcomp.h>
#include <wincodec.h>
#include <bluetoothapis.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

static const GUID kIID_IStream = { 0x0000000C, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
typedef HRESULT (WINAPI *FnCreateStreamOverRas)(IUnknown*, REFIID, void**);
static HRESULT create_stream_over_ras(IUnknown* ras, IStream** out) {
    static FnCreateStreamOverRas p_fn = nullptr;
    if (!p_fn) {
        HMODULE m = LoadLibraryW(L"shcore.dll");
        if (m) p_fn = (FnCreateStreamOverRas)GetProcAddress(m, "CreateStreamOverRandomAccessStream");
    }
    return p_fn ? p_fn(ras, kIID_IStream, (void**)out) : E_FAIL;
}

static ID3D11Device*        g_d3d = nullptr;
static IDXGIDevice*         g_dxgi = nullptr;
static ID2D1Factory1*       g_d2d_fac = nullptr;
static ID2D1Device*         g_d2d_dev = nullptr;
static ID2D1DeviceContext*  g_d2d_dc = nullptr;
static ID2D1SolidColorBrush* g_brush = nullptr;
static IDWriteFactory*      g_dw_fac = nullptr;
static IDCompositionDevice* g_dcomp = nullptr;
static IWICImagingFactory*  g_wic = nullptr;
static IDXGIOutput*         g_dxgi_out = nullptr;

// Font cache: [family_idx: 0=JetBrainsMono, 1=Segoe Fluent/MDL2 Icons][size_bucket][weight:0=reg,1=bold]
struct FontEntry {
    IDWriteTextFormat* fmt[3]; // align 0=left, 1=center, 2=right
    float size;
    int icon;
    int bold;
};
static FontEntry g_fonts[32];
static int g_font_cnt = 0;
static wchar_t g_ui_font[64] = L"JetBrainsMono NFM";
static wchar_t g_ico_font[64] = L"Segoe Fluent Icons";

static bool font_family_exists(IDWriteFontCollection* col, const wchar_t* name) {
    if (!col) return false;
    UINT32 idx = 0;
    BOOL exists = FALSE;
    col->FindFamilyName(name, &idx, &exists);
    return exists != FALSE;
}

static D2D1_COLOR_F rgba_to_d2d(uint32_t argb) {
    float a = ((argb >> 24) & 0xFF) / 255.0f;
    float r = ((argb >> 16) & 0xFF) / 255.0f;
    float g = ((argb >> 8)  & 0xFF) / 255.0f;
    float b = (argb & 0xFF) / 255.0f;
    return D2D1::ColorF(r, g, b, a);
}

static IDWriteTextFormat* get_font(int icon, float size, int bold, int align) {
    if (!g_dw_fac) return nullptr;
    if (align < 0 || align > 2) align = 0;
    for (int i = 0; i < g_font_cnt; i++) {
        if (g_fonts[i].icon == icon && g_fonts[i].bold == bold && (g_fonts[i].size - size) < 0.05f && (g_fonts[i].size - size) > -0.05f) {
            return g_fonts[i].fmt[align];
        }
    }
    if (g_font_cnt >= 32) return g_fonts[0].fmt[align];
    FontEntry& e = g_fonts[g_font_cnt];
    memset(&e, 0, sizeof(e));
    e.icon = icon;
    e.bold = bold;
    e.size = size;
    const wchar_t* fam = icon ? g_ico_font : g_ui_font;
    DWRITE_FONT_WEIGHT w = bold ? DWRITE_FONT_WEIGHT_BOLD : DWRITE_FONT_WEIGHT_NORMAL;
    for (int a = 0; a < 3; a++) {
        IDWriteTextFormat* tf = nullptr;
        if (SUCCEEDED(g_dw_fac->CreateTextFormat(fam, nullptr, w, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, L"en-us", &tf)) && tf) {
            tf->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            tf->SetTextAlignment(a == 1 ? DWRITE_TEXT_ALIGNMENT_CENTER : (a == 2 ? DWRITE_TEXT_ALIGNMENT_TRAILING : DWRITE_TEXT_ALIGNMENT_LEADING));
            tf->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            DWRITE_TRIMMING trim = { DWRITE_TRIMMING_GRANULARITY_CHARACTER, 0, 0 };
            IDWriteInlineObject* ell = nullptr;
            g_dw_fac->CreateEllipsisTrimmingSign(tf, &ell);
            tf->SetTrimming(&trim, ell);
            if (ell) ell->Release();
            e.fmt[a] = tf;
        }
    }
    g_font_cnt++;
    return e.fmt[align];
}

struct GpuSurface {
    HWND hwnd;
    IDCompositionTarget* target;
    IDCompositionVisual* visual;
    IDCompositionEffectGroup* eff;
    IDCompositionSurface* surface;
    ID2D1Bitmap1* active_bmp;
    POINT offset;
    int width;
    int height;
};

struct GpuBmp {
    ID2D1Bitmap1* bmp;
    int w;
    int h;
};

extern "C" {

int gpu_init() {
    if (g_dcomp) return 1;
    UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    D3D_FEATURE_LEVEL fl = D3D_FEATURE_LEVEL_11_0;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
    if (FAILED(hr) || !g_d3d) {
        hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, flags, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
    }
    if (FAILED(hr) || !g_d3d) return 0;

    if (FAILED(g_d3d->QueryInterface(__uuidof(IDXGIDevice), (void**)&g_dxgi)) || !g_dxgi) return 0;

    D2D1_FACTORY_OPTIONS fo = {};
    if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory1), &fo, (void**)&g_d2d_fac)) || !g_d2d_fac) return 0;
    if (FAILED(g_d2d_fac->CreateDevice(g_dxgi, &g_d2d_dev)) || !g_d2d_dev) return 0;
    if (FAILED(g_d2d_dev->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE, &g_d2d_dc)) || !g_d2d_dc) return 0;

    g_d2d_dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    g_d2d_dc->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    g_d2d_dc->CreateSolidColorBrush(D2D1::ColorF(1, 1, 1, 1), &g_brush);

    if (FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown**)&g_dw_fac)) || !g_dw_fac) return 0;

    IDWriteFontCollection* col = nullptr;
    if (SUCCEEDED(g_dw_fac->GetSystemFontCollection(&col, FALSE)) && col) {
        if (font_family_exists(col, L"JetBrainsMono NFM")) wcscpy(g_ui_font, L"JetBrainsMono NFM");
        else if (font_family_exists(col, L"JetBrainsMono Nerd Font Mono")) wcscpy(g_ui_font, L"JetBrainsMono Nerd Font Mono");
        else if (font_family_exists(col, L"JetBrainsMono Nerd Font")) wcscpy(g_ui_font, L"JetBrainsMono Nerd Font");
        else if (font_family_exists(col, L"JetBrains Mono")) wcscpy(g_ui_font, L"JetBrains Mono");
        else wcscpy(g_ui_font, L"Consolas");

        if (font_family_exists(col, L"Segoe Fluent Icons")) wcscpy(g_ico_font, L"Segoe Fluent Icons");
        else wcscpy(g_ico_font, L"Segoe MDL2 Assets");
        col->Release();
    }

    if (FAILED(DCompositionCreateDevice(g_dxgi, __uuidof(IDCompositionDevice), (void**)&g_dcomp)) || !g_dcomp) return 0;

    CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, __uuidof(IWICImagingFactory), (void**)&g_wic);
    IDXGIAdapter* adp = nullptr;
    if (SUCCEEDED(g_dxgi->GetAdapter(&adp)) && adp) {
        adp->EnumOutputs(0, &g_dxgi_out);
        adp->Release();
    }
    return 1;
}

void gpu_shutdown() {
    if (g_dxgi_out) { g_dxgi_out->Release(); g_dxgi_out = nullptr; }
    for (int i = 0; i < g_font_cnt; i++) {
        for (int a = 0; a < 3; a++) {
            if (g_fonts[i].fmt[a]) g_fonts[i].fmt[a]->Release();
        }
    }
    g_font_cnt = 0;
    if (g_wic) { g_wic->Release(); g_wic = nullptr; }
    if (g_brush) { g_brush->Release(); g_brush = nullptr; }
    if (g_d2d_dc) { g_d2d_dc->Release(); g_d2d_dc = nullptr; }
    if (g_d2d_dev) { g_d2d_dev->Release(); g_d2d_dev = nullptr; }
    if (g_d2d_fac) { g_d2d_fac->Release(); g_d2d_fac = nullptr; }
    if (g_dw_fac) { g_dw_fac->Release(); g_dw_fac = nullptr; }
    if (g_dcomp) { g_dcomp->Release(); g_dcomp = nullptr; }
    if (g_dxgi) { g_dxgi->Release(); g_dxgi = nullptr; }
    if (g_d3d) { g_d3d->Release(); g_d3d = nullptr; }
}

GpuSurface* gpu_create_surface(HWND hwnd, int w, int h) {
    if (!g_dcomp || !hwnd) return nullptr;
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    GpuSurface* s = (GpuSurface*)calloc(1, sizeof(GpuSurface));
    s->hwnd = hwnd;
    s->width = w;
    s->height = h;
    if (FAILED(g_dcomp->CreateTargetForHwnd(hwnd, TRUE, &s->target)) || !s->target) {
        free(s);
        return nullptr;
    }
    if (FAILED(g_dcomp->CreateVisual(&s->visual)) || !s->visual) {
        s->target->Release();
        free(s);
        return nullptr;
    }
    s->target->SetRoot(s->visual);
    if (SUCCEEDED(g_dcomp->CreateEffectGroup(&s->eff)) && s->eff) {
        s->visual->SetEffect(s->eff);
    }
    g_dcomp->CreateSurface((UINT)w, (UINT)h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED, &s->surface);
    if (s->surface) s->visual->SetContent(s->surface);
    g_dcomp->Commit();
    return s;
}

void gpu_destroy_surface(GpuSurface* s) {
    if (!s) return;
    if (s->active_bmp) { s->active_bmp->Release(); s->active_bmp = nullptr; }
    if (s->surface) s->surface->Release();
    if (s->eff) s->eff->Release();
    if (s->visual) s->visual->Release();
    if (s->target) s->target->Release();
    free(s);
}

void gpu_set_opacity(GpuSurface* s, float opacity) {
    if (!s || !s->eff || !g_dcomp) return;
    if (opacity < 0.0f) opacity = 0.0f;
    if (opacity > 1.0f) opacity = 1.0f;
    s->eff->SetOpacity(opacity);
    g_dcomp->Commit();
}

void gpu_set_offset(GpuSurface* s, float dx, float dy) {
    if (!s || !s->visual || !g_dcomp) return;
    s->visual->SetOffsetX(dx);
    s->visual->SetOffsetY(dy);
    g_dcomp->Commit();
}

void gpu_set_visual_transform(GpuSurface* s, float opacity, float scale, float cx, float cy, float dx, float dy) {
    if (!s || !s->visual || !g_dcomp) return;
    if (s->eff) {
        if (opacity < 0.0f) opacity = 0.0f;
        if (opacity > 1.0f) opacity = 1.0f;
        s->eff->SetOpacity(opacity);
    }
    D2D1_MATRIX_3X2_F m = D2D1::Matrix3x2F::Scale(scale, scale, D2D1::Point2F(cx, cy))
                        * D2D1::Matrix3x2F::Translation(dx, dy);
    s->visual->SetTransform(m);
    g_dcomp->Commit();
}

int gpu_begin_frame(GpuSurface* s, int w, int h) {
    if (!s || !g_dcomp || !g_d2d_dc) return 0;
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    if (!s->surface || s->width != w || s->height != h) {
        if (s->surface) { s->surface->Release(); s->surface = nullptr; }
        s->width = w;
        s->height = h;
        if (FAILED(g_dcomp->CreateSurface((UINT)w, (UINT)h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED, &s->surface)) || !s->surface) {
            return 0;
        }
        s->visual->SetContent(s->surface);
    }
    IDXGISurface* dxgi_surf = nullptr;
    s->offset = {0, 0};
    HRESULT hr = s->surface->BeginDraw(nullptr, __uuidof(IDXGISurface), (void**)&dxgi_surf, &s->offset);
    if (FAILED(hr) || !dxgi_surf) return 0;

    D2D1_BITMAP_PROPERTIES1 props = D2D1::BitmapProperties1(
        D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
        96.0f, 96.0f
    );
    ID2D1Bitmap1* bmp = nullptr;
    hr = g_d2d_dc->CreateBitmapFromDxgiSurface(dxgi_surf, &props, &bmp);
    dxgi_surf->Release();
    if (FAILED(hr) || !bmp) {
        s->surface->EndDraw();
        return 0;
    }
    s->active_bmp = bmp;
    g_d2d_dc->SetTarget(bmp);
    g_d2d_dc->BeginDraw();
    g_d2d_dc->SetTransform(D2D1::Matrix3x2F::Translation((float)s->offset.x, (float)s->offset.y));
    g_d2d_dc->Clear(D2D1::ColorF(0, 0, 0, 0));
    return 1;
}

void gpu_end_frame(GpuSurface* s) {
    if (!s || !g_d2d_dc || !s->surface) return;
    g_d2d_dc->SetTransform(D2D1::Matrix3x2F::Identity());
    g_d2d_dc->EndDraw();
    g_d2d_dc->SetTarget(nullptr);
    if (s->active_bmp) {
        s->active_bmp->Release();
        s->active_bmp = nullptr;
    }
    s->surface->EndDraw();
    g_dcomp->Commit();
}

void gpu_commit() {
    if (g_dcomp) g_dcomp->Commit();
}

void gpu_release_surface_backing(GpuSurface* s) {
    if (!s || !g_dcomp) return;
    if (s->active_bmp) { s->active_bmp->Release(); s->active_bmp = nullptr; }
    if (s->visual) s->visual->SetContent(nullptr);
    if (s->surface) { s->surface->Release(); s->surface = nullptr; }
    s->width = 0;
    s->height = 0;
    g_dcomp->Commit();
}

int gpu_wait_vblank() {
    if (g_dxgi_out && SUCCEEDED(g_dxgi_out->WaitForVBlank())) return 1;
    return 0;
}

void gpu_fill_round_rect(float x, float y, float w, float h, float r, uint32_t argb) {
    if (!g_d2d_dc || !g_brush || w <= 0 || h <= 0) return;
    g_brush->SetColor(rgba_to_d2d(argb));
    D2D1_ROUNDED_RECT rr = { D2D1::RectF(x, y, x + w, y + h), r, r };
    g_d2d_dc->FillRoundedRectangle(&rr, g_brush);
}

void gpu_stroke_round_rect(float x, float y, float w, float h, float r, uint32_t argb, float stroke_w) {
    if (!g_d2d_dc || !g_brush || w <= 0 || h <= 0) return;
    g_brush->SetColor(rgba_to_d2d(argb));
    D2D1_ROUNDED_RECT rr = { D2D1::RectF(x, y, x + w, y + h), r, r };
    g_d2d_dc->DrawRoundedRectangle(&rr, g_brush, stroke_w, nullptr);
}

void gpu_fill_circle(float cx, float cy, float r, uint32_t argb) {
    if (!g_d2d_dc || !g_brush || r <= 0) return;
    g_brush->SetColor(rgba_to_d2d(argb));
    D2D1_ELLIPSE el = { D2D1::Point2F(cx, cy), r, r };
    g_d2d_dc->FillEllipse(&el, g_brush);
}

void gpu_draw_line(float x1, float y1, float x2, float y2, uint32_t argb, float stroke_w) {
    if (!g_d2d_dc || !g_brush) return;
    g_brush->SetColor(rgba_to_d2d(argb));
    g_d2d_dc->DrawLine(D2D1::Point2F(x1, y1), D2D1::Point2F(x2, y2), g_brush, stroke_w, nullptr);
}

void gpu_push_clip(float x, float y, float w, float h) {
    if (!g_d2d_dc) return;
    g_d2d_dc->PushAxisAlignedClip(D2D1::RectF(x, y, x + w, y + h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
}

void gpu_pop_clip() {
    if (g_d2d_dc) g_d2d_dc->PopAxisAlignedClip();
}

void gpu_draw_text(int icon, float size, int bold, int align, uint32_t argb, float x, float y, float w, float h, const wchar_t* text, int len) {
    if (!g_d2d_dc || !g_brush || !text || len <= 0) return;
    IDWriteTextFormat* tf = get_font(icon, size, bold, align);
    if (!tf) return;
    g_brush->SetColor(rgba_to_d2d(argb));
    D2D1_RECT_F rc = D2D1::RectF(x, y, x + w, y + h);
    g_d2d_dc->DrawText(text, (UINT32)len, tf, &rc, g_brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
}

float gpu_measure_text(int icon, float size, int bold, const wchar_t* text, int len) {
    if (!g_dw_fac || !text || len <= 0) return 0.0f;
    IDWriteTextFormat* tf = get_font(icon, size, bold, 0);
    if (!tf) return 0.0f;
    IDWriteTextLayout* lay = nullptr;
    if (FAILED(g_dw_fac->CreateTextLayout(text, (UINT32)len, tf, 4096.0f, 128.0f, &lay)) || !lay) return 0.0f;
    DWRITE_TEXT_METRICS tm = {};
    lay->GetMetrics(&tm);
    lay->Release();
    return tm.widthIncludingTrailingWhitespace;
}

GpuBmp* gpu_capture_hwnd_bmp(HWND hwnd, int pad_l, int pad_t, int cw, int ch, int use_screen, int sx, int sy) {
    if (!g_d2d_dc || cw <= 0 || ch <= 0) return nullptr;
    if (pad_l < 0) pad_l = 0;
    if (pad_t < 0) pad_t = 0;
    HDC scr = GetDC(nullptr);
    if (!scr) return nullptr;
    HDC mem = CreateCompatibleDC(scr);
    int full_w = use_screen ? cw : (pad_l + cw + 12);
    int full_h = use_screen ? ch : (pad_t + ch + 12);
    RECT wr = {};
    if (!use_screen && hwnd && GetWindowRect(hwnd, &wr)) {
        int ww = wr.right - wr.left;
        int wh = wr.bottom - wr.top;
        if (ww >= pad_l + cw && wh >= pad_t + ch) {
            full_w = ww;
            full_h = wh;
        }
    }
    BITMAPINFO bmi = {};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = full_w;
    bmi.bmiHeader.biHeight = -full_h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    void* bits = nullptr;
    HBITMAP dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0);
    GpuBmp* out = nullptr;
    if (dib && bits) {
        HGDIOBJ old = SelectObject(mem, dib);
        BOOL ok = FALSE;
        if (use_screen) {
            ok = BitBlt(mem, 0, 0, cw, ch, scr, sx, sy, SRCCOPY);
        } else if (hwnd) {
            ok = PrintWindow(hwnd, mem, 2);
        }
        if (ok) {
            uint32_t* base = (uint32_t*)bits + (use_screen ? 0 : ((size_t)pad_t * (size_t)full_w + (size_t)pad_l));
            for (int y = 0; y < ch; y++) {
                uint32_t* row = base + (size_t)y * (size_t)full_w;
                for (int x = 0; x < cw; x++) { row[x] |= 0xFF000000u; }
            }
            ID2D1Bitmap1* d2dbmp = nullptr;
            D2D1_BITMAP_PROPERTIES1 bp = D2D1::BitmapProperties1(
                D2D1_BITMAP_OPTIONS_NONE,
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
                96.0f, 96.0f
            );
            if (SUCCEEDED(g_d2d_dc->CreateBitmap(D2D1::SizeU((UINT)cw, (UINT)ch), base, (UINT)(full_w * 4), &bp, &d2dbmp)) && d2dbmp) {
                out = (GpuBmp*)calloc(1, sizeof(GpuBmp));
                out->bmp = d2dbmp;
                out->w = cw;
                out->h = ch;
            }
        }
        SelectObject(mem, old);
    }
    if (dib) DeleteObject(dib);
    DeleteDC(mem);
    ReleaseDC(nullptr, scr);
    return out;
}

static GpuBmp* bmp_from_wic_decoder(IWICBitmapDecoder* dec, int target_w, int target_h) {
    if (!dec || !g_wic || !g_d2d_dc) return nullptr;
    IWICBitmapFrameDecode* frame = nullptr;
    if (FAILED(dec->GetFrame(0, &frame)) || !frame) return nullptr;
    UINT sw = 0, sh = 0;
    frame->GetSize(&sw, &sh);
    if (sw == 0 || sh == 0) { frame->Release(); return nullptr; }

    IWICBitmapSource* src = frame;
    src->AddRef();

    // Optional center-crop & scale if target_w/h specified
    IWICBitmapClipper* clip = nullptr;
    IWICBitmapScaler* scaler = nullptr;
    if (target_w > 0 && target_h > 0) {
        double tr = (double)target_w / (double)target_h;
        double sr = (double)sw / (double)sh;
        WICRect cr = { 0, 0, (INT)sw, (INT)sh };
        if (sr > tr) {
            INT ncw = (INT)((double)sh * tr + 0.5);
            cr.X = ((INT)sw - ncw) / 2;
            cr.Width = ncw > 1 ? ncw : 1;
        } else if (sr < tr) {
            INT nch = (INT)((double)sw / tr + 0.5);
            cr.Y = ((INT)sh - nch) / 2;
            cr.Height = nch > 1 ? nch : 1;
        }
        if (SUCCEEDED(g_wic->CreateBitmapClipper(&clip)) && clip) {
            if (SUCCEEDED(clip->Initialize(src, &cr))) {
                src->Release();
                src = clip;
                src->AddRef();
            }
            clip->Release();
        }
        if (SUCCEEDED(g_wic->CreateBitmapScaler(&scaler)) && scaler) {
            if (SUCCEEDED(scaler->Initialize(src, (UINT)target_w, (UINT)target_h, WICBitmapInterpolationModeFant))) {
                src->Release();
                src = scaler;
                src->AddRef();
            }
            scaler->Release();
        }
    }

    IWICFormatConverter* conv = nullptr;
    GpuBmp* out = nullptr;
    if (SUCCEEDED(g_wic->CreateFormatConverter(&conv)) && conv) {
        if (SUCCEEDED(conv->Initialize(src, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0.0, WICBitmapPaletteTypeCustom))) {
            UINT fw = 0, fh = 0;
            conv->GetSize(&fw, &fh);
            ID2D1Bitmap1* d2dbmp = nullptr;
            D2D1_BITMAP_PROPERTIES1 bp = D2D1::BitmapProperties1(
                D2D1_BITMAP_OPTIONS_NONE,
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
                96.0f, 96.0f
            );
            if (SUCCEEDED(g_d2d_dc->CreateBitmapFromWicBitmap(conv, &bp, &d2dbmp)) && d2dbmp) {
                out = (GpuBmp*)calloc(1, sizeof(GpuBmp));
                out->bmp = d2dbmp;
                out->w = (int)fw;
                out->h = (int)fh;
            }
        }
        conv->Release();
    }
    src->Release();
    frame->Release();
    return out;
}

GpuBmp* gpu_bmp_from_pbgra(const uint8_t* px, int w, int h) {
    if (!g_d2d_dc || !px || w <= 0 || h <= 0) return nullptr;
    ID2D1Bitmap1* d2dbmp = nullptr;
    D2D1_BITMAP_PROPERTIES1 bp = D2D1::BitmapProperties1(
        D2D1_BITMAP_OPTIONS_NONE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
        96.0f, 96.0f
    );
    D2D1_SIZE_U sz = { (UINT32)w, (UINT32)h };
    if (SUCCEEDED(g_d2d_dc->CreateBitmap(sz, px, (UINT32)(w * 4), &bp, &d2dbmp)) && d2dbmp) {
        GpuBmp* out = (GpuBmp*)calloc(1, sizeof(GpuBmp));
        out->bmp = d2dbmp;
        out->w = w;
        out->h = h;
        return out;
    }
    return nullptr;
}

static int decoder_to_pbgra(IWICImagingFactory* wic, IWICBitmapDecoder* dec, int tw, int th, uint8_t* out_px) {
    if (!wic || !dec || !out_px || tw <= 0 || th <= 0) return 0;
    IWICBitmapFrameDecode* frame = nullptr;
    if (FAILED(dec->GetFrame(0, &frame)) || !frame) return 0;
    UINT sw = 0, sh = 0;
    frame->GetSize(&sw, &sh);
    if (sw == 0 || sh == 0) { frame->Release(); return 0; }
    IWICBitmapSource* src = frame;
    src->AddRef();

    double tr = (double)tw / (double)th;
    double sr = (double)sw / (double)sh;
    WICRect cr = { 0, 0, (INT)sw, (INT)sh };
    if (sr > tr) {
        INT ncw = (INT)((double)sh * tr + 0.5);
        cr.X = ((INT)sw - ncw) / 2;
        cr.Width = ncw > 1 ? ncw : 1;
    } else if (sr < tr) {
        INT nch = (INT)((double)sw / tr + 0.5);
        cr.Y = ((INT)sh - nch) / 2;
        cr.Height = nch > 1 ? nch : 1;
    }
    IWICBitmapClipper* clip = nullptr;
    if (SUCCEEDED(wic->CreateBitmapClipper(&clip)) && clip) {
        if (SUCCEEDED(clip->Initialize(src, &cr))) {
            src->Release(); src = clip; src->AddRef();
        }
        clip->Release();
    }
    IWICBitmapScaler* scaler = nullptr;
    if (SUCCEEDED(wic->CreateBitmapScaler(&scaler)) && scaler) {
        if (SUCCEEDED(scaler->Initialize(src, (UINT)tw, (UINT)th, WICBitmapInterpolationModeFant))) {
            src->Release(); src = scaler; src->AddRef();
        }
        scaler->Release();
    }
    IWICFormatConverter* conv = nullptr;
    int ok = 0;
    if (SUCCEEDED(wic->CreateFormatConverter(&conv)) && conv) {
        if (SUCCEEDED(conv->Initialize(src, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0.0, WICBitmapPaletteTypeCustom))) {
            if (SUCCEEDED(conv->CopyPixels(nullptr, (UINT)(tw * 4), (UINT)(tw * th * 4), out_px))) {
                ok = 1;
            }
        }
        conv->Release();
    }
    src->Release();
    frame->Release();
    return ok;
}

int wic_decode_file_pbgra(const wchar_t* path, int tw, int th, uint8_t* out_px) {
    if (!path || !out_px) return 0;
    HRESULT ci = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool did_co = (ci == S_OK || ci == S_FALSE);
    IWICImagingFactory* wic = nullptr;
    int ok = 0;
    if (SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, __uuidof(IWICImagingFactory), (void**)&wic)) && wic) {
        IWICBitmapDecoder* dec = nullptr;
        if (SUCCEEDED(wic->CreateDecoderFromFilename(path, nullptr, GENERIC_READ, WICDecodeMetadataCacheOnLoad, &dec)) && dec) {
            ok = decoder_to_pbgra(wic, dec, tw, th, out_px);
            dec->Release();
        }
        wic->Release();
    }
    if (did_co) CoUninitialize();
    return ok;
}

int wic_decode_winrt_stream_pbgra(IUnknown* winrt_ras, int tw, int th, uint8_t* out_px) {
    if (!winrt_ras || !out_px) return 0;
    HRESULT ci = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool did_co = (ci == S_OK || ci == S_FALSE);
    IWICImagingFactory* wic = nullptr;
    int ok = 0;
    if (SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, __uuidof(IWICImagingFactory), (void**)&wic)) && wic) {
        IStream* stm = nullptr;
        if (SUCCEEDED(create_stream_over_ras(winrt_ras, &stm)) && stm) {
            IWICBitmapDecoder* dec = nullptr;
            if (SUCCEEDED(wic->CreateDecoderFromStream(stm, nullptr, WICDecodeMetadataCacheOnLoad, &dec)) && dec) {
                ok = decoder_to_pbgra(wic, dec, tw, th, out_px);
                dec->Release();
            }
            stm->Release();
        }
        wic->Release();
    }
    if (did_co) CoUninitialize();
    return ok;
}

GpuBmp* gpu_bmp_from_file(const wchar_t* path, int target_w, int target_h) {
    if (!g_wic || !path) return nullptr;
    IWICBitmapDecoder* dec = nullptr;
    if (FAILED(g_wic->CreateDecoderFromFilename(path, nullptr, GENERIC_READ, WICDecodeMetadataCacheOnLoad, &dec)) || !dec) return nullptr;
    GpuBmp* out = bmp_from_wic_decoder(dec, target_w, target_h);
    dec->Release();
    return out;
}

GpuBmp* gpu_bmp_from_winrt_stream(IUnknown* winrt_ras, int target_w, int target_h) {
    if (!g_wic || !winrt_ras) return nullptr;
    IStream* stm = nullptr;
    if (FAILED(create_stream_over_ras(winrt_ras, &stm)) || !stm) return nullptr;
    IWICBitmapDecoder* dec = nullptr;
    GpuBmp* out = nullptr;
    if (SUCCEEDED(g_wic->CreateDecoderFromStream(stm, nullptr, WICDecodeMetadataCacheOnLoad, &dec)) && dec) {
        out = bmp_from_wic_decoder(dec, target_w, target_h);
        dec->Release();
    }
    stm->Release();
    return out;
}

GpuBmp* gpu_bmp_from_hicon(HICON hicon) {
    if (!g_wic || !g_d2d_dc || !hicon) return nullptr;
    IWICBitmap* wb = nullptr;
    if (FAILED(g_wic->CreateBitmapFromHICON(hicon, &wb)) || !wb) return nullptr;
    IWICFormatConverter* conv = nullptr;
    GpuBmp* out = nullptr;
    if (SUCCEEDED(g_wic->CreateFormatConverter(&conv)) && conv) {
        if (SUCCEEDED(conv->Initialize(wb, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0.0, WICBitmapPaletteTypeCustom))) {
            UINT fw = 0, fh = 0;
            conv->GetSize(&fw, &fh);
            ID2D1Bitmap1* d2dbmp = nullptr;
            D2D1_BITMAP_PROPERTIES1 bp = D2D1::BitmapProperties1(
                D2D1_BITMAP_OPTIONS_NONE,
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
                96.0f, 96.0f
            );
            if (SUCCEEDED(g_d2d_dc->CreateBitmapFromWicBitmap(conv, &bp, &d2dbmp)) && d2dbmp) {
                out = (GpuBmp*)calloc(1, sizeof(GpuBmp));
                out->bmp = d2dbmp;
                out->w = (int)fw;
                out->h = (int)fh;
            }
        }
        conv->Release();
    }
    wb->Release();
    return out;
}

void gpu_destroy_bmp(GpuBmp* b) {
    if (!b) return;
    if (b->bmp) b->bmp->Release();
    free(b);
}

void gpu_draw_bmp_rounded(GpuBmp* b, float x, float y, float w, float h, float r, float opacity) {
    if (!g_d2d_dc || !b || !b->bmp || b->w <= 0 || b->h <= 0 || w <= 0 || h <= 0) return;
    if (r <= 0.1f) {
        D2D1_RECT_F dst = D2D1::RectF(x, y, x + w, y + h);
        g_d2d_dc->DrawBitmap(b->bmp, &dst, opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
        return;
    }
    D2D1_BITMAP_BRUSH_PROPERTIES1 bbp = D2D1::BitmapBrushProperties1(
        D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
    );
    D2D1_BRUSH_PROPERTIES bp = D2D1::BrushProperties(opacity, D2D1::Matrix3x2F::Scale(w / (float)b->w, h / (float)b->h) * D2D1::Matrix3x2F::Translation(x, y));
    ID2D1BitmapBrush1* bb = nullptr;
    if (SUCCEEDED(g_d2d_dc->CreateBitmapBrush(b->bmp, &bbp, &bp, &bb)) && bb) {
        D2D1_ROUNDED_RECT rr = { D2D1::RectF(x, y, x + w, y + h), r, r };
        g_d2d_dc->FillRoundedRectangle(&rr, bb);
        bb->Release();
    }
}

void gpu_draw_bmp_raw_fit(GpuBmp* b, float x, float y, float w, float h) {
    if (!g_d2d_dc || !b || !b->bmp) return;
    D2D1_RECT_F dst = D2D1::RectF(x, y, x + w, y + h);
    g_d2d_dc->DrawBitmap(b->bmp, &dst, 1.0f, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
}

void gpu_draw_bmp_raw_alpha(GpuBmp* b, float x, float y, float w, float h, float opacity) {
    if (!g_d2d_dc || !b || !b->bmp) return;
    D2D1_RECT_F dst = D2D1::RectF(x, y, x + w, y + h);
    g_d2d_dc->DrawBitmap(b->bmp, &dst, opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
}

void gpu_draw_bmp_radial_reveal(GpuBmp* b, float x, float y, float w, float h, float cx, float cy, float radius, float zoom, uint32_t ring_argb) {
    if (!g_d2d_dc || !g_d2d_fac || !b || !b->bmp || b->w <= 0 || b->h <= 0 || radius <= 0.5f) return;
    float zw = w * zoom;
    float zh = h * zoom;
    float zx = x - (zw - w) * 0.5f;
    float zy = y - (zh - h) * 0.5f;
    D2D1_BITMAP_BRUSH_PROPERTIES1 bbp = D2D1::BitmapBrushProperties1(
        D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
    );
    D2D1_BRUSH_PROPERTIES bp = D2D1::BrushProperties(1.0f, D2D1::Matrix3x2F::Scale(zw / (float)b->w, zh / (float)b->h) * D2D1::Matrix3x2F::Translation(zx, zy));
    ID2D1BitmapBrush1* bb = nullptr;
    ID2D1EllipseGeometry* geo = nullptr;
    D2D1_ELLIPSE el = { D2D1::Point2F(cx, cy), radius, radius };
    if (SUCCEEDED(g_d2d_fac->CreateEllipseGeometry(&el, &geo)) && geo) {
        if (SUCCEEDED(g_d2d_dc->CreateBitmapBrush(b->bmp, &bbp, &bp, &bb)) && bb) {
            g_d2d_dc->FillGeometry(geo, bb, nullptr);
            bb->Release();
        }
        if ((ring_argb >> 24) > 0 && g_brush) {
            g_brush->SetColor(rgba_to_d2d(ring_argb));
            g_d2d_dc->DrawEllipse(&el, g_brush, 2.5f, nullptr);
        }
        geo->Release();
    }
}

static ID2D1BitmapBrush1* create_scaled_bmp_brush(GpuBmp* b, float w, float h, float zoom, float opacity) {
    if (!g_d2d_dc || !b || !b->bmp || b->w <= 0 || b->h <= 0) return nullptr;
    float zw = w * zoom;
    float zh = h * zoom;
    float zx = -(zw - w) * 0.5f;
    float zy = -(zh - h) * 0.5f;
    D2D1_BITMAP_BRUSH_PROPERTIES1 bbp = D2D1::BitmapBrushProperties1(
        D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
    );
    D2D1_BRUSH_PROPERTIES bp = D2D1::BrushProperties(
        opacity,
        D2D1::Matrix3x2F::Scale(zw / (float)b->w, zh / (float)b->h) * D2D1::Matrix3x2F::Translation(zx, zy)
    );
    ID2D1BitmapBrush1* bb = nullptr;
    g_d2d_dc->CreateBitmapBrush(b->bmp, &bbp, &bp, &bb);
    return bb;
}

static void draw_poly_path(const D2D1_POINT_2F* pts, int cnt, ID2D1Brush* fill, uint32_t stroke_argb, float sw) {
    if (!g_d2d_fac || !g_d2d_dc || !pts || cnt < 3) return;
    ID2D1PathGeometry* path = nullptr;
    if (SUCCEEDED(g_d2d_fac->CreatePathGeometry(&path)) && path) {
        ID2D1GeometrySink* sink = nullptr;
        if (SUCCEEDED(path->Open(&sink)) && sink) {
            sink->BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            for (int i = 1; i < cnt; i++) sink->AddLine(pts[i]);
            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
            sink->Close();
            sink->Release();
        }
        if (fill) g_d2d_dc->FillGeometry(path, fill, nullptr);
        if ((stroke_argb >> 24) > 0 && g_brush && sw > 0.1f) {
            g_brush->SetColor(rgba_to_d2d(stroke_argb));
            g_d2d_dc->DrawGeometry(path, g_brush, sw, nullptr);
        }
        path->Release();
    }
}

void gpu_draw_wallpaper_transition(
    GpuBmp* old_b, GpuBmp* new_b,
    float w, float h, float cx, float cy,
    float e, int mode, uint32_t primary_rgb, uint32_t sec_rgb
) {
    if (!g_d2d_dc || !g_d2d_fac || !new_b || !new_b->bmp) return;
    if (e < 0.0f) e = 0.0f;
    if (e > 1.0f) e = 1.0f;
    uint32_t glow_a = (uint32_t)((1.0f - e) * 205.0f);
    uint32_t ring_p = (glow_a << 24) | (primary_rgb & 0x00FFFFFF);
    uint32_t ring_s = ((glow_a / 2) << 24) | (sec_rgb & 0x00FFFFFF);

    if (mode == 4) {
        // Mode 4: Cinema Zoom Dissolve
        if (old_b && old_b->bmp) {
            // Never shrink old wallpaper below 1.0x (prevents exposing bottom desktop repaint seam)
            float oz = 1.0f + 0.025f * e;
            float ow = w * oz, oh = h * oz;
            D2D1_RECT_F od = D2D1::RectF(-(ow - w) * 0.5f, -(oh - h) * 0.5f, -(ow - w) * 0.5f + ow, -(oh - h) * 0.5f + oh);
            g_d2d_dc->DrawBitmap(old_b->bmp, &od, 1.0f - e * 0.85f, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
        }
        float nz = 1.06f - 0.06f * e;
        float nw = w * nz, nh = h * nz;
        D2D1_RECT_F nd = D2D1::RectF(-(nw - w) * 0.5f, -(nh - h) * 0.5f, -(nw - w) * 0.5f + nw, -(nh - h) * 0.5f + nh);
        g_d2d_dc->DrawBitmap(new_b->bmp, &nd, e, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
        return;
    }

    // Modes 0..3 draw previous wallpaper as base first (full bounds >= 1.0x so desktop repaint never peeks through)
    if (old_b && old_b->bmp) {
        float oz = 1.0f;
        float ow = w * oz, oh = h * oz;
        D2D1_RECT_F od = D2D1::RectF(-(ow - w) * 0.5f, -(oh - h) * 0.5f, -(ow - w) * 0.5f + ow, -(oh - h) * 0.5f + oh);
        g_d2d_dc->DrawBitmap(old_b->bmp, &od, 1.0f, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, nullptr, nullptr);
    }

    float zoom = 1.045f - 0.045f * e;
    ID2D1BitmapBrush1* bb = create_scaled_bmp_brush(new_b, w, h, zoom, 1.0f);
    if (!bb) return;

    if (mode == 0) {
        // Mode 0: Radial Iris Burst + Accent Halo Ring
        float dx = cx > (w - cx) ? cx : (w - cx);
        float dy = cy > (h - cy) ? cy : (h - cy);
        float max_r = sqrtf(dx * dx + dy * dy) * 1.06f;
        float rad = max_r * e;
        if (rad > 0.5f) {
            D2D1_ELLIPSE el = { D2D1::Point2F(cx, cy), rad, rad };
            ID2D1EllipseGeometry* geo = nullptr;
            if (SUCCEEDED(g_d2d_fac->CreateEllipseGeometry(&el, &geo)) && geo) {
                g_d2d_dc->FillGeometry(geo, bb, nullptr);
                if (glow_a > 2 && g_brush) {
                    D2D1_ELLIPSE el2 = { D2D1::Point2F(cx, cy), rad + 5.0f, rad + 5.0f };
                    g_brush->SetColor(rgba_to_d2d(ring_s));
                    g_d2d_dc->DrawEllipse(&el2, g_brush, 4.0f, nullptr);
                    g_brush->SetColor(rgba_to_d2d(ring_p));
                    g_d2d_dc->DrawEllipse(&el, g_brush, 2.5f, nullptr);
                }
                geo->Release();
            }
        }
    } else if (mode == 1) {
        // Mode 1: Staggered Diagonal Blades Wipe
        float skew = h * 0.24f;
        const int slices = 7;
        float sw_slice = (w + skew + 16.0f) / (float)slices;
        for (int i = 0; i < slices; i++) {
            float delay = (float)i * 0.045f;
            float span = 1.0f - (float)(slices - 1) * 0.045f;
            float t = (e - delay) / span;
            if (t <= 0.0f) continue;
            if (t > 1.0f) t = 1.0f;
            float se = 1.0f - powf(1.0f - t, 3.0f);
            float x0 = -skew + (float)i * sw_slice - 2.0f;
            float cw = (sw_slice + 6.0f) * se;
            D2D1_POINT_2F pts[4] = {
                D2D1::Point2F(x0 + skew, 0.0f),
                D2D1::Point2F(x0 + skew + cw, 0.0f),
                D2D1::Point2F(x0 + cw, h),
                D2D1::Point2F(x0, h)
            };
            draw_poly_path(pts, 4, bb, se < 0.99f ? ring_p : 0, 1.8f);
        }
    } else if (mode == 2) {
        // Mode 2: Center Aperture Curtain Reveal
        float half = (w * 0.52f) * e;
        float mx = w * 0.5f;
        if (half > 0.5f) {
            D2D1_RECT_F rc = D2D1::RectF(mx - half, 0.0f, mx + half, h);
            g_d2d_dc->FillRectangle(&rc, bb);
            if (glow_a > 2 && g_brush) {
                g_brush->SetColor(rgba_to_d2d(ring_p));
                g_d2d_dc->DrawLine(D2D1::Point2F(mx - half, 0.0f), D2D1::Point2F(mx - half, h), g_brush, 2.5f, nullptr);
                g_d2d_dc->DrawLine(D2D1::Point2F(mx + half, 0.0f), D2D1::Point2F(mx + half, h), g_brush, 2.5f, nullptr);
            }
        }
    } else {
        // Mode 3: Diamond Starburst Wipe
        float dx = cx > (w - cx) ? cx : (w - cx);
        float dy = cy > (h - cy) ? cy : (h - cy);
        float rx = dx * 2.08f * e + 2.0f;
        float ry = dy * 2.08f * e + 2.0f;
        D2D1_POINT_2F pts[4] = {
            D2D1::Point2F(cx, cy - ry),
            D2D1::Point2F(cx + rx, cy),
            D2D1::Point2F(cx, cy + ry),
            D2D1::Point2F(cx - rx, cy)
        };
        draw_poly_path(pts, 4, bb, ring_p, 2.5f);
    }

    bb->Release();
}

static const GUID kIID_IRadioStatics = { 0x5fb6a12e, 0x67cb, 0x46ae, { 0xaa,0xe9, 0x65,0x91,0x9f,0x86,0xef,0xf4 } };
static const GUID kIID_IAsyncInfoRT  = { 0x00000036, 0x0000, 0x0000, { 0xC0,0x00, 0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID kBtSvcGuids[5] = {
    { 0x0000110B, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // A2DP Sink
    { 0x0000111E, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // Handsfree
    { 0x00001108, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // Headset
    { 0x0000110E, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // AVRemoteControl
    { 0x00001124, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // HID
};

struct RtVtbl { void* m[16]; };
struct RtObj  { RtVtbl* v; };
typedef void* RT_HSTRING;

struct RtRuntime {
    HRESULT (WINAPI *RoInit)(int);
    void    (WINAPI *RoUninit)(void);
    HRESULT (WINAPI *RoAct)(RT_HSTRING, REFIID, void**);
    HRESULT (WINAPI *StrNew)(LPCWSTR, UINT32, RT_HSTRING*);
    HRESULT (WINAPI *StrDel)(RT_HSTRING);
    bool inited;
    bool loaded;
};

static bool rt_open(RtRuntime& rt) {
    memset(&rt, 0, sizeof(rt));
    static HMODULE m_rt = nullptr;
    static HMODULE m_st = nullptr;
    if (!m_rt) m_rt = LoadLibraryW(L"api-ms-win-core-winrt-l1-1-0.dll");
    if (!m_st) m_st = LoadLibraryW(L"api-ms-win-core-winrt-string-l1-1-0.dll");
    if (!m_rt || !m_st) return false;
    rt.RoInit   = (HRESULT (WINAPI*)(int))GetProcAddress(m_rt, "RoInitialize");
    rt.RoUninit = (void    (WINAPI*)(void))GetProcAddress(m_rt, "RoUninitialize");
    rt.RoAct    = (HRESULT (WINAPI*)(RT_HSTRING, REFIID, void**))GetProcAddress(m_rt, "RoGetActivationFactory");
    rt.StrNew   = (HRESULT (WINAPI*)(LPCWSTR, UINT32, RT_HSTRING*))GetProcAddress(m_st, "WindowsCreateString");
    rt.StrDel   = (HRESULT (WINAPI*)(RT_HSTRING))GetProcAddress(m_st, "WindowsDeleteString");
    if (!rt.RoInit || !rt.RoAct || !rt.StrNew || !rt.StrDel) return false;
    HRESULT hr = rt.RoInit(1 /* RO_INIT_MULTITHREADED */);
    rt.inited = (hr == S_OK || hr == S_FALSE);
    rt.loaded = SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE;
    return rt.loaded;
}

static void rt_close(RtRuntime& rt) {
    if (rt.inited && rt.RoUninit) rt.RoUninit();
}

static int rt_wait_async(void* op, int max_ms) {
    if (!op) return -1;
    RtObj* ai = nullptr;
    if (FAILED(((IUnknown*)op)->QueryInterface(kIID_IAsyncInfoRT, (void**)&ai)) || !ai) return -1;
    typedef HRESULT (STDMETHODCALLTYPE *FnGetStatus)(void*, int*);
    int st = 0; // AsyncStatus::Started = 0, Completed = 1
    int ticks = (max_ms / 10) + 1;
    for (int i = 0; i < ticks; i++) {
        if (FAILED(((FnGetStatus)ai->v->m[7])(ai, &st)) || st != 0) break;
        Sleep(10);
    }
    ((IUnknown*)ai)->Release();
    return st;
}

int gpu_get_radio_states(int* wifi_on, int* bt_on) {
    if (wifi_on) *wifi_on = -1;
    if (bt_on)   *bt_on   = -1;
    RtRuntime rt;
    if (!rt_open(rt)) return 0;
    RT_HSTRING hs = nullptr;
    const wchar_t* cls = L"Windows.Devices.Radios.Radio";
    rt.StrNew(cls, (UINT32)wcslen(cls), &hs);
    RtObj* stat = nullptr;
    HRESULT hr = hs ? rt.RoAct(hs, kIID_IRadioStatics, (void**)&stat) : E_FAIL;
    if (hs) rt.StrDel(hs);
    int found = 0;
    if (SUCCEEDED(hr) && stat) {
        typedef HRESULT (STDMETHODCALLTYPE *FnGetRadios)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnSize)(void*, UINT32*);
        typedef HRESULT (STDMETHODCALLTYPE *FnAt)(void*, UINT32, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetI)(void*, int*);
        void* op = nullptr;
        if (SUCCEEDED(((FnGetRadios)stat->v->m[6])(stat, &op)) && op) {
            if (rt_wait_async(op, 2000) == 1) {
                RtObj* vec = nullptr;
                if (SUCCEEDED(((FnGetResPtr)((RtObj*)op)->v->m[8])(op, (void**)&vec)) && vec) {
                    UINT32 sz = 0;
                    ((FnSize)vec->v->m[7])(vec, &sz);
                    for (UINT32 i = 0; i < sz; i++) {
                        RtObj* r = nullptr;
                        if (SUCCEEDED(((FnAt)vec->v->m[6])(vec, i, (void**)&r)) && r) {
                            int state = 0, kind = 0;
                            ((FnGetI)r->v->m[9])(r, &state);
                            ((FnGetI)r->v->m[11])(r, &kind);
                            if (kind == 1 && wifi_on) { *wifi_on = (state == 1) ? 1 : 0; found++; }
                            if (kind == 3 && bt_on)   { *bt_on   = (state == 1) ? 1 : 0; found++; }
                            ((IUnknown*)r)->Release();
                        }
                    }
                    ((IUnknown*)vec)->Release();
                }
            }
            ((IUnknown*)op)->Release();
        }
        ((IUnknown*)stat)->Release();
    }
    rt_close(rt);
    return found > 0 ? 1 : 0;
}

int gpu_set_radio_state(int kind, int enable) {
    RtRuntime rt;
    if (!rt_open(rt)) return 0;
    RT_HSTRING hs = nullptr;
    const wchar_t* cls = L"Windows.Devices.Radios.Radio";
    rt.StrNew(cls, (UINT32)wcslen(cls), &hs);
    RtObj* stat = nullptr;
    HRESULT hr = hs ? rt.RoAct(hs, kIID_IRadioStatics, (void**)&stat) : E_FAIL;
    if (hs) rt.StrDel(hs);
    int ok = 0;
    if (SUCCEEDED(hr) && stat) {
        typedef HRESULT (STDMETHODCALLTYPE *FnGetRadios)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnReqAccess)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetResInt)(void*, int*);
        typedef HRESULT (STDMETHODCALLTYPE *FnSize)(void*, UINT32*);
        typedef HRESULT (STDMETHODCALLTYPE *FnAt)(void*, UINT32, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetI)(void*, int*);
        typedef HRESULT (STDMETHODCALLTYPE *FnSetState)(void*, int, void**);

        void* opAcc = nullptr;
        int acc = 0;
        if (SUCCEEDED(((FnReqAccess)stat->v->m[9])(stat, &opAcc)) && opAcc) {
            if (rt_wait_async(opAcc, 2000) == 1) {
                ((FnGetResInt)((RtObj*)opAcc)->v->m[8])(opAcc, &acc);
            }
            ((IUnknown*)opAcc)->Release();
        }
        if (acc == 1) {
            void* op = nullptr;
            if (SUCCEEDED(((FnGetRadios)stat->v->m[6])(stat, &op)) && op) {
                if (rt_wait_async(op, 2000) == 1) {
                    RtObj* vec = nullptr;
                    if (SUCCEEDED(((FnGetResPtr)((RtObj*)op)->v->m[8])(op, (void**)&vec)) && vec) {
                        UINT32 sz = 0;
                        ((FnSize)vec->v->m[7])(vec, &sz);
                        for (UINT32 i = 0; i < sz; i++) {
                            RtObj* r = nullptr;
                            if (SUCCEEDED(((FnAt)vec->v->m[6])(vec, i, (void**)&r)) && r) {
                                int k = 0;
                                ((FnGetI)r->v->m[11])(r, &k);
                                if (k == kind) {
                                    void* opSet = nullptr;
                                    int target_st = enable ? 1 : 2;
                                    if (SUCCEEDED(((FnSetState)r->v->m[6])(r, target_st, &opSet)) && opSet) {
                                        if (rt_wait_async(opSet, 4000) == 1) {
                                            int res = 0;
                                            ((FnGetResInt)((RtObj*)opSet)->v->m[8])(opSet, &res);
                                            if (res == 1) ok = 1;
                                        }
                                        ((IUnknown*)opSet)->Release();
                                    }
                                }
                                ((IUnknown*)r)->Release();
                            }
                        }
                        ((IUnknown*)vec)->Release();
                    }
                }
                ((IUnknown*)op)->Release();
            }
        }
        ((IUnknown*)stat)->Release();
    }
    rt_close(rt);
    return ok;
}

int gpu_bt_set_connected(uint64_t addr, int connect) {
    if (addr == 0) return -1;
    BLUETOOTH_DEVICE_INFO bdi;
    memset(&bdi, 0, sizeof(bdi));
    bdi.dwSize = sizeof(bdi);
    bdi.Address.ullLong = addr;
    if (BluetoothGetDeviceInfo(nullptr, &bdi) != ERROR_SUCCESS) return -1;
    DWORD flag = connect ? BLUETOOTH_SERVICE_ENABLE : BLUETOOTH_SERVICE_DISABLE;
    int any_ok = 0;
    for (int i = 0; i < 5; i++) {
        DWORD rc = BluetoothSetServiceState(nullptr, &bdi, &kBtSvcGuids[i], flag);
        if (rc == ERROR_SUCCESS) any_ok = 1;
    }
    return any_ok ? 0 : -2;
}

} // extern "C"
