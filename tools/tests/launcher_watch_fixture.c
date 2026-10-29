/* Native Wine broker control: window close, ignored close, exact exit status. */
#include <windows.h>
#include <string.h>
#include <stdio.h>
static int ignore_close;
static LRESULT CALLBACK window_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_CLOSE) {
        if (!ignore_close) PostQuitMessage(37);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}
int main(int argc, char **argv)
{
    ignore_close = argc > 1 && !strcmp(argv[1], "ignore-close");
    WNDCLASSW cls = { .lpfnWndProc = window_proc, .lpszClassName = L"LimenBrokerControl" };
    RegisterClassW(&cls);
    HWND hwnd = CreateWindowW(cls.lpszClassName, L"Limen broker test", WS_OVERLAPPEDWINDOW,
                             0, 0, 320, 200, NULL, NULL, NULL, NULL);
    if (!hwnd) return 2;
    ShowWindow(hwnd, SW_SHOW);
    puts("ready");
    fflush(stdout);
    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return (int)msg.wParam;
}
