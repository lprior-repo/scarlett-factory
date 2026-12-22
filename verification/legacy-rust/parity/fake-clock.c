/* Preloaded into the original Node server and the native binary by the parity replays.
 * SCARLETT_PARITY_FAKE_NOW_MS pins the wall clock to that instant on first read; the clock then
 * advances at the real rate, so timers and monotonic clocks are untouched. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/time.h>
#include <time.h>

typedef int (*clock_gettime_fn)(clockid_t, struct timespec *);

static clock_gettime_fn real_clock_gettime(void) {
    static clock_gettime_fn real;
    if (real == NULL) {
        real = (clock_gettime_fn)dlsym(RTLD_NEXT, "clock_gettime");
    }
    return real;
}

static int64_t real_realtime_ns(void) {
    struct timespec now;
    real_clock_gettime()(CLOCK_REALTIME, &now);
    return (int64_t)now.tv_sec * 1000000000LL + now.tv_nsec;
}

static int64_t wall_now_ns(void) {
    static int64_t fake_start_ns;
    static int64_t real_start_ns;
    static int state; /* 0 unread, 1 unpinned, 2 pinned */
    if (state == 0) {
        const char *pinned = getenv("SCARLETT_PARITY_FAKE_NOW_MS");
        state = pinned == NULL ? 1 : 2;
        if (state == 2) {
            fake_start_ns = strtoll(pinned, NULL, 10) * 1000000LL;
            real_start_ns = real_realtime_ns();
        }
    }
    int64_t real = real_realtime_ns();
    return state == 2 ? fake_start_ns + (real - real_start_ns) : real;
}

int clock_gettime(clockid_t id, struct timespec *ts) {
    if (id != CLOCK_REALTIME) {
        return real_clock_gettime()(id, ts);
    }
    int64_t ns = wall_now_ns();
    ts->tv_sec = ns / 1000000000LL;
    ts->tv_nsec = ns % 1000000000LL;
    return 0;
}

int gettimeofday(struct timeval *tv, void *tz) {
    (void)tz;
    int64_t ns = wall_now_ns();
    tv->tv_sec = ns / 1000000000LL;
    tv->tv_usec = (ns % 1000000000LL) / 1000;
    return 0;
}

time_t time(time_t *out) {
    time_t now = (time_t)(wall_now_ns() / 1000000000LL);
    if (out != NULL) {
        *out = now;
    }
    return now;
}
