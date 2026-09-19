/* A real Win32 window/swapchain test. --self-test automates input and resize.
 * This is not a game benchmark and is not a substitute for physical input tests.
 */
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <dxgi.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static unsigned keys;
static unsigned resizes;
static unsigned width = 640;
static unsigned height = 360;
static int running = 1;
static int resize_pending;

enum { BENCHMARK_FRAMES = 600 };
static uint64_t frame_times_ns[BENCHMARK_FRAMES];
static uint64_t render_times_ns[BENCHMARK_FRAMES];
static uint64_t present_times_ns[BENCHMARK_FRAMES];

static uint64_t ticks_to_ns(LONGLONG ticks, LONGLONG frequency)
{
    return (uint64_t)(ticks / frequency) * UINT64_C(1000000000) +
           (uint64_t)(ticks % frequency) * UINT64_C(1000000000) /
               (uint64_t)frequency;
}

static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    switch (message) {
    case WM_CLOSE:
        running = 0;
        return 0;
    case WM_KEYDOWN:
        if (wparam == VK_ESCAPE)
            running = 0;
        else if (wparam == VK_SPACE)
            ++keys;
        return 0;
    case WM_SIZE:
        if (LOWORD(lparam) && HIWORD(lparam)) {
            width = LOWORD(lparam);
            height = HIWORD(lparam);
            resize_pending = 1;
            ++resizes;
        }
        return 0;
    default:
        return DefWindowProcA(window, message, wparam, lparam);
    }
}

static int check(const char *call, HRESULT result)
{
    if (SUCCEEDED(result))
        return 1;
    fprintf(stderr, "ASTERION_WINDOW_FAILED:%s:0x%08lx\n", call, (unsigned long)result);
    return 0;
}

int main(int argc, char **argv)
{
    WNDCLASSA cls = {0};
    DXGI_SWAP_CHAIN_DESC desc = {0};
    D3D_FEATURE_LEVEL feature;
    ID3D11Device *device = NULL;
    ID3D11DeviceContext *context = NULL;
    IDXGISwapChain *swapchain = NULL;
    ID3D11Texture2D *buffer = NULL;
    ID3D11RenderTargetView *view = NULL;
    HWND window;
    unsigned frames = 0;
    int status = 1;
    int automatic = argc == 2 && !strcmp(argv[1], "--self-test");
    int benchmark = argc == 2 && !strcmp(argv[1], "--benchmark");
    unsigned frame_limit = benchmark ? BENCHMARK_FRAMES : 180;
    unsigned start_keys;
    unsigned start_resizes;
    LARGE_INTEGER frequency = {0};
    setvbuf(stdout, NULL, _IONBF, 0);
    if (benchmark && (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart <= 0)) {
        fputs("ASTERION_WINDOW_FAILED:QueryPerformanceFrequency\n", stderr);
        return 1;
    }
    cls.lpfnWndProc = window_proc;
    cls.hInstance = GetModuleHandleA(NULL);
    cls.lpszClassName = "AsterionD3D11Window";
    cls.hCursor = LoadCursor(NULL, IDC_ARROW);
    if (!RegisterClassA(&cls))
        return 1;
    window = CreateWindowA(cls.lpszClassName, "Asterion D3D11: Space changes color, Esc exits",
                           WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 640, 360,
                           NULL, NULL, cls.hInstance, NULL);
    if (!window)
        return 1;
    ShowWindow(window, SW_SHOW);
    SetForegroundWindow(window);
    desc.BufferDesc.Width = width;
    desc.BufferDesc.Height = height;
    desc.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.OutputWindow = window;
    desc.Windowed = TRUE;
    desc.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
    puts("ASTERION_WINDOW_CREATE_DEVICE_BEGIN");
    fflush(stdout);
    if (!check("D3D11CreateDeviceAndSwapChain", D3D11CreateDeviceAndSwapChain(
        NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION,
        &desc, &swapchain, &device, &feature, &context)))
        goto out;
    start_keys = keys;
    start_resizes = resizes;
    resize_pending = 1;
    while (running && (!(automatic || benchmark) || frames < frame_limit)) {
        MSG msg;
        FLOAT color[4] = {keys % 2 ? 0.0f : 1.0f, keys % 2 ? 1.0f : 0.0f, 1.0f, 1.0f};
        LARGE_INTEGER frame_start = {0};
        LARGE_INTEGER render_end = {0};
        LARGE_INTEGER present_end = {0};
        while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
        if (resize_pending) {
            ID3D11DeviceContext_OMSetRenderTargets(context, 0, NULL, NULL);
            if (view) { ID3D11RenderTargetView_Release(view); view = NULL; }
            if (buffer) { ID3D11Texture2D_Release(buffer); buffer = NULL; }
            if (!check("ResizeBuffers", IDXGISwapChain_ResizeBuffers(swapchain, 2, width, height,
                                                                    DXGI_FORMAT_UNKNOWN, 0)))
                goto out;
            if (!check("GetBuffer", IDXGISwapChain_GetBuffer(swapchain, 0, &IID_ID3D11Texture2D, (void **)&buffer)))
                goto out;
            if (!check("CreateRenderTargetView", ID3D11Device_CreateRenderTargetView(device,
                (ID3D11Resource *)buffer, NULL, &view)))
                goto out;
            resize_pending = 0;
        }
        if (benchmark)
            QueryPerformanceCounter(&frame_start);
        ID3D11DeviceContext_ClearRenderTargetView(context, view, color);
        if (benchmark) {
            ID3D11DeviceContext_Flush(context);
            QueryPerformanceCounter(&render_end);
        }
        if (!check("Present", IDXGISwapChain_Present(swapchain, 1, 0)))
            goto out;
        if (benchmark) {
            QueryPerformanceCounter(&present_end);
            render_times_ns[frames] = ticks_to_ns(
                render_end.QuadPart - frame_start.QuadPart, frequency.QuadPart);
            present_times_ns[frames] = ticks_to_ns(
                present_end.QuadPart - render_end.QuadPart, frequency.QuadPart);
            frame_times_ns[frames] = ticks_to_ns(
                present_end.QuadPart - frame_start.QuadPart, frequency.QuadPart);
        }
        ++frames;
        if (automatic && frames == 30) {
            INPUT events[2] = {{0}, {0}};
            events[0].type = INPUT_KEYBOARD;
            events[0].ki.wVk = VK_SPACE;
            events[1] = events[0];
            events[1].ki.dwFlags = KEYEVENTF_KEYUP;
            if (SendInput(2, events, sizeof(INPUT)) != 2)
                goto out;
        }
        if (automatic && frames == 60)
            SetWindowPos(window, NULL, 0, 0, 800, 500, SWP_NOMOVE | SWP_NOZORDER);
        if (!benchmark)
            Sleep(10);
    }
    if (automatic && (frames != 180 || keys <= start_keys || resizes <= start_resizes)) {
        fprintf(stderr, "ASTERION_WINDOW_FAILED:events:frames=%u keys=%u resizes=%u\n", frames, keys, resizes);
        goto out;
    }
    if (benchmark) {
        unsigned frame;
        printf("ASTERION_WINDOW_BENCHMARK_BEGIN frames=%u width=%u height=%u feature=0x%04x\n",
               frames, width, height, (unsigned)feature);
        for (frame = 0; frame < frames; ++frame)
            printf("ASTERION_FRAME index=%u frame_ns=%" PRIu64
                   " render_ns=%" PRIu64 " present_ns=%" PRIu64 "\n",
                   frame, frame_times_ns[frame], render_times_ns[frame],
                   present_times_ns[frame]);
        printf("ASTERION_WINDOW_BENCHMARK_OK:frames=%u feature=0x%04x\n",
               frames, (unsigned)feature);
    } else {
        printf("ASTERION_WINDOW_OK:frames=%u keys=%u resizes=%u feature=0x%04x\n",
               frames, keys, resizes, (unsigned)feature);
    }
    status = 0;
out:
    if (context) ID3D11DeviceContext_ClearState(context);
    if (view) ID3D11RenderTargetView_Release(view);
    if (buffer) ID3D11Texture2D_Release(buffer);
    if (swapchain) IDXGISwapChain_Release(swapchain);
    if (context) ID3D11DeviceContext_Release(context);
    if (device) ID3D11Device_Release(device);
    DestroyWindow(window);
    return status;
}
