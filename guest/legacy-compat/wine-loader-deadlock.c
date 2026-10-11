/* Deliberately suspend a loader-lock owner. This is a shutdown-recovery
 * fixture, not a DXVK or GPU workload. Without the launch supervisor it
 * waits indefinitely, exactly like the observed Heaven close failure.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>

typedef LONG (WINAPI *lock_fn)(ULONG, ULONG *, ULONG_PTR *);
static lock_fn lock_loader;
static HANDLE ready;

static DWORD WINAPI owner(void *unused)
{
    ULONG disposition;
    ULONG_PTR cookie;
    (void)unused;
    if (lock_loader(0, &disposition, &cookie))
        ExitProcess(2);
    SetEvent(ready);
    Sleep(INFINITE);
    return 0;
}

int main(int argc, char **argv)
{
    HANDLE thread;
    HWND window;
    (void)argv;
    setvbuf(stdout, NULL, _IONBF, 0);
    window = CreateWindowW(L"STATIC", L"Loader-lock recovery fixture", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                           20, 20, 400, 200, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window) return 2;
    Sleep(5000);
    if (argc == 1) DestroyWindow(window);
    lock_loader = (lock_fn)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "LdrLockLoaderLock");
    ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!lock_loader || !ready)
        return 2;
    thread = CreateThread(NULL, 0, owner, NULL, 0, NULL);
    if (!thread || WaitForSingleObject(ready, 10000) != WAIT_OBJECT_0 || SuspendThread(thread) == (DWORD)-1)
        return 2;
    puts("ASTERION_LOADER_DEADLOCK_FIXTURE:owner suspended while holding loader lock");
    GetModuleHandleW(L"version.dll");
    puts("ASTERION_LOADER_DEADLOCK_FIXTURE:unexpectedly escaped deadlock");
    return 3;
}
