/*
 * A store-buffering litmus test for the x86-64 game-code path.
 *
 * This is x86-64 on purpose: native AArch64 Proton/Wine runs it through FEX,
 * as it does existing x64 Windows games. Both relaxed loads seeing zero is
 * forbidden by x86 TSO. Interlocked operations only coordinate trials; the
 * stores and loads under test remain relaxed.
 */

#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <windows.h>

enum { ITERATIONS = 500000 };

static _Atomic LONG left_word;
static _Atomic LONG right_word;
static _Atomic LONG left_result;
static _Atomic LONG right_result;
static volatile LONG phase;
static volatile LONG completed;

static LONG current_phase(void) {
    return InterlockedCompareExchange(&phase, 0, 0);
}

static DWORD WINAPI worker(void *parameter) {
    const intptr_t side = (intptr_t)parameter;
    for (LONG iteration = 1; iteration <= ITERATIONS; ++iteration) {
        while (current_phase() < iteration) {
            SwitchToThread();
        }
        if (side == 0) {
            atomic_store_explicit(&left_word, 1, memory_order_relaxed);
            atomic_signal_fence(memory_order_seq_cst);
            atomic_store_explicit(&left_result,
                                  atomic_load_explicit(&right_word, memory_order_relaxed),
                                  memory_order_relaxed);
        } else {
            atomic_store_explicit(&right_word, 1, memory_order_relaxed);
            atomic_signal_fence(memory_order_seq_cst);
            atomic_store_explicit(&right_result,
                                  atomic_load_explicit(&left_word, memory_order_relaxed),
                                  memory_order_relaxed);
        }
        InterlockedIncrement(&completed);
        while (current_phase() == iteration) {
            SwitchToThread();
        }
    }
    return 0;
}

int main(void) {
    HANDLE workers[2];
    workers[0] = CreateThread(NULL, 0, worker, (void *)0, 0, NULL);
    workers[1] = CreateThread(NULL, 0, worker, (void *)1, 0, NULL);
    if (workers[0] == NULL || workers[1] == NULL) {
        fputs("ASTERION_FEX_ORDERING_FAILED:create-thread\n", stderr);
        return 2;
    }

    LONG forbidden = 0;
    for (LONG iteration = 1; iteration <= ITERATIONS; ++iteration) {
        atomic_store_explicit(&left_word, 0, memory_order_relaxed);
        atomic_store_explicit(&right_word, 0, memory_order_relaxed);
        atomic_store_explicit(&left_result, -1, memory_order_relaxed);
        atomic_store_explicit(&right_result, -1, memory_order_relaxed);
        InterlockedExchange(&completed, 0);
        InterlockedExchange(&phase, iteration);
        while (InterlockedCompareExchange(&completed, 0, 0) != 2) {
            SwitchToThread();
        }
        if (atomic_load_explicit(&left_result, memory_order_relaxed) == 0
            && atomic_load_explicit(&right_result, memory_order_relaxed) == 0) {
            ++forbidden;
        }
    }
    InterlockedExchange(&phase, ITERATIONS + 1);

    WaitForMultipleObjects(2, workers, TRUE, 10000);
    CloseHandle(workers[0]);
    CloseHandle(workers[1]);
    if (forbidden != 0) {
        printf("ASTERION_FEX_ORDERING_FAILED:iterations=%d forbidden=%ld\n", ITERATIONS, forbidden);
        return 1;
    }
    printf("ASTERION_FEX_ORDERING_OK:iterations=%d forbidden=0\n", ITERATIONS);
    return 0;
}
