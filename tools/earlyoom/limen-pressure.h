/* Limen policy, kept separate so the exact predicate is tested natively.
 * PSI full is the percentage of time ALL non-idle tasks stalled on memory.
 * Gate on headroom too: historical PSI must not kill after memory recovers.
 */
#ifndef LIMEN_PRESSURE_H
#define LIMEN_PRESSURE_H
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static inline int limen_pressure_signal(double available_percent, double full_avg10)
{
    if (available_percent > 20.0 || full_avg10 < 10.0)
        return 0;
    return full_avg10 >= 25.0 ? SIGKILL : SIGTERM;
}

/* Use the same predicate during victim selection and TERM escalation. */
static inline int limen_pressure_read_signal(double available_percent)
{
    const char *enabled = getenv("LIMEN_EARLYOOM_PSI");
    if (!enabled || strcmp(enabled, "1") != 0 || available_percent > 20.0)
        return 0;
    FILE *psi = fopen("/proc/pressure/memory", "re");
    if (!psi)
        return 0; /* Ordinary memory thresholds still protect this case. */
    char line[256];
    double full = 0;
    while (fgets(line, sizeof(line), psi)) {
        if (sscanf(line, "full avg10=%lf", &full) == 1)
            break;
    }
    fclose(psi);
    int sig = limen_pressure_signal(available_percent, full);
    if (sig)
        fprintf(stderr, "LIMEN_MEMORY_PRESSURE:full_avg10=%.2f:available_percent=%.2f\n", full, available_percent);
    return sig;
}
#endif
