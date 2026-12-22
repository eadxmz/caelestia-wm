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
static int                  g_batch_depth = 0;

static inline void dcomp_commit() {
    if (g_dcomp && g_batch_depth <= 0) {
        g_dcomp->Commit();
    }
}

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
    int surf_w;
    int surf_h;
    int has_drawn;
    int has_xform;
    float last_op;
    float last_scale;
    float last_cx;
    float last_cy;
    float last_dx;
    float last_dy;
};

struct GpuBmp {
    ID2D1Bitmap1* bmp;
    int w;
    int h;
};

extern "C" {

// Prefer integrated Intel HD 4400 over discrete AMD R5 M430 for shell rendering.
// Enumerates all DXGI adapters and selects the first non-software, non-remote
// adapter with the smallest dedicated video memory (typically the iGPU).
static IDXGIAdapter1* select_preferred_adapter(IDXGIFactory1* factory) {
    // Prefer the integrated Intel HD 4400 over a discrete AMD R5 M430: enumerate
    // all DXGI adapters and keep the first non-software adapter with the smallest
    // dedicated video memory (iGPUs report 0 or a small shared-memory value).
    IDXGIAdapter1* best = nullptr;
    SIZE_T best_mem = SIZE_MAX;
    IDXGIAdapter1* cur = nullptr;
    for (UINT i = 0; factory->EnumAdapters1(i, &cur) != DXGI_ERROR_NOT_FOUND; i++) {
        if (!cur) continue;
        DXGI_ADAPTER_DESC1 desc = {};
        if (FAILED(cur->GetDesc1(&desc))) { cur->Release(); cur = nullptr; continue; }
        // Skip software / remote / WARP adapters
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) {
            cur->Release(); cur = nullptr; continue;
        }
        if (desc.DedicatedVideoMemory < best_mem) {
            if (best) { best->Release(); best = nullptr; }
            best = cur;       // take ownership of cur's reference
            best_mem = desc.DedicatedVideoMemory;
            cur = nullptr;    // do not release; best now owns it
        } else {
            cur->Release(); cur = nullptr;
        }
    }
    return best; // caller releases
}

int gpu_init() {
    if (g_dcomp) return 1;
    // All D3D11/D2D/DComp calls run exclusively on the UI thread, so SINGLETHREADED
    // eliminates internal driver/runtime critical-section locks on every draw call.
    UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
    UINT flags_fallback = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    D3D_FEATURE_LEVEL fl = D3D_FEATURE_LEVEL_11_0;

    IDXGIFactory1* factory = nullptr;
    if (FAILED(CreateDXGIFactory1(__uuidof(IDXGIFactory1), (void**)&factory))) {
        HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
        if (FAILED(hr) || !g_d3d) {
            hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags_fallback, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
        }
        if (FAILED(hr) || !g_d3d) {
            hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, flags_fallback, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
        }
        if (FAILED(hr) || !g_d3d) return 0;
    } else {
        IDXGIAdapter1* adapter = select_preferred_adapter(factory);
        HRESULT hr = E_FAIL;
        if (adapter) {
            hr = D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
            if (FAILED(hr) || !g_d3d) {
                hr = D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags_fallback, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
            }
            adapter->Release();
        }
        if (FAILED(hr) || !g_d3d) {
            hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags_fallback, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
        }
        if (FAILED(hr) || !g_d3d) {
            hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, flags_fallback, nullptr, 0, D3D11_SDK_VERSION, &g_d3d, &fl, nullptr);
        }
        factory->Release();
        if (FAILED(hr) || !g_d3d) return 0;
    }

    if (FAILED(g_d3d->QueryInterface(__uuidof(IDXGIDevice), (void**)&g_dxgi)) || !g_dxgi) return 0;
    IDXGIDevice1* dxgi1 = nullptr;
    if (SUCCEEDED(g_dxgi->QueryInterface(__uuidof(IDXGIDevice1), (void**)&dxgi1)) && dxgi1) {
        // Cap queued frames at 1 for minimal latency on Intel HD 4400.
        dxgi1->SetMaximumFrameLatency(1);
        dxgi1->Release();
    }

    D2D1_FACTORY_OPTIONS fo = {};
    if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory1), &fo, (void**)&g_d2d_fac)) || !g_d2d_fac) return 0;
    if (FAILED(g_d2d_fac->CreateDevice(g_dxgi, &g_d2d_dev)) || !g_d2d_dev) return 0;
    if (FAILED(g_d2d_dev->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE, &g_d2d_dc)) || !g_d2d_dc) return 0;

    g_d2d_dc->SetUnitMode(D2D1_UNIT_MODE_PIXELS);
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
    s->surf_w = w;
    s->surf_h = h;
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
    dcomp_commit();
}

void gpu_set_offset(GpuSurface* s, float dx, float dy) {
    if (!s || !s->visual || !g_dcomp) return;
    s->visual->SetOffsetX(dx);
    s->visual->SetOffsetY(dy);
    dcomp_commit();
}

void gpu_set_visual_transform(GpuSurface* s, float opacity, float scale, float cx, float cy, float dx, float dy) {
    if (!s || !s->visual || !g_dcomp) return;
    if (opacity < 0.0f) opacity = 0.0f;
    if (opacity > 1.0f) opacity = 1.0f;
    // Dirty-state guard: skip redundant DirectComposition IPC commits in dwm.exe
    // when transform and opacity haven't changed meaningfully.
    if (s->has_xform
        && fabsf(s->last_op - opacity) < 0.002f
        && fabsf(s->last_scale - scale) < 0.0005f
        && fabsf(s->last_cx - cx) < 0.25f
        && fabsf(s->last_cy - cy) < 0.25f
        && fabsf(s->last_dx - dx) < 0.25f
        && fabsf(s->last_dy - dy) < 0.25f) {
        return;
    }
    s->has_xform = 1;
    s->last_op = opacity;
    s->last_scale = scale;
    s->last_cx = cx;
    s->last_cy = cy;
    s->last_dx = dx;
    s->last_dy = dy;
    if (s->eff) {
        s->eff->SetOpacity(opacity);
    }
    D2D1_MATRIX_3X2_F m = D2D1::Matrix3x2F::Scale(scale, scale, D2D1::Point2F(cx, cy))
                        * D2D1::Matrix3x2F::Translation(dx, dy);
    s->visual->SetTransform(m);
    dcomp_commit();
}

int gpu_begin_frame(GpuSurface* s, int w, int h) {
    if (!s || !g_dcomp || !g_d2d_dc) return 0;
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    bool need_realloc = !s->surface || w > s->surf_w || h > s->surf_h
        || (s->surf_w > 256 && w * 2 < s->surf_w)
        || (s->surf_h > 256 && h * 2 < s->surf_h);
    if (need_realloc) {
        if (s->surface) { s->surface->Release(); s->surface = nullptr; }
        s->surf_w = w;
        s->surf_h = h;
        s->has_drawn = 0;
        if (FAILED(g_dcomp->CreateSurface((UINT)w, (UINT)h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED, &s->surface)) || !s->surface) {
            s->surf_w = 0;
            s->surf_h = 0;
            return 0;
        }
        s->visual->SetContent(s->surface);
    }
    if (s->width != w || s->height != h || need_realloc) {
        s->width = w;
        s->height = h;
        D2D1_RECT_F clip = D2D1::RectF(0.0f, 0.0f, (float)w, (float)h);
        s->visual->SetClip(clip);
    }
    IDXGISurface* dxgi_surf = nullptr;
    s->offset = {0, 0};
    // DirectComposition contract: the FIRST BeginDraw on a newly created IDCompositionSurface
    // MUST update the entire surface (updateRect == nullptr); passing a smaller sub-rect like
    // 34x386 on a 34x420 dock surface fails with E_INVALIDARG and leaves the window invisible!
    RECT dirty = { 0, 0, w, h };
    const RECT* update_rc = s->has_drawn ? &dirty : nullptr;
    HRESULT hr = s->surface->BeginDraw(update_rc, __uuidof(IDXGISurface), (void**)&dxgi_surf, &s->offset);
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
    s->has_drawn = 1;
    dcomp_commit();
}

void gpu_begin_batch() {
    g_batch_depth++;
}

void gpu_end_batch() {
    if (g_batch_depth > 0) {
        g_batch_depth--;
        if (g_batch_depth == 0 && g_dcomp) {
            g_dcomp->Commit();
        }
    }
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
    s->surf_w = 0;
    s->surf_h = 0;
    s->has_drawn = 0;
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
        // Use fast Linear scaling for full-screen wallpapers (4-6x lower CPU on i5-4200U),
        // reserving Fant for small carousel thumbnails.
        WICBitmapInterpolationMode mode = (tw >= 640) ? WICBitmapInterpolationModeLinear : WICBitmapInterpolationModeFant;
        if (SUCCEEDED(scaler->Initialize(src, (UINT)tw, (UINT)th, mode))) {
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
    D2D1_BITMAP_BRUSH_PROPERTIES1 bbp = D2D1::BitmapBrushProperties1(
        D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_LINEAR
    );
    D2D1_MATRIX_3X2_F mat = D2D1::Matrix3x2F::Identity();
    if (fabsf(zoom - 1.0f) > 0.0005f || b->w != (int)w || b->h != (int)h) {
        float zw = w * zoom;
        float zh = h * zoom;
        float zx = -(zw - w) * 0.5f;
        float zy = -(zh - h) * 0.5f;
        mat = D2D1::Matrix3x2F::Scale(zw / (float)b->w, zh / (float)b->h) * D2D1::Matrix3x2F::Translation(zx, zy);
    }
    D2D1_BRUSH_PROPERTIES bp = D2D1::BrushProperties(opacity, mat);
    ID2D1BitmapBrush1* bb = nullptr;
    g_d2d_dc->CreateBitmapBrush(b->bmp, &bbp, &bp, &bb);
    return bb;
}

// Only 3 clean, low-cost GPU wallpaper transitions (no blade/shredder/diamond):
//   mode & 0xFF == 0: fade   (smooth single-pass crossfade)
//   mode & 0xFF == 1: circle (crisp radial reveal)
//   mode & 0xFF == 2: wipe   (directional edge-to-edge wipe; dir = (mode >> 8) & 3)
//     dir 0 = left_to_right, 1 = right_to_left, 2 = top_to_bottom, 3 = bottom_to_top
void gpu_draw_wallpaper_transition(
    GpuBmp* old_b, GpuBmp* new_b,
    float w, float h, float cx, float cy,
    float e, int mode, uint32_t primary_rgb, uint32_t sec_rgb
) {
    if (!g_d2d_dc || !g_d2d_fac || !new_b || !new_b->bmp) return;
    if (e < 0.0f) e = 0.0f;
    if (e > 1.0f) e = 1.0f;
    int kind = mode & 0xFF;
    int dir = (mode >> 8) & 0x3;
    // Overscan by 2px on every edge so DPI/rounding can never leave thin slivers.
    D2D1_RECT_F full = D2D1::RectF(-2.0f, -2.0f, w + 2.0f, h + 2.0f);
    if (e >= 0.995f) {
        g_d2d_dc->DrawBitmap(new_b->bmp, &full, 1.0f, D2D1_INTERPOLATION_MODE_LINEAR, nullptr, nullptr);
        return;
    }

    // Draw previous wallpaper 1:1 as opaque base first.
    if (old_b && old_b->bmp) {
        g_d2d_dc->DrawBitmap(old_b->bmp, &full, 1.0f, D2D1_INTERPOLATION_MODE_LINEAR, nullptr, nullptr);
    }

    if (kind == 0) {
        // 0: Smooth single-pass crossfade (zero extra brush/geometry allocation)
        g_d2d_dc->DrawBitmap(new_b->bmp, &full, e, D2D1_INTERPOLATION_MODE_LINEAR, nullptr, nullptr);
        return;
    }

    uint32_t glow_a = (uint32_t)((1.0f - e) * 165.0f);
    uint32_t ring_p = (glow_a << 24) | (primary_rgb & 0x00FFFFFF);
    uint32_t ring_s = ((glow_a / 2) << 24) | (sec_rgb & 0x00FFFFFF);

    ID2D1BitmapBrush1* bb = create_scaled_bmp_brush(new_b, w, h, 1.0f, 1.0f);
    if (!bb) {
        g_d2d_dc->DrawBitmap(new_b->bmp, &full, e, D2D1_INTERPOLATION_MODE_LINEAR, nullptr, nullptr);
        return;
    }

    if (kind == 1) {
        // 1: Crisp GPU radial circle reveal from (cx, cy)
        float dx = cx > (w - cx) ? cx : (w - cx);
        float dy = cy > (h - cy) ? cy : (h - cy);
        float max_r = sqrtf(dx * dx + dy * dy) * 1.08f;
        float rad = max_r * e;
        if (rad > 0.5f) {
            D2D1_ELLIPSE el = { D2D1::Point2F(cx, cy), rad, rad };
            ID2D1EllipseGeometry* geo = nullptr;
            if (SUCCEEDED(g_d2d_fac->CreateEllipseGeometry(&el, &geo)) && geo) {
                g_d2d_dc->FillGeometry(geo, bb, nullptr);
                if (glow_a > 2 && g_brush) {
                    D2D1_ELLIPSE el2 = { D2D1::Point2F(cx, cy), rad + 3.0f, rad + 3.0f };
                    g_brush->SetColor(rgba_to_d2d(ring_s));
                    g_d2d_dc->DrawEllipse(&el2, g_brush, 3.0f, nullptr);
                    g_brush->SetColor(rgba_to_d2d(ring_p));
                    g_d2d_dc->DrawEllipse(&el, g_brush, 2.0f, nullptr);
                }
                geo->Release();
            }
        }
    } else {
        // 2: Clean directional wipe (no diagonal seams, full overscan)
        D2D1_RECT_F rc = full;
        D2D1_POINT_2F p0 = D2D1::Point2F(0, 0), p1 = D2D1::Point2F(0, 0);
        if (dir == 1) {
            float sx = w + 2.0f - (w + 4.0f) * e;
            rc = D2D1::RectF(sx, -2.0f, w + 2.0f, h + 2.0f);
            p0 = D2D1::Point2F(sx, -2.0f); p1 = D2D1::Point2F(sx, h + 2.0f);
        } else if (dir == 2) {
            float sy = -2.0f + (h + 4.0f) * e;
            rc = D2D1::RectF(-2.0f, -2.0f, w + 2.0f, sy);
            p0 = D2D1::Point2F(-2.0f, sy); p1 = D2D1::Point2F(w + 2.0f, sy);
        } else if (dir == 3) {
            float sy = h + 2.0f - (h + 4.0f) * e;
            rc = D2D1::RectF(-2.0f, sy, w + 2.0f, h + 2.0f);
            p0 = D2D1::Point2F(-2.0f, sy); p1 = D2D1::Point2F(w + 2.0f, sy);
        } else {
            float sx = -2.0f + (w + 4.0f) * e;
            rc = D2D1::RectF(-2.0f, -2.0f, sx, h + 2.0f);
            p0 = D2D1::Point2F(sx, -2.0f); p1 = D2D1::Point2F(sx, h + 2.0f);
        }
        g_d2d_dc->FillRectangle(&rc, bb);
        if (glow_a > 2 && g_brush) {
            g_brush->SetColor(rgba_to_d2d(ring_p));
            g_d2d_dc->DrawLine(p0, p1, g_brush, 2.0f, nullptr);
        }
    }

    bb->Release();
}

static const GUID kIID_IRadioStatics = { 0x5fb6a12e, 0x67cb, 0x46ae, { 0xaa,0xe9, 0x65,0x91,0x9f,0x86,0xef,0xf4 } };
static const GUID kIID_IAsyncInfoRT  = { 0x00000036, 0x0000, 0x0000, { 0xC0,0x00, 0x00,0x00,0x00,0x00,0x00,0x46 } };
static const GUID kCLSID_MMDevEnum   = { 0xBCDE0395, 0xE52F, 0x467C, { 0x8E,0x3D, 0xC4,0x57,0x92,0x91, 0x69,0x2E } };
static const GUID kIID_IMMDevEnum    = { 0xA95664D2, 0x9614, 0x4F35, { 0xA7,0x46, 0xDE,0x8D, 0xB6,0x36, 0x17,0xE6 } };
static const GUID kIID_IDevTopo      = { 0x2A07407E, 0x6497, 0x4A18, { 0x97,0x87, 0x32,0xF7, 0x9B,0xD0, 0xD9,0x8F } };
static const GUID kIID_IKsControl    = { 0x28F54685, 0x06FD, 0x11D2, { 0xB2,0x7A, 0x00,0xA0, 0xC9,0x22, 0x31,0x96 } };
static const GUID kKSPROPSETID_BtAudio = { 0x7FA06C40, 0xB8F6, 0x4C7E, { 0x85,0x56, 0xE8,0xC3, 0x3A,0x12, 0xE5,0x4D } };
static const GUID kBtSvcGuids[5] = {
    { 0x0000110B, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // A2DP Sink
    { 0x0000111E, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // Handsfree
    { 0x00001108, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // Headset
    { 0x0000110E, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // AVRemoteControl
    { 0x00001124, 0x0000, 0x1000, { 0x80,0x00, 0x00,0x80,0x5F,0x9B,0x34,0xFB } }, // HID
};

struct RtVtbl { void* m[24]; };
struct RtObj  { RtVtbl* v; };
typedef void* RT_HSTRING;

struct RtRuntime {
    HRESULT (WINAPI *RoInit)(int);
    void    (WINAPI *RoUninit)(void);
    HRESULT (WINAPI *RoAct)(RT_HSTRING, REFIID, void**);
    HRESULT (WINAPI *StrNew)(LPCWSTR, UINT32, RT_HSTRING*);
    HRESULT (WINAPI *StrDel)(RT_HSTRING);
    LPCWSTR (WINAPI *StrRaw)(RT_HSTRING, UINT32*);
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
    rt.StrRaw   = (LPCWSTR (WINAPI*)(RT_HSTRING, UINT32*))GetProcAddress(m_st, "WindowsGetStringRawBuffer");
    if (!rt.RoInit || !rt.RoAct || !rt.StrNew || !rt.StrDel || !rt.StrRaw) return false;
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

static bool wcs_contains_ci(const wchar_t* hay, const wchar_t* needle) {
    if (!hay || !needle || !needle[0]) return false;
    size_t nlen = wcslen(needle);
    for (const wchar_t* p = hay; *p; p++) {
        if (_wcsnicmp(p, needle, nlen) == 0) return true;
    }
    return false;
}

struct MiniPropKey { GUID fmtid; DWORD pid; };
struct MiniPropVar { VARTYPE vt; WORD r1, r2, r3; union { LPWSTR pwszVal; uint64_t raw[2]; }; };

// Real Windows 10/11 Bluetooth audio stream connect/disconnect backend via
// KSPROPSETID_BtAudio (KSPROPERTY_ONESHOT_RECONNECT = 0, _DISCONNECT = 1).
// Unlike BluetoothSetServiceState(ENABLE) (which returns ERROR_INVALID_PARAMETER=87
// when profiles are already installed and does NOT open an A2DP/HFP stream),
// IKsControl::KsProperty actually drives the Bluetooth audio driver to connect.
int gpu_bt_audio_oneshot(uint64_t addr, int reconnect) {
    if (addr == 0) return -1;
    static const wchar_t kHex[] = L"0123456789abcdef";
    wchar_t mac_hex[16] = {};
    for (int i = 0; i < 12; i++) {
        mac_hex[i] = kHex[(addr >> ((11 - i) * 4)) & 0xFULL];
    }
    wchar_t dev_name[248] = {};
    BLUETOOTH_DEVICE_INFO bdi;
    memset(&bdi, 0, sizeof(bdi));
    bdi.dwSize = sizeof(bdi);
    bdi.Address.ullLong = addr;
    if (BluetoothGetDeviceInfo(nullptr, &bdi) == ERROR_SUCCESS && bdi.szName[0]) {
        wcsncpy_s(dev_name, 248, bdi.szName, _TRUNCATE);
    }

    HRESULT ci = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool did_co = (ci == S_OK || ci == S_FALSE);

    RtObj* en = nullptr;
    int fired = 0;
    if (SUCCEEDED(CoCreateInstance(kCLSID_MMDevEnum, nullptr, CLSCTX_ALL, kIID_IMMDevEnum, (void**)&en)) && en) {
        typedef HRESULT (STDMETHODCALLTYPE *FnEnumEps)(void*, int, DWORD, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetDev)(void*, LPCWSTR, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetCnt)(void*, UINT*);
        typedef HRESULT (STDMETHODCALLTYPE *FnItem)(void*, UINT, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnActivate)(void*, REFIID, DWORD, void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnOpenStore)(void*, DWORD, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetVal)(void*, const MiniPropKey*, MiniPropVar*);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetConn)(void*, UINT, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetDevIdTo)(void*, LPWSTR*);
        struct KsPropLocal { GUID Set; ULONG Id; ULONG Flags; };
        typedef HRESULT (STDMETHODCALLTYPE *FnKsProp)(void*, KsPropLocal*, ULONG, void*, ULONG, ULONG*);

        // Enumerate ACTIVE (1) | UNPLUGGED (8) render endpoints (0x9).
        RtObj* col = nullptr;
        if (SUCCEEDED(((FnEnumEps)en->v->m[3])(en, 0 /* eRender */, 0x9, &col)) && col) {
            UINT cnt = 0;
            ((FnGetCnt)col->v->m[3])(col, &cnt);
            // Pass 0: A2DP stereo (0000110b); Pass 1: HFP/other matching BT endpoints.
            for (int pass = 0; pass < 2; pass++) {
                for (UINT i = 0; i < cnt && i < 64; i++) {
                    RtObj* dev = nullptr;
                    if (FAILED(((FnItem)col->v->m[4])(col, i, &dev)) || !dev) continue;
                    RtObj* topo = nullptr;
                    if (SUCCEEDED(((FnActivate)dev->v->m[3])(dev, kIID_IDevTopo, CLSCTX_ALL, nullptr, (void**)&topo)) && topo) {
                        RtObj* conn = nullptr;
                        if (SUCCEEDED(((FnGetConn)topo->v->m[4])(topo, 0, &conn)) && conn) {
                            LPWSTR dev_id_to = nullptr;
                            if (SUCCEEDED(((FnGetDevIdTo)conn->v->m[10])(conn, &dev_id_to)) && dev_id_to) {
                                bool is_a2dp = wcs_contains_ci(dev_id_to, L"0000110b");
                                bool is_hfp = wcs_contains_ci(dev_id_to, L"bthhfpaudio");
                                bool mac_match = wcs_contains_ci(dev_id_to, mac_hex);
                                bool name_match = false;
                                if (!mac_match && is_hfp && dev_name[0]) {
                                    RtObj* store = nullptr;
                                    if (SUCCEEDED(((FnOpenStore)dev->v->m[4])(dev, 0 /* STGM_READ */, &store)) && store) {
                                        MiniPropKey pk = { { 0xb3f8fa53, 0x0004, 0x438e, { 0x90,0x03, 0x51,0xa4,0x6e,0x13,0x9b,0xfc } }, 6 };
                                        MiniPropVar pv;
                                        memset(&pv, 0, sizeof(pv));
                                        if (SUCCEEDED(((FnGetVal)store->v->m[5])(store, &pk, &pv))) {
                                            if (pv.vt == VT_LPWSTR && pv.pwszVal && wcs_contains_ci(pv.pwszVal, dev_name)) {
                                                name_match = true;
                                            }
                                            if (pv.vt == VT_LPWSTR && pv.pwszVal) CoTaskMemFree(pv.pwszVal);
                                        }
                                        ((IUnknown*)store)->Release();
                                    }
                                }
                                bool want_this = (pass == 0) ? (is_a2dp && mac_match) : ((is_hfp || !is_a2dp) && (mac_match || name_match));
                                if (want_this) {
                                    RtObj* fdev = nullptr;
                                    if (SUCCEEDED(((FnGetDev)en->v->m[5])(en, dev_id_to, &fdev)) && fdev) {
                                        RtObj* ks = nullptr;
                                        if (SUCCEEDED(((FnActivate)fdev->v->m[3])(fdev, kIID_IKsControl, CLSCTX_ALL, nullptr, (void**)&ks)) && ks) {
                                            KsPropLocal kp = { kKSPROPSETID_BtAudio, reconnect ? 0u : 1u, 1u /* KSPROPERTY_TYPE_GET */ };
                                            ULONG br = 0;
                                            if (SUCCEEDED(((FnKsProp)ks->v->m[3])(ks, &kp, (ULONG)sizeof(kp), nullptr, 0, &br))) {
                                                fired++;
                                            }
                                            ((IUnknown*)ks)->Release();
                                        }
                                        ((IUnknown*)fdev)->Release();
                                    }
                                }
                                CoTaskMemFree(dev_id_to);
                            }
                            ((IUnknown*)conn)->Release();
                        }
                        ((IUnknown*)topo)->Release();
                    }
                    ((IUnknown*)dev)->Release();
                }
            }
            ((IUnknown*)col)->Release();
        }
        ((IUnknown*)en)->Release();
    }
    if (did_co) CoUninitialize();
    return fired > 0 ? 0 : -2;
}

int gpu_bt_set_connected(uint64_t addr, int connect) {
    if (addr == 0) return -1;
    BLUETOOTH_DEVICE_INFO bdi;
    memset(&bdi, 0, sizeof(bdi));
    bdi.dwSize = sizeof(bdi);
    bdi.Address.ullLong = addr;
    if (BluetoothGetDeviceInfo(nullptr, &bdi) == ERROR_SUCCESS) {
        if (!connect) {
            // Try clean KSPROPERTY_ONESHOT_DISCONNECT first for audio endpoints.
            int oneshot_rc = gpu_bt_audio_oneshot(addr, 0);
            // Already disconnected? Report success immediately.
            if (!bdi.fConnected) return 0;
            // Cleanly drop the ACL link via IOCTL_BTH_DISCONNECT_DEVICE (0x0041000C)
            // WITHOUT calling BLUETOOTH_SERVICE_DISABLE (which uninstalls A2DP/HFP!).
            const DWORD IOCTL_BTH_DISCONNECT_DEVICE = 0x0041000C;
            BLUETOOTH_FIND_RADIO_PARAMS frp;
            memset(&frp, 0, sizeof(frp));
            frp.dwSize = sizeof(frp);
            HANDLE hRadio = nullptr;
            HBLUETOOTH_RADIO_FIND hFind = BluetoothFindFirstRadio(&frp, &hRadio);
            if (hFind) {
                int any_disc = 0;
                do {
                    if (hRadio) {
                        DWORD br = 0;
                        uint64_t bth_addr = addr;
                        if (DeviceIoControl(hRadio, IOCTL_BTH_DISCONNECT_DEVICE, &bth_addr, sizeof(bth_addr), nullptr, 0, &br, nullptr)) {
                            any_disc = 1;
                        }
                        CloseHandle(hRadio);
                    }
                    hRadio = nullptr;
                } while (BluetoothFindNextRadio(hFind, &hRadio));
                BluetoothFindRadioClose(hFind);
                if (any_disc || oneshot_rc == 0) return 0;
            }
            // Verify if the link already dropped concurrently.
            BLUETOOTH_DEVICE_INFO bdi2;
            memset(&bdi2, 0, sizeof(bdi2));
            bdi2.dwSize = sizeof(bdi2);
            bdi2.Address.ullLong = addr;
            if (BluetoothGetDeviceInfo(nullptr, &bdi2) == ERROR_SUCCESS && !bdi2.fConnected) return 0;
            return oneshot_rc == 0 ? 0 : -3;
        }
        // Tier 1 (Classic audio): fire real KSPROPERTY_ONESHOT_RECONNECT first.
        if (gpu_bt_audio_oneshot(addr, 1) == 0) {
            return 0;
        }
        // Tier 2: enable-only service state (never treat ERROR_INVALID_PARAMETER=87 as success).
        int any_ok = 0;
        for (int attempt = 0; attempt < 2 && !any_ok; attempt++) {
            for (int i = 0; i < 5; i++) {
                DWORD rc = BluetoothSetServiceState(nullptr, &bdi, &kBtSvcGuids[i], BLUETOOTH_SERVICE_ENABLE);
                if (rc == ERROR_SUCCESS || rc == 1056 /* ERROR_SERVICE_ALREADY_ACTIVE */) {
                    any_ok = 1;
                }
            }
            if (!any_ok && attempt == 0) {
                Sleep(180);
            }
        }
        if (any_ok) return 0;
    }
    if (connect) {
        RtRuntime rt;
        if (rt_open(rt)) {
            static const GUID kIID_ILeStat = { 0xc8cf1a19, 0xf0b6, 0x4bf0, { 0x86,0x89, 0x41,0x30,0x3d,0xe2,0xd9,0xf4 } };
            RT_HSTRING hs = nullptr;
            const wchar_t* cls = L"Windows.Devices.Bluetooth.BluetoothLEDevice";
            rt.StrNew(cls, (UINT32)wcslen(cls), &hs);
            RtObj* stat = nullptr;
            if (hs && SUCCEEDED(rt.RoAct(hs, kIID_ILeStat, (void**)&stat)) && stat) {
                typedef HRESULT (STDMETHODCALLTYPE *FnFromAddr)(void*, UINT64, void**);
                typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
                void* op = nullptr;
                if (SUCCEEDED(((FnFromAddr)stat->v->m[7])(stat, addr, &op)) && op) {
                    if (rt_wait_async(op, 2500) == 1) {
                        RtObj* dev = nullptr;
                        if (SUCCEEDED(((FnGetResPtr)((RtObj*)op)->v->m[8])(op, (void**)&dev)) && dev) {
                            ((IUnknown*)dev)->Release();
                            rt.StrDel(hs);
                            ((IUnknown*)op)->Release();
                            ((IUnknown*)stat)->Release();
                            rt_close(rt);
                            return 0;
                        }
                    }
                    ((IUnknown*)op)->Release();
                }
                ((IUnknown*)stat)->Release();
            }
            if (hs) rt.StrDel(hs);
            rt_close(rt);
        }
    }
    return -2;
}

int gpu_bt_reactivate_a2dp(uint64_t addr) {
    if (addr == 0) return -1;
    BLUETOOTH_DEVICE_INFO bdi;
    memset(&bdi, 0, sizeof(bdi));
    bdi.dwSize = sizeof(bdi);
    bdi.Address.ullLong = addr;
    if (BluetoothGetDeviceInfo(nullptr, &bdi) != ERROR_SUCCESS) return -1;
    // NEVER call BLUETOOTH_SERVICE_DISABLE here — on Windows it UNINSTALLS the
    // A2DP/HFP service node from the paired device. Only safely ENABLE audio
    // profiles (A2DP Sink, Handsfree, Headset) and trigger KSPROPERTY_ONESHOT_RECONNECT.
    int any_ok = 0;
    for (int i = 0; i < 3; i++) {
        DWORD rc = BluetoothSetServiceState(nullptr, &bdi, &kBtSvcGuids[i], BLUETOOTH_SERVICE_ENABLE);
        if (rc == ERROR_SUCCESS || rc == 1056 /* ERROR_SERVICE_ALREADY_ACTIVE */) {
            any_ok = 1;
        }
    }
    if (gpu_bt_audio_oneshot(addr, 1) == 0) {
        any_ok = 1;
    }
    return any_ok ? 0 : -2;
}

typedef void (__cdecl *FnBtEnumCb)(const wchar_t* name, const wchar_t* id, uint64_t addr, int connected, int paired, int is_ble, void* ctx);

static const GUID kIID_IUnknown      = { 0x00000000, 0x0000, 0x0000, { 0xC0,0x00, 0x00,0x00, 0x00,0x00, 0x00,0x46 } };
static const GUID kIID_IDevInfoStatics = { 0xc17f100e, 0x3a46, 0x4a78, { 0x80,0x13, 0x76,0x9d,0xc9,0xb9,0x73,0x90 } };
static const GUID kIID_IDevInfo2       = { 0xf156a638, 0x7997, 0x48d9, { 0xa1,0x0c, 0x26,0x9d,0x46,0x53,0x3f,0x48 } };
static const GUID kIID_IDevPairing2    = { 0xf68612fd, 0x0aee, 0x4328, { 0x85,0xcc, 0x1c,0x74,0x2b,0xb1,0x79,0x0d } };
static const GUID kIID_IBtDevStatics   = { 0x0991df51, 0x57db, 0x4725, { 0xbb,0xd7, 0x84,0xf6,0x43,0x27,0xec,0x2c } };
static const GUID kIID_IBtLeStatics    = { 0xc8cf1a19, 0xf0b6, 0x4bf0, { 0x86,0x89, 0x41,0x30,0x3d,0xe2,0xd9,0xf4 } };
static const GUID kIID_IAgileObj       = { 0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0,0xff, 0xee,0x64,0xca,0x8f,0x5b,0x90 } };
static const GUID kIID_IPairReqHandler = { 0xfa65231f, 0x4178, 0x5de1, { 0xb2,0xcc, 0x03,0xe2,0x2d,0x77,0x02,0xb4 } };

struct PairReqHandler;
struct PairHandlerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(PairReqHandler* This, REFIID riid, void** ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(PairReqHandler* This);
    ULONG   (STDMETHODCALLTYPE *Release)(PairReqHandler* This);
    HRESULT (STDMETHODCALLTYPE *Invoke)(PairReqHandler* This, void* sender, RtObj* args);
};
struct PairReqHandler {
    PairHandlerVtbl* vtbl;
    volatile LONG refs;
    volatile LONG alive;
};
static HRESULT STDMETHODCALLTYPE pair_qi(PairReqHandler* This, REFIID riid, void** ppv) {
    if (!ppv) return E_POINTER;
    if (IsEqualGUID(riid, kIID_IUnknown) || IsEqualGUID(riid, kIID_IAgileObj) || IsEqualGUID(riid, kIID_IPairReqHandler)) {
        *ppv = This;
        InterlockedIncrement(&This->refs);
        return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE pair_addref(PairReqHandler* This) { return (ULONG)InterlockedIncrement(&This->refs); }
static ULONG STDMETHODCALLTYPE pair_release(PairReqHandler* This) {
    ULONG r = (ULONG)InterlockedDecrement(&This->refs);
    if (r == 0) HeapFree(GetProcessHeap(), 0, This);
    return r;
}
static HRESULT STDMETHODCALLTYPE pair_invoke(PairReqHandler* This, void*, RtObj* args) {
    if (args && InterlockedCompareExchange(&This->alive, 0, 0) != 0) {
        typedef HRESULT (STDMETHODCALLTYPE *FnGetKind)(void*, int*);
        typedef HRESULT (STDMETHODCALLTYPE *FnAccept)(void*);
        int kind = 0;
        ((FnGetKind)args->v->m[7])(args, &kind);
        // ConfirmOnly (1) or ConfirmPinMatch (8) or DisplayPin (4): accept automatically
        if (kind == 1 || kind == 4 || kind == 8) {
            ((FnAccept)args->v->m[9])(args);
        }
    }
    return S_OK;
}
static PairHandlerVtbl kPairHandlerVtbl = { pair_qi, pair_addref, pair_release, pair_invoke };

static const GUID kIID_DevWatcherAdded = { 0x03c5a07b, 0x990c, 0x5d09, { 0xb0,0xb8, 0x57,0x34,0xea,0xa3,0x82,0x22 } };

static uint64_t parse_mac_from_bt_id(const wchar_t* s) {
    if (!s) return 0;
    const wchar_t* dash = wcsrchr(s, L'-');
    const wchar_t* p = dash ? (dash + 1) : s;
    uint64_t val = 0;
    int hex_digits = 0;
    for (; *p; p++) {
        wchar_t c = *p;
        int d = -1;
        if (c >= L'0' && c <= L'9') d = c - L'0';
        else if (c >= L'a' && c <= L'f') d = 10 + (c - L'a');
        else if (c >= L'A' && c <= L'F') d = 10 + (c - L'A');
        else if (c == L':') continue;
        else break;
        val = (val << 4) | (uint64_t)d;
        hex_digits++;
        if (hex_digits > 12) return 0;
    }
    return (hex_digits == 12) ? val : 0;
}

struct WatcherItem {
    wchar_t name[128];
    wchar_t id[256];
    uint64_t addr;
    int is_ble;
};

struct WatcherCtx {
    CRITICAL_SECTION cs;
    volatile LONG refs;
    volatile LONG alive;
    RtRuntime* rt;
    int count;
    WatcherItem items[64];
};
static void watcher_ctx_addref(WatcherCtx* c) { if (c) InterlockedIncrement(&c->refs); }
static void watcher_ctx_release(WatcherCtx* c) {
    if (c && InterlockedDecrement(&c->refs) == 0) {
        DeleteCriticalSection(&c->cs);
        HeapFree(GetProcessHeap(), 0, c);
    }
}

struct DevWatcherAddedHandler;
struct DevWatcherVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(DevWatcherAddedHandler* This, REFIID riid, void** ppv);
    ULONG   (STDMETHODCALLTYPE *AddRef)(DevWatcherAddedHandler* This);
    ULONG   (STDMETHODCALLTYPE *Release)(DevWatcherAddedHandler* This);
    HRESULT (STDMETHODCALLTYPE *Invoke)(DevWatcherAddedHandler* This, void* sender, RtObj* di);
};
struct DevWatcherAddedHandler {
    DevWatcherVtbl* vtbl;
    volatile LONG refs;
    WatcherCtx* wctx;
    int is_ble;
};
static HRESULT STDMETHODCALLTYPE dw_qi(DevWatcherAddedHandler* This, REFIID riid, void** ppv) {
    if (!ppv) return E_POINTER;
    if (IsEqualGUID(riid, kIID_IUnknown) || IsEqualGUID(riid, kIID_IAgileObj) || IsEqualGUID(riid, kIID_DevWatcherAdded)) {
        *ppv = This;
        InterlockedIncrement(&This->refs);
        return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE dw_addref(DevWatcherAddedHandler* This) { return (ULONG)InterlockedIncrement(&This->refs); }
static ULONG STDMETHODCALLTYPE dw_release(DevWatcherAddedHandler* This) {
    ULONG r = (ULONG)InterlockedDecrement(&This->refs);
    if (r == 0) {
        watcher_ctx_release(This->wctx);
        HeapFree(GetProcessHeap(), 0, This);
    }
    return r;
}
static HRESULT STDMETHODCALLTYPE dw_invoke(DevWatcherAddedHandler* This, void*, RtObj* di) {
    WatcherCtx* ctx = This->wctx;
    if (!di || !ctx || InterlockedCompareExchange(&ctx->alive, 0, 0) == 0) return S_OK;
    typedef HRESULT (STDMETHODCALLTYPE *FnGetStr)(void*, RT_HSTRING*);
    RT_HSTRING hs_id = nullptr, hs_nm = nullptr;
    ((FnGetStr)di->v->m[6])(di, &hs_id);
    ((FnGetStr)di->v->m[7])(di, &hs_nm);
    EnterCriticalSection(&ctx->cs);
    if (InterlockedCompareExchange(&ctx->alive, 0, 0) != 0 && ctx->rt) {
        const wchar_t* w_id = hs_id ? ctx->rt->StrRaw(hs_id, nullptr) : L"";
        const wchar_t* w_nm = hs_nm ? ctx->rt->StrRaw(hs_nm, nullptr) : L"";
        if (w_nm && w_nm[0] && w_id && w_id[0] && ctx->count < 64) {
            uint64_t addr = parse_mac_from_bt_id(w_id);
            bool dup = false;
            for (int i = 0; i < ctx->count; i++) {
                if (_wcsicmp(ctx->items[i].id, w_id) == 0 || (addr && ctx->items[i].addr == addr)) {
                    dup = true;
                    break;
                }
            }
            if (!dup) {
                WatcherItem& dst = ctx->items[ctx->count++];
                wcsncpy_s(dst.name, 128, w_nm, _TRUNCATE);
                wcsncpy_s(dst.id, 256, w_id, _TRUNCATE);
                dst.addr = addr;
                dst.is_ble = This->is_ble;
            }
        }
    }
    if (ctx->rt) {
        if (hs_nm) ctx->rt->StrDel(hs_nm);
        if (hs_id) ctx->rt->StrDel(hs_id);
    }
    LeaveCriticalSection(&ctx->cs);
    return S_OK;
}
static DevWatcherVtbl kDevWatcherVtbl = { dw_qi, dw_addref, dw_release, dw_invoke };

static void query_bt_aqs(RtRuntime& rt, RtObj* di_stat, RtObj* bt_stat, const wchar_t* aqs, int is_ble, int paired_mode, int timeout_ms, FnBtEnumCb cb, void* ctx) {
    RT_HSTRING hs_aqs = nullptr;
    rt.StrNew(aqs, (UINT32)wcslen(aqs), &hs_aqs);
    if (!hs_aqs) return;
    typedef HRESULT (STDMETHODCALLTYPE *FnFindAqs)(void*, RT_HSTRING, void**);
    typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
    typedef HRESULT (STDMETHODCALLTYPE *FnSize)(void*, UINT32*);
    typedef HRESULT (STDMETHODCALLTYPE *FnAt)(void*, UINT32, void**);
    typedef HRESULT (STDMETHODCALLTYPE *FnGetStr)(void*, RT_HSTRING*);
    typedef HRESULT (STDMETHODCALLTYPE *FnFromId)(void*, RT_HSTRING, void**);
    typedef HRESULT (STDMETHODCALLTYPE *FnGetI)(void*, int*);
    typedef HRESULT (STDMETHODCALLTYPE *FnGetU64)(void*, UINT64*);

    void* op = nullptr;
    if (SUCCEEDED(((FnFindAqs)di_stat->v->m[10])(di_stat, hs_aqs, &op)) && op) {
        if (rt_wait_async(op, timeout_ms) == 1) {
            RtObj* vec = nullptr;
            if (SUCCEEDED(((FnGetResPtr)((RtObj*)op)->v->m[8])(op, (void**)&vec)) && vec) {
                UINT32 sz = 0;
                ((FnSize)vec->v->m[7])(vec, &sz);
                for (UINT32 i = 0; i < sz && i < 32; i++) {
                    RtObj* di = nullptr;
                    if (SUCCEEDED(((FnAt)vec->v->m[6])(vec, i, (void**)&di)) && di) {
                        RT_HSTRING hs_id = nullptr, hs_nm = nullptr;
                        ((FnGetStr)di->v->m[6])(di, &hs_id);
                        ((FnGetStr)di->v->m[7])(di, &hs_nm);
                        const wchar_t* w_id = hs_id ? rt.StrRaw(hs_id, nullptr) : L"";
                        const wchar_t* w_nm = hs_nm ? rt.StrRaw(hs_nm, nullptr) : L"";
                        uint64_t addr = parse_mac_from_bt_id(w_id);
                        int conn = 0;
                        // Trust AQS pairing selector when paired_mode == 1 (Windows 11 24H2 AEP IsPaired often reads 0 without additionalProperties).
                        int paired = paired_mode;
                        if (paired_mode == 0) {
                            RtObj* di2 = nullptr;
                            if (SUCCEEDED(((IUnknown*)di)->QueryInterface(kIID_IDevInfo2, (void**)&di2)) && di2) {
                                typedef HRESULT (STDMETHODCALLTYPE *FnGetPair)(void*, RtObj**);
                                typedef HRESULT (STDMETHODCALLTYPE *FnGetBool)(void*, unsigned char*);
                                RtObj* pr = nullptr;
                                if (SUCCEEDED(((FnGetPair)di2->v->m[7])(di2, &pr)) && pr) {
                                    unsigned char bp = 0;
                                    if (SUCCEEDED(((FnGetBool)pr->v->m[6])(pr, &bp)) && bp) paired = 1;
                                    ((IUnknown*)pr)->Release();
                                }
                                ((IUnknown*)di2)->Release();
                            }
                        }
                        if (paired == paired_mode && bt_stat && hs_id) {
                            void* op_dev = nullptr;
                            if (SUCCEEDED(((FnFromId)bt_stat->v->m[6])(bt_stat, hs_id, &op_dev)) && op_dev) {
                                if (rt_wait_async(op_dev, 600) == 1) {
                                    RtObj* dev = nullptr;
                                    if (SUCCEEDED(((FnGetResPtr)((RtObj*)op_dev)->v->m[8])(op_dev, (void**)&dev)) && dev) {
                                        uint64_t daddr = 0;
                                        if (is_ble) {
                                            ((FnGetI)dev->v->m[9])(dev, &conn);
                                            ((FnGetU64)dev->v->m[10])(dev, &daddr);
                                        } else {
                                            ((FnGetI)dev->v->m[12])(dev, &conn);
                                            ((FnGetU64)dev->v->m[13])(dev, &daddr);
                                        }
                                        if (daddr != 0) addr = daddr;
                                        if ((!w_nm || !w_nm[0])) {
                                            RT_HSTRING dnm = nullptr;
                                            if (SUCCEEDED(((FnGetStr)dev->v->m[is_ble ? 7 : 8])(dev, &dnm)) && dnm) {
                                                const wchar_t* rnm = rt.StrRaw(dnm, nullptr);
                                                if (rnm && rnm[0]) w_nm = rnm;
                                            }
                                            if (w_nm && w_nm[0]) cb(w_nm, w_id, addr, conn == 1 ? 1 : 0, paired, is_ble, ctx);
                                            if (dnm) rt.StrDel(dnm);
                                        } else {
                                            cb(w_nm, w_id, addr, conn == 1 ? 1 : 0, paired, is_ble, ctx);
                                        }
                                        ((IUnknown*)dev)->Release();
                                        goto dev_done;
                                    }
                                }
                                ((IUnknown*)op_dev)->Release();
                            }
                        }
                        if (paired == paired_mode && w_nm && w_nm[0]) {
                            cb(w_nm, w_id, addr, conn == 1 ? 1 : 0, paired, is_ble, ctx);
                        }
dev_done:
                        if (hs_nm) rt.StrDel(hs_nm);
                        if (hs_id) rt.StrDel(hs_id);
                        ((IUnknown*)di)->Release();
                    }
                }
                ((IUnknown*)vec)->Release();
            }
        }
        ((IUnknown*)op)->Release();
    }
    rt.StrDel(hs_aqs);
}

int gpu_bt_query_devices(int include_unpaired, FnBtEnumCb cb, void* ctx) {
    if (!cb) return 0;
    RtRuntime rt;
    if (!rt_open(rt)) return 0;
    auto act = [&](const wchar_t* cls, REFIID iid) -> RtObj* {
        RT_HSTRING hs = nullptr;
        rt.StrNew(cls, (UINT32)wcslen(cls), &hs);
        RtObj* o = nullptr;
        if (hs) {
            rt.RoAct(hs, iid, (void**)&o);
            rt.StrDel(hs);
        }
        return o;
    };
    RtObj* di_stat = act(L"Windows.Devices.Enumeration.DeviceInformation", kIID_IDevInfoStatics);
    RtObj* bt_stat = act(L"Windows.Devices.Bluetooth.BluetoothDevice", kIID_IBtDevStatics);
    RtObj* le_stat = act(L"Windows.Devices.Bluetooth.BluetoothLEDevice", kIID_IBtLeStatics);
    if (di_stat) {
        const wchar_t* aqs_cl_paired = L"System.Devices.DevObjectType:=5 AND System.Devices.Aep.ProtocolId:=\"{E0CBF06C-CD8B-4647-BB8A-263B43F0F974}\" AND (System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False)";
        const wchar_t* aqs_le_paired = L"System.Devices.DevObjectType:=5 AND System.Devices.Aep.ProtocolId:=\"{BB7BB05E-5972-42B5-94FC-76EAA7084D49}\" AND (System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False)";
        query_bt_aqs(rt, di_stat, bt_stat, aqs_cl_paired, 0, 1, 1500, cb, ctx);
        query_bt_aqs(rt, di_stat, le_stat, aqs_le_paired, 1, 1, 1500, cb, ctx);
        if (include_unpaired) {
            // Stream Classic & BLE nearby discovery concurrently with DeviceWatcher for ~2.4s instead of sequential blocking timeouts.
            const wchar_t* aqs_le_new = L"System.Devices.DevObjectType:=5 AND System.Devices.Aep.ProtocolId:=\"{BB7BB05E-5972-42B5-94FC-76EAA7084D49}\" AND (System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#True)";
            const wchar_t* aqs_cl_new = L"System.Devices.DevObjectType:=5 AND System.Devices.Aep.ProtocolId:=\"{E0CBF06C-CD8B-4647-BB8A-263B43F0F974}\" AND (System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#True)";
            typedef HRESULT (STDMETHODCALLTYPE *FnCreateWatcher)(void*, RT_HSTRING, RtObj**);
            typedef HRESULT (STDMETHODCALLTYPE *FnAddAdded)(void*, DevWatcherAddedHandler*, INT64*);
            typedef HRESULT (STDMETHODCALLTYPE *FnRemAdded)(void*, INT64);
            typedef HRESULT (STDMETHODCALLTYPE *FnVoid)(void*);
            WatcherCtx* wctx = (WatcherCtx*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(WatcherCtx));
            if (wctx) {
                InitializeCriticalSection(&wctx->cs);
                wctx->refs = 1;
                wctx->alive = 1;
                wctx->rt = &rt;
                RT_HSTRING hs_le = nullptr, hs_cl = nullptr;
                rt.StrNew(aqs_le_new, (UINT32)wcslen(aqs_le_new), &hs_le);
                rt.StrNew(aqs_cl_new, (UINT32)wcslen(aqs_cl_new), &hs_cl);
                RtObj *w_le = nullptr, *w_cl = nullptr;
                DevWatcherAddedHandler* h_le = (DevWatcherAddedHandler*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(DevWatcherAddedHandler));
                DevWatcherAddedHandler* h_cl = (DevWatcherAddedHandler*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(DevWatcherAddedHandler));
                if (h_le) { h_le->vtbl = &kDevWatcherVtbl; h_le->refs = 1; h_le->wctx = wctx; h_le->is_ble = 1; watcher_ctx_addref(wctx); }
                if (h_cl) { h_cl->vtbl = &kDevWatcherVtbl; h_cl->refs = 1; h_cl->wctx = wctx; h_cl->is_ble = 0; watcher_ctx_addref(wctx); }
                INT64 tok_le = 0, tok_cl = 0;
                if (h_le && hs_le && SUCCEEDED(((FnCreateWatcher)di_stat->v->m[14])(di_stat, hs_le, &w_le)) && w_le) {
                    if (SUCCEEDED(((FnAddAdded)w_le->v->m[6])(w_le, h_le, &tok_le))) ((FnVoid)w_le->v->m[17])(w_le);
                }
                if (h_cl && hs_cl && SUCCEEDED(((FnCreateWatcher)di_stat->v->m[14])(di_stat, hs_cl, &w_cl)) && w_cl) {
                    if (SUCCEEDED(((FnAddAdded)w_cl->v->m[6])(w_cl, h_cl, &tok_cl))) ((FnVoid)w_cl->v->m[17])(w_cl);
                }
                Sleep(3000);
                InterlockedExchange(&wctx->alive, 0);
                if (w_le) {
                    ((FnVoid)w_le->v->m[18])(w_le);
                    if (tok_le) ((FnRemAdded)w_le->v->m[7])(w_le, tok_le);
                    ((IUnknown*)w_le)->Release();
                }
                if (w_cl) {
                    ((FnVoid)w_cl->v->m[18])(w_cl);
                    if (tok_cl) ((FnRemAdded)w_cl->v->m[7])(w_cl, tok_cl);
                    ((IUnknown*)w_cl)->Release();
                }
                EnterCriticalSection(&wctx->cs);
                for (int i = 0; i < wctx->count; i++) {
                    cb(wctx->items[i].name, wctx->items[i].id, wctx->items[i].addr, 0, 0, wctx->items[i].is_ble, ctx);
                }
                wctx->rt = nullptr;
                LeaveCriticalSection(&wctx->cs);
                if (hs_le) rt.StrDel(hs_le);
                if (hs_cl) rt.StrDel(hs_cl);
                if (h_le) dw_release(h_le);
                if (h_cl) dw_release(h_cl);
                watcher_ctx_release(wctx);
            }
        }
    }
    if (le_stat) ((IUnknown*)le_stat)->Release();
    if (bt_stat) ((IUnknown*)bt_stat)->Release();
    if (di_stat) ((IUnknown*)di_stat)->Release();
    rt_close(rt);
    return 1;
}

int gpu_bt_pair_device(const wchar_t* dev_id) {
    if (!dev_id || !dev_id[0]) return -1;
    RtRuntime rt;
    if (!rt_open(rt)) return -1;
    RT_HSTRING hs_cls = nullptr, hs_id = nullptr;
    const wchar_t* cls = L"Windows.Devices.Enumeration.DeviceInformation";
    rt.StrNew(cls, (UINT32)wcslen(cls), &hs_cls);
    rt.StrNew(dev_id, (UINT32)wcslen(dev_id), &hs_id);
    RtObj* stat = nullptr;
    int rc = -2;
    if (hs_cls && hs_id && SUCCEEDED(rt.RoAct(hs_cls, kIID_IDevInfoStatics, (void**)&stat)) && stat) {
        typedef HRESULT (STDMETHODCALLTYPE *FnCreate)(void*, RT_HSTRING, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetPair)(void*, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetCustom)(void*, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnAddReq)(void*, PairReqHandler*, INT64*);
        typedef HRESULT (STDMETHODCALLTYPE *FnRemReq)(void*, INT64);
        typedef HRESULT (STDMETHODCALLTYPE *FnCustPair)(void*, UINT32, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnStdPair)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetI)(void*, int*);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetBool)(void*, unsigned char*);
        void* op_di = nullptr;
        if (SUCCEEDED(((FnCreate)stat->v->m[6])(stat, hs_id, &op_di)) && op_di) {
            if (rt_wait_async(op_di, 2500) == 1) {
                RtObj* di = nullptr;
                if (SUCCEEDED(((FnGetResPtr)((RtObj*)op_di)->v->m[8])(op_di, (void**)&di)) && di) {
                    RtObj* di2 = nullptr;
                    if (SUCCEEDED(((IUnknown*)di)->QueryInterface(kIID_IDevInfo2, (void**)&di2)) && di2) {
                        RtObj* pr = nullptr;
                        if (SUCCEEDED(((FnGetPair)di2->v->m[7])(di2, &pr)) && pr) {
                            unsigned char is_paired = 0;
                            ((FnGetBool)pr->v->m[6])(pr, &is_paired);
                            if (is_paired) {
                                rc = 0;
                            } else {
                                RtObj* pr2 = nullptr;
                                RtObj* cust = nullptr;
                                void* op_pr = nullptr;
                                INT64 tok = 0;
                                PairReqHandler* handler = (PairReqHandler*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(PairReqHandler));
                                if (handler) { handler->vtbl = &kPairHandlerVtbl; handler->refs = 1; handler->alive = 1; }
                                if (handler && SUCCEEDED(((IUnknown*)pr)->QueryInterface(kIID_IDevPairing2, (void**)&pr2)) && pr2) {
                                    if (SUCCEEDED(((FnGetCustom)pr2->v->m[7])(pr2, &cust)) && cust) {
                                        ((FnAddReq)cust->v->m[9])(cust, handler, &tok);
                                        ((FnCustPair)cust->v->m[6])(cust, 0x1D /* ConfirmOnly | DisplayPin | ConfirmPinMatch */, &op_pr);
                                    }
                                }
                                if (!op_pr) {
                                    ((FnStdPair)pr->v->m[8])(pr, &op_pr);
                                }
                                if (op_pr) {
                                    if (rt_wait_async(op_pr, 12000) == 1) {
                                        RtObj* pres = nullptr;
                                        if (SUCCEEDED(((FnGetResPtr)((RtObj*)op_pr)->v->m[8])(op_pr, (void**)&pres)) && pres) {
                                            int st = -1;
                                            if (SUCCEEDED(((FnGetI)pres->v->m[6])(pres, &st))) {
                                                rc = (st == 0 || st == 19 /* AlreadyPaired */) ? 0 : -10 - st;
                                            }
                                            ((IUnknown*)pres)->Release();
                                        }
                                    }
                                    ((IUnknown*)op_pr)->Release();
                                }
                                if (cust) {
                                    if (tok) ((FnRemReq)cust->v->m[10])(cust, tok);
                                    ((IUnknown*)cust)->Release();
                                }
                                if (handler) {
                                    InterlockedExchange(&handler->alive, 0);
                                    pair_release(handler);
                                }
                                if (pr2) ((IUnknown*)pr2)->Release();
                            }
                            ((IUnknown*)pr)->Release();
                        }
                        ((IUnknown*)di2)->Release();
                    }
                    ((IUnknown*)di)->Release();
                }
            }
            ((IUnknown*)op_di)->Release();
        }
        ((IUnknown*)stat)->Release();
    }
    if (hs_id) rt.StrDel(hs_id);
    if (hs_cls) rt.StrDel(hs_cls);
    rt_close(rt);
    return rc;
}

int gpu_bt_unpair_device(const wchar_t* dev_id) {
    if (!dev_id || !dev_id[0]) return -1;
    RtRuntime rt;
    if (!rt_open(rt)) return -1;
    RT_HSTRING hs_cls = nullptr, hs_id = nullptr;
    const wchar_t* cls = L"Windows.Devices.Enumeration.DeviceInformation";
    rt.StrNew(cls, (UINT32)wcslen(cls), &hs_cls);
    rt.StrNew(dev_id, (UINT32)wcslen(dev_id), &hs_id);
    RtObj* stat = nullptr;
    int rc = -2;
    if (hs_cls && hs_id && SUCCEEDED(rt.RoAct(hs_cls, kIID_IDevInfoStatics, (void**)&stat)) && stat) {
        typedef HRESULT (STDMETHODCALLTYPE *FnCreate)(void*, RT_HSTRING, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetResPtr)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetPair)(void*, RtObj**);
        typedef HRESULT (STDMETHODCALLTYPE *FnUnpair)(void*, void**);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetI)(void*, int*);
        void* op_di = nullptr;
        if (SUCCEEDED(((FnCreate)stat->v->m[6])(stat, hs_id, &op_di)) && op_di) {
            if (rt_wait_async(op_di, 2500) == 1) {
                RtObj* di = nullptr;
                if (SUCCEEDED(((FnGetResPtr)((RtObj*)op_di)->v->m[8])(op_di, (void**)&di)) && di) {
                    RtObj* di2 = nullptr;
                    if (SUCCEEDED(((IUnknown*)di)->QueryInterface(kIID_IDevInfo2, (void**)&di2)) && di2) {
                        RtObj* pr = nullptr;
                        if (SUCCEEDED(((FnGetPair)di2->v->m[7])(di2, &pr)) && pr) {
                            RtObj* pr2 = nullptr;
                            if (SUCCEEDED(((IUnknown*)pr)->QueryInterface(kIID_IDevPairing2, (void**)&pr2)) && pr2) {
                                void* op_un = nullptr;
                                if (SUCCEEDED(((FnUnpair)pr2->v->m[9])(pr2, &op_un)) && op_un) {
                                    if (rt_wait_async(op_un, 6000) == 1) {
                                        RtObj* ures = nullptr;
                                        if (SUCCEEDED(((FnGetResPtr)((RtObj*)op_un)->v->m[8])(op_un, (void**)&ures)) && ures) {
                                            int st = -1;
                                            if (SUCCEEDED(((FnGetI)ures->v->m[6])(ures, &st))) {
                                                // Unpaired(0) or AlreadyUnpaired(1) -> ok; AccessDenied(3) -> 3; else fail
                                                rc = (st == 0 || st == 1) ? 0 : (st == 3 ? 3 : -10 - st);
                                            }
                                            ((IUnknown*)ures)->Release();
                                        }
                                    }
                                    ((IUnknown*)op_un)->Release();
                                }
                                ((IUnknown*)pr2)->Release();
                            }
                            ((IUnknown*)pr)->Release();
                        }
                        ((IUnknown*)di2)->Release();
                    }
                    ((IUnknown*)di)->Release();
                }
            }
            ((IUnknown*)op_di)->Release();
        }
        ((IUnknown*)stat)->Release();
    }
    if (hs_id) rt.StrDel(hs_id);
    if (hs_cls) rt.StrDel(hs_cls);
    rt_close(rt);
    return rc;
}

int gpu_desktop_surface_sig(uint64_t* out_sig) {
    if (!out_sig) return 0;
    *out_sig = 0;
    HWND progman = FindWindowExW(nullptr, nullptr, L"Progman", nullptr);
    if (!progman) return 0;
    HWND ww = FindWindowExW(progman, nullptr, L"WorkerW", nullptr);
    HWND target = (ww && IsWindowVisible(ww)) ? ww : progman;
    RECT rc = {};
    if (!GetWindowRect(target, &rc)) return 0;
    int w = rc.right - rc.left;
    int h = rc.bottom - rc.top;
    if (w < 64 || h < 64) return 0;
    if (w > 1920) w = 1920;
    if (h > 1080) h = 1080;
    HDC hdc = GetDC(target);
    if (!hdc) return 0;
    HDC mem = CreateCompatibleDC(hdc);
    BITMAPINFO bmi = {};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    void* bits = nullptr;
    HBITMAP dib = mem ? CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0) : nullptr;
    int ok = 0;
    if (mem && dib && bits) {
        HGDIOBJ old = SelectObject(mem, dib);
        if (PrintWindow(target, mem, 2 /* PW_RENDERFULLCONTENT */)) {
            const uint32_t* px = (const uint32_t*)bits;
            uint64_t hash = 1469598103934665603ULL;
            for (int gy = 0; gy < 9; gy++) {
                int y = (gy * (h - 1) + 4) / 8;
                if (y >= h) y = h - 1;
                for (int gx = 0; gx < 16; gx++) {
                    int x = (gx * (w - 1) + 8) / 15;
                    if (x >= w) x = w - 1;
                    uint32_t c = px[(size_t)y * (size_t)w + (size_t)x] & 0x00FFFFFFu;
                    hash ^= (uint64_t)c;
                    hash *= 1099511628211ULL;
                }
            }
            *out_sig = hash;
            ok = 1;
        }
        SelectObject(mem, old);
    }
    if (dib) DeleteObject(dib);
    if (mem) DeleteDC(mem);
    ReleaseDC(target, hdc);
    return ok;
}

static const GUID kCLSID_DesktopWallpaper = { 0xC2CF3110, 0x460E, 0x4FC1, { 0xB9,0xD0, 0x8A,0x1C, 0x0C,0x9C,0xC4,0xBD } };
static const GUID kIID_IDesktopWallpaper   = { 0xB92B56A9, 0x8B55, 0x4E14, { 0x9A,0x89, 0x01,0x99,0xBB,0xB6,0xF9,0x3B } };
struct DwVtbl { void* m[20]; };
struct DwObj  { DwVtbl* v; };

int gpu_set_desktop_wallpaper(const wchar_t* path) {
    if (!path || !path[0]) return 0;
    HRESULT ci = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    bool did_co = (ci == S_OK || ci == S_FALSE);
    DwObj* dw = nullptr;
    int ok = 0;
    if (SUCCEEDED(CoCreateInstance(kCLSID_DesktopWallpaper, nullptr, CLSCTX_LOCAL_SERVER, kIID_IDesktopWallpaper, (void**)&dw)) && dw) {
        typedef HRESULT (STDMETHODCALLTYPE *FnSetPos)(void*, int);
        typedef HRESULT (STDMETHODCALLTYPE *FnGetPos)(void*, int*);
        typedef HRESULT (STDMETHODCALLTYPE *FnSetWp)(void*, LPCWSTR, LPCWSTR);
        typedef HRESULT (STDMETHODCALLTYPE *FnEnable)(void*, BOOL);
        int cur_pos = -1;
        if (FAILED(((FnGetPos)dw->v->m[11])(dw, &cur_pos)) || cur_pos != 4) {
            ((FnSetPos)dw->v->m[10])(dw, 4 /* DWPOS_FILL */);
        }
        ((FnEnable)dw->v->m[18])(dw, TRUE);
        if (SUCCEEDED(((FnSetWp)dw->v->m[3])(dw, nullptr, path))) {
            ok = 1;
        }
        ((IUnknown*)dw)->Release();
    }
    if (did_co) CoUninitialize();
    if (!ok) {
        // Fallback for shell replacement mode when Explorer COM server is unloaded (omit SPIF_SENDCHANGE to avoid bottom tray flash)
        ok = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, (PVOID)path, SPIF_UPDATEINIFILE) ? 1 : 0;
    }
    return ok;
}

} // extern "C"
