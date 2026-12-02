/*
 * Windows CRT runtime subset for synchronous Saqima programs.
 *
 * Async task/process/network services remain POSIX-only; this file supplies
 * panics, allocator state and executor lifecycle symbols so sync programs and
 * catch/panic code can link against the MinGW CRT and run on Windows.
 */
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define SAQ_PANIC_FRAME_MAX 64

static jmp_buf *g_panic_jump;
static jmp_buf *g_panic_frames[SAQ_PANIC_FRAME_MAX];
static int g_panic_depth;
static const char *g_panic_message;
static int g_panicked;
static int g_allocator_mode;
static int64_t g_allocator_fail_after = -1;
static int64_t g_allocator_live_bytes;
static int64_t g_allocator_live_count;

void saq_allocator_configure(int32_t mode, int64_t fail_after) {
    g_allocator_mode = mode;
    g_allocator_fail_after = fail_after;
    g_allocator_live_bytes = 0;
    g_allocator_live_count = 0;
}

int64_t saq_allocator_live_bytes(void) { return g_allocator_live_bytes; }
int64_t saq_allocator_live_count(void) { return g_allocator_live_count; }

int32_t saq_executor_workers(void) { return 0; }
int32_t saq_executor_pending(void) { return 0; }
int32_t saq_executor_dropped(void) { return 0; }
int32_t saq_executor_shutdown(void) { return 0; }

void saq_panic_push_frame(void *buffer) {
    if (g_panic_depth < SAQ_PANIC_FRAME_MAX) {
        g_panic_frames[g_panic_depth] = g_panic_jump;
    }
    g_panic_depth += 1;
    g_panic_jump = (jmp_buf *)buffer;
}

void saq_panic_pop_frame(void) {
    if (g_panic_depth > 0) {
        g_panic_depth -= 1;
        g_panic_jump = (g_panic_depth < SAQ_PANIC_FRAME_MAX)
                           ? g_panic_frames[g_panic_depth]
                           : NULL;
    } else {
        g_panic_jump = NULL;
    }
}

const char *saq_panic_message(void) {
    return g_panic_message ? g_panic_message : "panic";
}

void saq_panic(const char *message) {
    g_panic_message = message;
    if (g_panic_jump) {
        longjmp(*g_panic_jump, 1);
    }
    fprintf(stderr, "panic: %s\n", message ? message : "unknown");
    fflush(stderr);
    abort();
}

void saq_panic_abort(const char *message) {
    fprintf(stderr, "panic: %s\n", message ? message : "unknown");
    fflush(stderr);
    abort();
}

int32_t saq_panicked(void) { return g_panicked; }

int saq_panic_guard(int (*entry)(void)) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        int result = entry();
        g_panic_jump = previous;
        return result;
    }
    g_panic_jump = previous;
    fprintf(stderr, "panic: %s\n", g_panic_message ? g_panic_message : "unknown");
    fflush(stderr);
    return 101;
}

int saq_panic_guard_void(void (*entry)(void)) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        entry();
        g_panic_jump = previous;
        return 0;
    }
    g_panic_jump = previous;
    fprintf(stderr, "panic: %s\n", g_panic_message ? g_panic_message : "unknown");
    fflush(stderr);
    return 101;
}

int saq_panic_guard_async_i32(void *task, int (*poll)(void *), void *result) {
    (void)task;
    (void)poll;
    (void)result;
    return 101;
}

int saq_panic_guard_async_void(void *task, int (*poll)(void *)) {
    (void)task;
    (void)poll;
    return 101;
}
