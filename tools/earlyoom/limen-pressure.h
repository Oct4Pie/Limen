/* Limen policy, kept separate so the exact predicate is tested natively.
 * PSI full is the percentage of time ALL non-idle tasks stalled on memory.
 * Gate on headroom too: historical PSI must not kill after memory recovers.
 */
#ifndef LIMEN_PRESSURE_H
#define LIMEN_PRESSURE_H
#include <signal.h>
static inline int limen_pressure_signal(double available_percent, double full_avg10)
{
    if (available_percent > 20.0 || full_avg10 < 10.0)
        return 0;
    return full_avg10 >= 25.0 ? SIGKILL : SIGTERM;
}
#endif
