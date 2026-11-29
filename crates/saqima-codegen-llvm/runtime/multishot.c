/*
 * Stackful multi-shot continuation runtime for Saqima.
 *
 * A multi-shot `handle` body runs on its own fiber stack. An effect operation
 * yields from the fiber to the handler; `resume(value)` restores a snapshot of
 * the fiber (stack bytes plus the platform context) and enters it again. The
 * snapshot is immutable, so a handler may resume the same continuation many
 * times.
 *
 * This file is compiled by clang together with the emitted LLVM IR. It is an
 * internal runtime, not a stable ABI boundary.
 */
#define _XOPEN_SOURCE 600

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ucontext.h>

typedef int32_t saq_i32;
typedef int64_t saq_i64;

typedef struct saq_snapshot saq_snapshot;
typedef struct saq_fiber saq_fiber;

struct saq_fiber {
    ucontext_t ctx;
    ucontext_t caller;
    void *stack;
    size_t stack_size;
    void *body;
    void *env;
    void *dispatch;
    void *hctx;
    void *vtable;
    saq_i32 effect_id;
    saq_i32 depth;
    saq_i32 state; /* 0 running, 1 yielded, 2 done */
    saq_i32 op_index;
    saq_i32 argc;
    saq_i64 result;
    saq_i64 slot;
    saq_i64 args[8];
};

struct saq_snapshot {
    ucontext_t ctx;
    void *mc_saved;
    void *mc_work;
    size_t mc_size;
    void *stack_copy;
    size_t stack_size;
    saq_fiber *fiber;
};

static __thread saq_fiber *saq_tls_fiber;
static __thread saq_snapshot *saq_tls_snapshot;
static __thread saq_fiber *saq_tls_starting;

static void saq_snapshot_capture(saq_fiber *fiber, saq_snapshot *snap) {
    snap->fiber = fiber;
    snap->stack_size = fiber->stack_size;
    snap->stack_copy = malloc(snap->stack_size);
    if (!snap->stack_copy) {
        exit(106);
    }
    memcpy(snap->stack_copy, fiber->stack, snap->stack_size);
    snap->ctx = fiber->ctx;
#if defined(__APPLE__)
    snap->mc_size = fiber->ctx.uc_mcsize;
    if (snap->mc_size == 0) {
        exit(106);
    }
    snap->mc_saved = malloc(snap->mc_size);
    snap->mc_work = malloc(snap->mc_size);
    if (!snap->mc_saved || !snap->mc_work) {
        exit(106);
    }
    memcpy(snap->mc_saved, fiber->ctx.uc_mcontext, snap->mc_size);
#else
    snap->mc_size = 0;
    snap->mc_saved = NULL;
    snap->mc_work = NULL;
#endif
}

static void saq_snapshot_restore(saq_snapshot *snap) {
    saq_fiber *fiber = snap->fiber;
    memcpy(fiber->stack, snap->stack_copy, snap->stack_size);
    fiber->ctx = snap->ctx;
#if defined(__APPLE__)
    memcpy(snap->mc_work, snap->mc_saved, snap->mc_size);
    fiber->ctx.uc_mcontext = snap->mc_work;
#endif
}

static void saq_snapshot_release(saq_snapshot *snap) {
    free(snap->stack_copy);
    free(snap->mc_saved);
    free(snap->mc_work);
    snap->stack_copy = NULL;
    snap->mc_saved = NULL;
    snap->mc_work = NULL;
}

/* Runs on the caller stack. Calls the handler method for the current
 * suspension and returns its (i64-encoded) result as the answer of the
 * delimited continuation. */
static saq_i64 saq_dispatch(saq_fiber *fiber) {
    saq_snapshot snap;
    saq_snapshot_capture(fiber, &snap);
    saq_snapshot *previous = saq_tls_snapshot;
    saq_fiber *previous_fiber = saq_tls_fiber;
    saq_tls_snapshot = &snap;
    /* Handler code runs on the caller stack. An effect operation performed by
     * the handler itself must not be captured by the suspended fiber. */
    saq_tls_fiber = NULL;
    saq_i64 result =
        ((saq_i64(*)(void *, void *, void *))fiber->dispatch)(
            fiber, fiber->hctx, fiber->vtable);
    saq_tls_snapshot = previous;
    saq_tls_fiber = previous_fiber;
    saq_snapshot_release(&snap);
    return result;
}

static void saq_fiber_entry(void) {
    saq_fiber *fiber = saq_tls_starting;
    saq_tls_fiber = fiber;
    fiber->result =
        ((saq_i64(*)(void *, void *, void *))fiber->body)(
            fiber->env, fiber->hctx, fiber->vtable);
    fiber->state = 2;
    saq_tls_fiber = NULL;
    swapcontext(&fiber->ctx, &fiber->caller);
    exit(107);
}

saq_fiber *saq_fiber_new(void *body, void *env, void *dispatch,
                         saq_i32 effect_id, saq_i32 depth) {
    saq_fiber *fiber = calloc(1, sizeof(saq_fiber));
    if (!fiber) {
        exit(106);
    }
    fiber->stack_size = 256 * 1024;
    fiber->stack = malloc(fiber->stack_size);
    if (!fiber->stack) {
        exit(106);
    }
    fiber->body = body;
    fiber->env = env;
    fiber->dispatch = dispatch;
    fiber->effect_id = effect_id;
    fiber->depth = depth;
    return fiber;
}

void saq_fiber_free(saq_fiber *fiber) {
    if (!fiber) {
        return;
    }
    free(fiber->stack);
    free(fiber);
}

/* Start the body and, if it yields, dispatch the handler. */
saq_i64 saq_fiber_run(saq_fiber *fiber, void *hctx, void *vtable) {
    fiber->hctx = hctx;
    fiber->vtable = vtable;
    getcontext(&fiber->ctx);
    fiber->ctx.uc_stack.ss_sp = fiber->stack;
    fiber->ctx.uc_stack.ss_size = fiber->stack_size;
    fiber->ctx.uc_link = &fiber->caller;
    makecontext(&fiber->ctx, saq_fiber_entry, 0);

    saq_fiber *previous = saq_tls_fiber;
    saq_tls_starting = fiber;
    saq_tls_fiber = fiber;
    swapcontext(&fiber->caller, &fiber->ctx);
    saq_tls_fiber = previous;
    if (fiber->state == 2) {
        return fiber->result;
    }
    return saq_dispatch(fiber);
}

/* Called at an effect operation site on the fiber. Yields to the caller and
 * returns the value supplied by `resume`. */
saq_i64 saq_fiber_effect(saq_i32 op_index, saq_i32 argc, saq_i64 a0,
                         saq_i64 a1, saq_i64 a2, saq_i64 a3) {
    saq_fiber *fiber = saq_tls_fiber;
    if (!fiber) {
        exit(103);
    }
    fiber->op_index = op_index;
    fiber->argc = argc;
    fiber->args[0] = a0;
    fiber->args[1] = a1;
    fiber->args[2] = a2;
    fiber->args[3] = a3;
    fiber->state = 1;
    swapcontext(&fiber->ctx, &fiber->caller);
    fiber->state = 0;
    return fiber->slot;
}

saq_i32 saq_multishot_matches(saq_i32 effect_id, saq_i32 depth) {
    saq_fiber *fiber = saq_tls_fiber;
    return fiber != NULL && fiber->effect_id == effect_id &&
           fiber->depth == depth;
}

saq_i32 saq_fiber_op(saq_fiber *fiber) { return fiber->op_index; }

saq_i64 saq_fiber_arg(saq_fiber *fiber, saq_i32 index) {
    if (index < 0 || index >= 8) {
        return 0;
    }
    return fiber->args[index];
}

/* Called from a handler method. Restores the suspended continuation, feeds it
 * `value`, and returns the continuation's final answer. If the continuation
 * yields again, dispatch the handler for that operation and use its return
 * value as the answer. */
saq_i64 saq_resume(saq_i64 value) {
    saq_snapshot *snap = saq_tls_snapshot;
    if (!snap) {
        exit(103);
    }
    saq_fiber *fiber = snap->fiber;
    saq_snapshot_restore(snap);
    fiber->slot = value;
    fiber->state = 0;
    saq_fiber *previous = saq_tls_fiber;
    saq_tls_fiber = fiber;
    swapcontext(&fiber->caller, &fiber->ctx);
    saq_tls_fiber = previous;
    if (fiber->state == 2) {
        return fiber->result;
    }
    return saq_dispatch(fiber);
}
