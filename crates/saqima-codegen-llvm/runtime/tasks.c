/*
 * Work-stealing async task executor for Saqima.
 *
 * Tasks are opaque handles owned by the generated code. Each task has a poll
 * function, a result accessor and a destroy function. Workers keep local deques
 * and steal from each other; a global deque receives tasks spawned outside a
 * worker.
 *
 * Shutdown cancels every live task, joins the workers and runs each remaining
 * state destructor ("async drop"). The process exits immediately after the main
 * wrapper calls saq_executor_shutdown, so task handles are not freed there.
 *
 * This is an internal runtime, not a stable ABI boundary.
 */
#define _POSIX_C_SOURCE 200809L
#define _DARWIN_C_SOURCE
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <poll.h>
#include <setjmp.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <signal.h>
#include <poll.h>

typedef void *(*saq_alloc_hook)(size_t);
typedef void (*saq_free_hook)(void *);
typedef void *(*saq_realloc_hook)(void *, size_t);

typedef struct {
    size_t size;
    uint64_t magic;
} saq_alloc_header;

#define SAQ_ALLOC_MAGIC 0x534151414c4c4f43ULL
#define SAQ_ALLOC_SYSTEM 0
#define SAQ_ALLOC_TRACKING 1

static saq_alloc_hook g_alloc_hook = malloc;
static saq_free_hook g_free_hook = free;
static saq_realloc_hook g_realloc_hook = realloc;
static atomic_int g_alloc_mode;
static atomic_llong g_alloc_fail_after = -1;
static atomic_ullong g_alloc_calls;
static atomic_ullong g_alloc_live_bytes;
static atomic_ullong g_alloc_live_count;

void *saq_alloc(int64_t size);
void saq_dealloc(void *pointer);

/*
 * Line-oriented APIs return `String` views.  Returning a pointer into an
 * `saq_file`/`saq_tcp_stream`/`saq_process` buffer makes the string dangle as
 * soon as the handle is freed (and silently changes when the ring buffer is
 * reused).  Copy into an allocation owned by the returned String; the caller
 * can release it with `string_free`/`Line::free`.
 */
static const char *saq_retain_string(const char *value) {
    const char *source = value ? value : "";
    size_t length = strlen(source);
    char *copy = (char *)saq_alloc((int64_t)(length + 1));
    if (!copy) {
        abort();
    }
    memcpy(copy, source, length + 1);
    return copy;
}

/* Explicit release for line results. */
void saq_string_free(const char *value) {
    if (value) {
        saq_dealloc((void *)value);
    }
}

void saq_allocator_set_hooks(saq_alloc_hook alloc_hook, saq_free_hook free_hook,
                             saq_realloc_hook realloc_hook) {
    if (alloc_hook) {
        g_alloc_hook = alloc_hook;
    }
    if (free_hook) {
        g_free_hook = free_hook;
    }
    if (realloc_hook) {
        g_realloc_hook = realloc_hook;
    }
}

void saq_allocator_configure(int32_t mode, int64_t fail_after) {
    atomic_store(&g_alloc_mode, mode == SAQ_ALLOC_TRACKING ? SAQ_ALLOC_TRACKING
                                                           : SAQ_ALLOC_SYSTEM);
    atomic_store(&g_alloc_fail_after, fail_after);
    atomic_store(&g_alloc_calls, 0);
    atomic_store(&g_alloc_live_bytes, 0);
    atomic_store(&g_alloc_live_count, 0);
}

void *saq_alloc(int64_t size) {
    if (size < 0) {
        return NULL;
    }
    int64_t limit = atomic_load(&g_alloc_fail_after);
    uint64_t call = atomic_fetch_add(&g_alloc_calls, 1);
    if (limit >= 0 && call >= (uint64_t)limit) {
        return NULL;
    }
    if (atomic_load(&g_alloc_mode) == SAQ_ALLOC_SYSTEM) {
        return g_alloc_hook((size_t)size);
    }
    size_t total = sizeof(saq_alloc_header) + (size_t)size;
    saq_alloc_header *header = (saq_alloc_header *)g_alloc_hook(total);
    if (!header) {
        return NULL;
    }
    header->size = (size_t)size;
    header->magic = SAQ_ALLOC_MAGIC;
    atomic_fetch_add(&g_alloc_live_bytes, (uint64_t)size);
    atomic_fetch_add(&g_alloc_live_count, 1);
    return (void *)(header + 1);
}

void saq_dealloc(void *pointer) {
    if (!pointer) {
        return;
    }
    if (atomic_load(&g_alloc_mode) == SAQ_ALLOC_SYSTEM) {
        g_free_hook(pointer);
        return;
    }
    saq_alloc_header *header = ((saq_alloc_header *)pointer) - 1;
    if (header->magic != SAQ_ALLOC_MAGIC) {
        fprintf(stderr, "allocator: invalid or double free\n");
        abort();
    }
    header->magic = 0;
    atomic_fetch_sub(&g_alloc_live_bytes, (uint64_t)header->size);
    atomic_fetch_sub(&g_alloc_live_count, 1);
    g_free_hook(header);
}

void *saq_realloc(void *pointer, int64_t size) {
    if (size < 0) {
        return NULL;
    }
    if (!pointer) {
        return saq_alloc(size);
    }
    if (atomic_load(&g_alloc_mode) == SAQ_ALLOC_SYSTEM) {
        return g_realloc_hook(pointer, (size_t)size);
    }
    saq_alloc_header *header = ((saq_alloc_header *)pointer) - 1;
    if (header->magic != SAQ_ALLOC_MAGIC) {
        fprintf(stderr, "allocator: invalid realloc\n");
        abort();
    }
    size_t old_size = header->size;
    void *replacement = saq_alloc(size);
    if (!replacement) {
        return NULL;
    }
    size_t copy = old_size < (size_t)size ? old_size : (size_t)size;
    memcpy(replacement, pointer, copy);
    saq_dealloc(pointer);
    return replacement;
}

/* Generic byte-addressed vector used by std.collections::Vec<T>. */
typedef struct {
    size_t elem_size;
    int64_t len;
    int64_t cap;
    unsigned char *data;
} saq_vec;

static int saq_vec_reserve(saq_vec *vector, int64_t needed) {
    if (needed <= vector->cap) {
        return 1;
    }
    int64_t next = vector->cap == 0 ? 4 : vector->cap * 2;
    while (next < needed) {
        next *= 2;
    }
    unsigned char *data =
        (unsigned char *)saq_realloc(vector->data, next * (int64_t)vector->elem_size);
    if (!data) {
        return 0;
    }
    vector->data = data;
    vector->cap = next;
    return 1;
}

uint64_t saq_vec_new(int64_t elem_size) {
    if (elem_size <= 0) {
        return 0;
    }
    saq_vec *vector = (saq_vec *)saq_alloc((int64_t)sizeof(saq_vec));
    if (!vector) {
        return 0;
    }
    vector->elem_size = (size_t)elem_size;
    vector->len = 0;
    vector->cap = 0;
    vector->data = NULL;
    return (uint64_t)(uintptr_t)vector;
}

int32_t saq_vec_push(uint64_t handle, const void *value) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector || !value || !saq_vec_reserve(vector, vector->len + 1)) {
        return 0;
    }
    memcpy(vector->data + vector->len * (int64_t)vector->elem_size, value,
           vector->elem_size);
    vector->len += 1;
    return 1;
}

int32_t saq_vec_get_into(uint64_t handle, int64_t index, void *out) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector || !out || index < 0 || index >= vector->len) {
        return 0;
    }
    memcpy(out, vector->data + index * (int64_t)vector->elem_size,
           vector->elem_size);
    return 1;
}

int32_t saq_vec_set(uint64_t handle, int64_t index, const void *value) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector || !value || index < 0 || index >= vector->len) {
        return 0;
    }
    memcpy(vector->data + index * (int64_t)vector->elem_size, value,
           vector->elem_size);
    return 1;
}

int32_t saq_vec_pop_into(uint64_t handle, void *out) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector || !out || vector->len == 0) {
        return 0;
    }
    vector->len -= 1;
    memcpy(out, vector->data + vector->len * (int64_t)vector->elem_size,
           vector->elem_size);
    return 1;
}

int64_t saq_vec_len(uint64_t handle) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    return vector ? vector->len : 0;
}

int64_t saq_vec_capacity(uint64_t handle) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    return vector ? vector->cap : 0;
}

uint64_t saq_vec_data(uint64_t handle) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    return vector ? (uint64_t)(uintptr_t)vector->data : 0;
}

void saq_vec_truncate(uint64_t handle, int64_t len) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector) {
        return;
    }
    if (len < 0) {
        len = 0;
    }
    if (len < vector->len) {
        vector->len = len;
    }
}

void saq_vec_clear(uint64_t handle) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (vector) {
        vector->len = 0;
    }
}

void *saq_vec_get_ptr(uint64_t handle, int64_t index) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector || index < 0 || index >= vector->len) {
        return NULL;
    }
    return vector->data + index * (int64_t)vector->elem_size;
}

void saq_vec_free(uint64_t handle) {
    saq_vec *vector = (saq_vec *)(uintptr_t)handle;
    if (!vector) {
        return;
    }
    if (vector->data) {
        saq_dealloc(vector->data);
    }
    saq_dealloc(vector);
}

int64_t saq_allocator_live_bytes(void) {
    return (int64_t)atomic_load(&g_alloc_live_bytes);
}

int64_t saq_allocator_live_count(void) {
    return (int64_t)atomic_load(&g_alloc_live_count);
}

/* Deterministic trap for checked integer arithmetic. */
void saq_arith_fail(int32_t kind) {
    switch (kind) {
    case 0:
        fprintf(stderr, "integer division by zero or overflow\n");
        break;
    case 2:
        fprintf(stderr, "shift count is out of range\n");
        break;
    case 3:
        fprintf(stderr, "float-to-integer conversion is out of range\n");
        break;
    default:
        fprintf(stderr, "integer arithmetic overflow\n");
        break;
    }
    fflush(stderr);
    exit(101);
}

/* Deterministic trap for checked array indexing. */
void saq_bounds_fail(int64_t index, int64_t len) {
    fprintf(stderr, "array index %lld is out of bounds for length %lld\n",
            (long long)index, (long long)len);
    fflush(stderr);
    exit(101);
}

/* Raw pointer helpers for the low-level allocation tests. */
void saq_ptr_store_i32(uint64_t handle, int32_t value) {
    if (handle) {
        memcpy((void *)(uintptr_t)handle, &value, sizeof(value));
    }
}

int32_t saq_ptr_load_i32(uint64_t handle) {
    int32_t value = 0;
    if (handle) {
        memcpy(&value, (void *)(uintptr_t)handle, sizeof(value));
    }
    return value;
}

/* Arena allocation: bump allocation inside large blocks. */
typedef struct saq_arena_block {
    struct saq_arena_block *next;
    size_t used;
    size_t capacity;
    size_t requested;
    unsigned char data[];
} saq_arena_block;

typedef struct {
    saq_arena_block *head;
} saq_arena;

uint64_t saq_arena_new(void) {
    saq_arena *arena = (saq_arena *)calloc(1, sizeof(saq_arena));
    return (uint64_t)(uintptr_t)arena;
}

uint64_t saq_arena_alloc(uint64_t handle, int64_t size) {
    saq_arena *arena = (saq_arena *)(uintptr_t)handle;
    if (!arena || size < 0) {
        return 0;
    }
    size_t alignment = sizeof(void *);
    size_t amount = (size_t)size;
    amount = (amount + alignment - 1) & ~(alignment - 1);
    if (amount == 0) {
        amount = alignment;
    }
    saq_arena_block *block = arena->head;
    if (!block || block->capacity - block->used < amount) {
        size_t capacity = amount > 4096 ? amount : 4096;
        saq_arena_block *next =
            (saq_arena_block *)malloc(sizeof(saq_arena_block) + capacity);
        if (!next) {
            return 0;
        }
        next->next = arena->head;
        next->used = 0;
        next->capacity = capacity;
        next->requested = 0;
        arena->head = next;
        block = next;
    }
    unsigned char *pointer = block->data + block->used;
    block->used += amount;
    block->requested += (size_t)size;
    return (uint64_t)(uintptr_t)pointer;
}

int64_t saq_arena_used_bytes(uint64_t handle) {
    saq_arena *arena = (saq_arena *)(uintptr_t)handle;
    if (!arena) {
        return 0;
    }
    int64_t total = 0;
    for (saq_arena_block *block = arena->head; block; block = block->next) {
        total += (int64_t)block->requested;
    }
    return total;
}

void saq_arena_reset(uint64_t handle) {
    saq_arena *arena = (saq_arena *)(uintptr_t)handle;
    if (!arena) {
        return;
    }
    saq_arena_block *block = arena->head;
    while (block) {
        saq_arena_block *next = block->next;
        free(block);
        block = next;
    }
    arena->head = NULL;
}

void saq_arena_free(uint64_t handle) {
    saq_arena *arena = (saq_arena *)(uintptr_t)handle;
    if (!arena) {
        return;
    }
    saq_arena_reset(handle);
    free(arena);
}

#define SAQ_MAX_WORKERS 16
#define SAQ_QUEUE_CAPACITY 4096

typedef struct saq_task saq_task;
typedef struct saq_scope saq_scope;
typedef struct saq_process_scope saq_process_scope;
static __thread saq_process_scope *g_process_scope;
static atomic_int g_panicked;
static __thread jmp_buf *g_panic_jump = NULL;
static __thread const char *g_panic_message = NULL;
#define SAQ_PANIC_FRAME_MAX 64
static __thread void *g_panic_frames[SAQ_PANIC_FRAME_MAX];
static __thread int g_panic_depth;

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
                           ? (jmp_buf *)g_panic_frames[g_panic_depth]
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

int32_t saq_panicked(void) {
    return atomic_load(&g_panicked);
}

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


static void saq_process_scope_retain(saq_process_scope *scope);
static void saq_process_scope_release(saq_process_scope *scope);
int32_t saq_process_cancel(uint64_t handle, int32_t grace_ms);

typedef struct saq_local_entry {
    uint64_t key;
    uint64_t value;
    int used;
    struct saq_local_entry *next;
} saq_local_entry;

struct saq_task {
    void *state;
    int (*poll)(void *);
    void *(*result)(void *);
    void (*destroy)(void *);
    atomic_int cancel;
    atomic_int done;
    atomic_int destroyed;
    atomic_int refs;
    saq_local_entry *locals;
    pthread_mutex_t lock;
    pthread_cond_t done_cond;
    pthread_mutex_t wait_lock;
    int wait_running;
    int wait_parked;
    saq_task *all_next;
    saq_scope *scopes;
    saq_process_scope *process_scope;
};

typedef struct {
    pthread_mutex_t lock;
    saq_task *items[SAQ_QUEUE_CAPACITY];
    int head;
    int tail;
} saq_deque;

static saq_deque g_global_queue;
static saq_deque g_worker_queues[SAQ_MAX_WORKERS];
static pthread_t g_worker_threads[SAQ_MAX_WORKERS];
static int g_worker_count;

static pthread_mutex_t g_start_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_all_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_wait_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_wait_cond = PTHREAD_COND_INITIALIZER;

static atomic_int g_started;
static atomic_int g_stopping;
static atomic_int g_active;
static atomic_int g_dropped;
static int g_configured_workers;
static saq_task *g_all_tasks;
static int64_t g_waker_parks;
static int64_t g_waker_wakes;

static __thread int g_worker_index = -1;
static __thread saq_task *g_current_task = NULL;
static __thread saq_local_entry *g_thread_locals = NULL;
static atomic_uint_fast64_t g_local_key;

static void task_wake(saq_task *task);
static void saq_timer_thread_start(void);
static void saq_timer_thread_shutdown(void);
static void saq_reactor_thread_start(void);
static void saq_reactor_thread_shutdown(void);
static int64_t saq_timer_now_ns(void);
static void saq_timer_cancel_waiters(saq_task *task);

static void deque_init(saq_deque *deque) {
    pthread_mutex_init(&deque->lock, NULL);
    deque->head = 0;
    deque->tail = 0;
}

static int deque_push(saq_deque *deque, saq_task *task) {
    int ok = 0;
    pthread_mutex_lock(&deque->lock);
    if (deque->tail < SAQ_QUEUE_CAPACITY) {
        deque->items[deque->tail++] = task;
        ok = 1;
    }
    pthread_mutex_unlock(&deque->lock);
    if (ok) {
        pthread_mutex_lock(&g_wait_lock);
        pthread_cond_signal(&g_wait_cond);
        pthread_mutex_unlock(&g_wait_lock);
    }
    return ok;
}

static saq_task *deque_pop_tail(saq_deque *deque) {
    saq_task *task = NULL;
    pthread_mutex_lock(&deque->lock);
    if (deque->head < deque->tail) {
        task = deque->items[--deque->tail];
        if (deque->head == deque->tail) {
            deque->head = 0;
            deque->tail = 0;
        }
    }
    pthread_mutex_unlock(&deque->lock);
    return task;
}

static saq_task *deque_steal_head(saq_deque *deque) {
    saq_task *task = NULL;
    pthread_mutex_lock(&deque->lock);
    if (deque->head < deque->tail) {
        task = deque->items[deque->head++];
        if (deque->head == deque->tail) {
            deque->head = 0;
            deque->tail = 0;
        }
    }
    pthread_mutex_unlock(&deque->lock);
    return task;
}

static void task_enqueue(saq_task *task) {
    if (g_worker_index >= 0) {
        if (deque_push(&g_worker_queues[g_worker_index], task)) {
            return;
        }
    }
    if (!deque_push(&g_global_queue, task)) {
        /* The global queue is only a fallback for tasks spawned outside a
         * worker; a full queue is a fatal runtime error. */
        fprintf(stderr, "saqima executor queue overflow\n");
        exit(110);
    }
}

static void task_finish(saq_task *task) {
    if (atomic_exchange(&task->done, 1) == 0) {
        atomic_fetch_sub(&g_active, 1);
        pthread_mutex_lock(&task->lock);
        pthread_cond_broadcast(&task->done_cond);
        pthread_mutex_unlock(&task->lock);
        pthread_mutex_lock(&g_wait_lock);
        pthread_cond_broadcast(&g_wait_cond);
        pthread_mutex_unlock(&g_wait_lock);
    }
}

static void task_wake(saq_task *task) {
    if (!task || atomic_load(&task->done)) {
        return;
    }
    int enqueue = 0;
    pthread_mutex_lock(&task->wait_lock);
    if (task->wait_running) {
        task->wait_parked = 2;
    } else if (task->wait_parked == 1) {
        task->wait_parked = 0;
        enqueue = 1;
    } else if (task->wait_parked == 2) {
        task->wait_parked = 0;
        enqueue = 1;
    }
    pthread_mutex_unlock(&task->wait_lock);
    if (enqueue) {
        task_enqueue(task);
    }
}

// Cancel a scope child and make progress even on a single-worker executor.
// A parked child has no outstanding queue entry, so it is safe to finish it
// directly; a running or queued child is only woken and observed normally.
static void task_cancel_child(saq_task *task) {
    if (!task) {
        return;
    }
    int idle = 0;
    pthread_mutex_lock(&task->wait_lock);
    atomic_store(&task->cancel, 1);
    if (!task->wait_running) {
        // No poll is in flight. Finish the task directly; any queued entry
        // will observe the cancel flag and return without touching state.
        task->wait_parked = 0;
        idle = 1;
    }
    pthread_mutex_unlock(&task->wait_lock);
    if (idle) {
        task_finish(task);
        return;
    }
    task_wake(task);
}

int saq_panic_guard_async_i32(void *task, int (*poll)(void *),
                             int (*result)(void *)) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        while (poll(task) != 1) {
        }
        int value = result(task);
        g_panic_jump = previous;
        return value;
    }
    g_panic_jump = previous;
    fprintf(stderr, "panic: %s\n", g_panic_message ? g_panic_message : "unknown");
    fflush(stderr);
    return 101;
}

int saq_panic_guard_async_void(void *task, int (*poll)(void *)) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        while (poll(task) != 1) {
        }
        g_panic_jump = previous;
        return 0;
    }
    g_panic_jump = previous;
    fprintf(stderr, "panic: %s\n", g_panic_message ? g_panic_message : "unknown");
    fflush(stderr);
    return 101;
}

static int task_poll_guarded(saq_task *task) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        int status = task->poll(task->state);
        g_panic_jump = previous;
        return status;
    }
    g_panic_jump = previous;
    return -1;
}

static void task_run_on_worker(saq_task *task) {
    // Claim the running slot and check cancellation under the same lock that
    // task_cancel_child uses. Without this handshake a cancel could observe
    // !wait_running and finish the task while a worker is about to poll it.
    pthread_mutex_lock(&task->wait_lock);
    if (atomic_load(&task->cancel)) {
        pthread_mutex_unlock(&task->wait_lock);
        task_finish(task);
        return;
    }
    task->wait_running = 1;
    pthread_mutex_unlock(&task->wait_lock);
    saq_task *previous = g_current_task;
    saq_process_scope *previous_scope = g_process_scope;
    g_current_task = task;
    g_process_scope = task->process_scope;
    int status = task_poll_guarded(task);
    g_process_scope = previous_scope;
    g_current_task = previous;
    int enqueue = 0;
    pthread_mutex_lock(&task->wait_lock);
    task->wait_running = 0;
    if (status == 0) {
        if (task->wait_parked == 2) {
            task->wait_parked = 0;
        }
        enqueue = 1;
    } else if (status == 2) {
        if (task->wait_parked == 2) {
            task->wait_parked = 0;
            enqueue = 1;
        }
    }
    pthread_mutex_unlock(&task->wait_lock);
    if (status < 0) {
        fprintf(stderr, "panic: %s\n", g_panic_message ? g_panic_message : "unknown");
        fflush(stderr);
        atomic_store(&g_panicked, 1);
        task_finish(task);
        return;
    }
    if (status == 1 || atomic_load(&task->cancel)) {
        task_finish(task);
        return;
    }
    if (atomic_load(&g_stopping)) {
        task_finish(task);
        return;
    }
    if (enqueue) {
        task_enqueue(task);
        sched_yield();
    }
}

static void *worker_main(void *argument) {
    int index = (int)(intptr_t)argument;
    g_worker_index = index;
    saq_deque *local = &g_worker_queues[index];
    for (;;) {
        saq_task *task = deque_pop_tail(local);
        if (!task) {
            for (int offset = 1; offset < g_worker_count && !task; offset++) {
                int other = (index + offset) % g_worker_count;
                task = deque_steal_head(&g_worker_queues[other]);
            }
        }
        if (!task) {
            task = deque_steal_head(&g_global_queue);
        }
        if (!task) {
            if (atomic_load(&g_stopping)) {
                break;
            }
            struct timespec deadline;
            clock_gettime(CLOCK_REALTIME, &deadline);
            deadline.tv_nsec += 1000000; /* 1 ms */
            if (deadline.tv_nsec >= 1000000000) {
                deadline.tv_nsec -= 1000000000;
                deadline.tv_sec += 1;
            }
            pthread_mutex_lock(&g_wait_lock);
            pthread_cond_timedwait(&g_wait_cond, &g_wait_lock, &deadline);
            pthread_mutex_unlock(&g_wait_lock);
            continue;
        }
        task_run_on_worker(task);
    }
    return NULL;
}

static void ensure_started(void) {
    pthread_mutex_lock(&g_start_lock);
    if (atomic_load(&g_started) || atomic_load(&g_stopping)) {
        pthread_mutex_unlock(&g_start_lock);
        return;
    }
    deque_init(&g_global_queue);
    for (int i = 0; i < SAQ_MAX_WORKERS; i++) {
        deque_init(&g_worker_queues[i]);
    }
    long hw = sysconf(_SC_NPROCESSORS_ONLN);
    if (hw < 2) {
        hw = 2;
    }
    if (hw > 8) {
        hw = 8;
    }
    if (g_configured_workers > 0) {
        hw = g_configured_workers;
    } else {
        const char *override = getenv("SAQ_WORKERS");
        if (override && atoi(override) > 0) {
            hw = atoi(override);
            if (hw < 1) {
                hw = 1;
            }
            if (hw > SAQ_MAX_WORKERS) {
                hw = SAQ_MAX_WORKERS;
            }
        }
    }
    g_worker_count = (int)hw;
    saq_timer_thread_start();
    saq_reactor_thread_start();
    for (int i = 0; i < g_worker_count; i++) {
        int rc = pthread_create(&g_worker_threads[i], NULL, worker_main,
                                (void *)(intptr_t)i);
        if (rc != 0) {
            fprintf(stderr, "saqima executor could not start worker\n");
            exit(108);
        }
    }
    atomic_store(&g_started, 1);
    pthread_mutex_unlock(&g_start_lock);
}

static void task_unlink(saq_task *task) {
    pthread_mutex_lock(&g_all_lock);
    saq_task **cursor = &g_all_tasks;
    while (*cursor) {
        if (*cursor == task) {
            *cursor = task->all_next;
            break;
        }
        cursor = &(*cursor)->all_next;
    }
    pthread_mutex_unlock(&g_all_lock);
}

void *saq_task_spawn(void *state, void *poll, void *result, void *destroy) {
    ensure_started();
    if (atomic_load(&g_stopping)) {
        fprintf(stderr, "saqima executor is shut down\n");
        exit(108);
    }
    saq_task *task = calloc(1, sizeof(saq_task));
    if (!task) {
        exit(106);
    }
    task->state = state;
    task->poll = (int (*)(void *))poll;
    task->result = (void *(*)(void *))result;
    task->destroy = (void (*)(void *))destroy;
    pthread_mutex_init(&task->lock, NULL);
    pthread_cond_init(&task->done_cond, NULL);
    pthread_mutex_init(&task->wait_lock, NULL);
    atomic_init(&task->cancel, 0);
    atomic_init(&task->done, 0);
    atomic_init(&task->destroyed, 0);
    atomic_init(&task->refs, 1);
    task->process_scope = g_process_scope;
    if (task->process_scope) {
        saq_process_scope_retain(task->process_scope);
    }
    pthread_mutex_lock(&g_all_lock);
    task->all_next = g_all_tasks;
    g_all_tasks = task;
    pthread_mutex_unlock(&g_all_lock);
    atomic_fetch_add(&g_active, 1);
    task_enqueue(task);
    return task;
}

void *saq_task_join(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (!task) {
        return NULL;
    }
    pthread_mutex_lock(&task->lock);
    while (!atomic_load(&task->done)) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
    return task->state;
}

void *saq_task_result_fn(void *handle) {
    saq_task *task = (saq_task *)handle;
    return task ? (void *)task->result : NULL;
}

int32_t saq_task_is_done(void *handle) {
    saq_task *task = (saq_task *)handle;
    return task ? (int32_t)atomic_load(&task->done) : 1;
}

int64_t saq_task_try_result_i32(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (!task || !atomic_load(&task->done)) {
        return -1;
    }
    void *value = task->result ? task->result(task->state) : NULL;
    return (int64_t)(uint32_t)(uintptr_t)value;
}

static void task_wait_done(saq_task *task) {
    pthread_mutex_lock(&task->lock);
    while (!atomic_load(&task->done)) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
}

static void task_release(saq_task *task);
static void task_cancel_scopes(saq_task *task);
static void task_discard_scopes(saq_task *task);

static void task_release(saq_task *task) {
    if (atomic_fetch_sub(&task->refs, 1) != 1) {
        return;
    }
    task_discard_scopes(task);
    if (task->process_scope) {
        saq_process_scope_release(task->process_scope);
        task->process_scope = NULL;
    }
    if (atomic_exchange(&task->destroyed, 1) == 0) {
        if (task->destroy) {
            task->destroy(task->state);
        }
        atomic_fetch_add(&g_dropped, 1);
    }
    task_unlink(task);
    pthread_mutex_destroy(&task->wait_lock);
    pthread_mutex_destroy(&task->lock);
    pthread_cond_destroy(&task->done_cond);
    saq_local_entry *entry = task->locals;
    while (entry) {
        saq_local_entry *next = entry->next;
        free(entry);
        entry = next;
    }
    free(task);
}

void saq_task_retain(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (task) {
        atomic_fetch_add(&task->refs, 1);
    }
}

uint64_t saq_waker_current_handle(void) {
    saq_task *task = g_current_task;
    if (!task) {
        return 0;
    }
    saq_task_retain(task);
    return (uint64_t)(uintptr_t)task;
}

uint64_t saq_waker_retain_handle(uint64_t handle) {
    saq_task *task = (saq_task *)(uintptr_t)handle;
    if (!task) {
        return 0;
    }
    saq_task_retain(task);
    return handle;
}

void saq_waker_wake_handle(uint64_t handle) {
    saq_task *task = (saq_task *)(uintptr_t)handle;
    if (!task) {
        return;
    }
    __atomic_fetch_add(&g_waker_wakes, 1, __ATOMIC_RELAXED);
    task_wake(task);
}

void saq_waker_release_handle(uint64_t handle) {
    saq_task *task = (saq_task *)(uintptr_t)handle;
    if (task) {
        task_release(task);
    }
}

uint64_t saq_task_local_new_key(void) {
    return (uint64_t)(atomic_fetch_add(&g_local_key, 1) + 1);
}

static saq_local_entry **saq_task_local_root(void) {
    return g_current_task ? &g_current_task->locals : &g_thread_locals;
}

static saq_local_entry *saq_task_local_find(saq_local_entry *head, uint64_t key) {
    for (saq_local_entry *entry = head; entry; entry = entry->next) {
        if (entry->key == key) {
            return entry;
        }
    }
    return NULL;
}

int32_t saq_task_local_set_u64(uint64_t key, uint64_t value) {
    saq_local_entry **root = saq_task_local_root();
    saq_local_entry *entry = saq_task_local_find(*root, key);
    if (!entry) {
        entry = calloc(1, sizeof(*entry));
        if (!entry) {
            return 0;
        }
        entry->key = key;
        entry->next = *root;
        *root = entry;
    }
    entry->value = value;
    entry->used = 1;
    return 1;
}

uint64_t saq_task_local_get_u64(uint64_t key, uint64_t fallback, int32_t *found) {
    saq_local_entry *entry = saq_task_local_find(*saq_task_local_root(), key);
    if (entry && entry->used) {
        if (found) {
            *found = 1;
        }
        return entry->value;
    }
    if (found) {
        *found = 0;
    }
    return fallback;
}

void saq_task_local_remove_u64(uint64_t key) {
    saq_local_entry *entry = saq_task_local_find(*saq_task_local_root(), key);
    if (entry) {
        entry->used = 0;
        entry->value = 0;
    }
}

int32_t saq_task_local_set_string(uint64_t key, const char **value_ref) {
    const char *value = value_ref ? *value_ref : NULL;
    return saq_task_local_set_u64(key, (uint64_t)(uintptr_t)value);
}

int32_t saq_task_local_get_string(uint64_t key, const char **out, int32_t *found) {
    int32_t present = 0;
    uint64_t value = saq_task_local_get_u64(key, 0, &present);
    if (found) {
        *found = present;
    }
    if (present && out) {
        *out = (const char *)(uintptr_t)value;
    }
    return present;
}

#define SAQ_MAX_BLOCKING_WORKERS 64

typedef struct saq_blocking_job {
    void *closure;
    void *result;
    void (*run)(void *, void *);
    atomic_int done;
    saq_task *waiter;
    struct saq_blocking_job *next;
} saq_blocking_job;

static pthread_mutex_t g_blocking_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_blocking_cond = PTHREAD_COND_INITIALIZER;
static pthread_t g_blocking_threads[SAQ_MAX_BLOCKING_WORKERS];
static saq_blocking_job *g_blocking_head;
static saq_blocking_job *g_blocking_tail;
static int g_blocking_workers;
static int g_blocking_configured;
static int g_blocking_started;

uint64_t saq_current_thread_id(void) {
    return (uint64_t)(uintptr_t)pthread_self();
}

int32_t saq_blocking_configure_workers(int32_t workers) {
    if (workers < 1) {
        return 0;
    }
    pthread_mutex_lock(&g_blocking_lock);
    if (g_blocking_started) {
        pthread_mutex_unlock(&g_blocking_lock);
        return 0;
    }
    if (workers > SAQ_MAX_BLOCKING_WORKERS) {
        workers = SAQ_MAX_BLOCKING_WORKERS;
    }
    g_blocking_configured = workers;
    pthread_mutex_unlock(&g_blocking_lock);
    return 1;
}

int32_t saq_blocking_workers(void) {
    int workers = g_blocking_configured;
    if (workers > 0) {
        return workers;
    }
    const char *override = getenv("SAQ_BLOCKING_WORKERS");
    if (override && atoi(override) > 0) {
        workers = atoi(override);
    } else {
        workers = 4;
    }
    if (workers < 1) {
        workers = 1;
    }
    if (workers > SAQ_MAX_BLOCKING_WORKERS) {
        workers = SAQ_MAX_BLOCKING_WORKERS;
    }
    return workers;
}

static void *saq_blocking_worker_main(void *argument) {
    (void)argument;
    for (;;) {
        pthread_mutex_lock(&g_blocking_lock);
        while (!g_blocking_head) {
            pthread_cond_wait(&g_blocking_cond, &g_blocking_lock);
        }
        saq_blocking_job *job = g_blocking_head;
        g_blocking_head = job->next;
        if (!g_blocking_head) {
            g_blocking_tail = NULL;
        }
        pthread_mutex_unlock(&g_blocking_lock);
        job->run(job->closure, job->result);
        saq_task *waiter = NULL;
        pthread_mutex_lock(&g_blocking_lock);
        waiter = job->waiter;
        job->waiter = NULL;
        // Publish completion while still holding the job lock. After this
        // store the consumer may free the job, so the worker must not touch it
        // again; it only uses the local waiter reference.
        atomic_store(&job->done, 1);
        pthread_mutex_unlock(&g_blocking_lock);
        if (waiter) {
            task_wake(waiter);
            task_release(waiter);
        }
    }
    return NULL;
}

static void saq_blocking_ensure_started(void) {
    pthread_mutex_lock(&g_blocking_lock);
    if (g_blocking_started) {
        pthread_mutex_unlock(&g_blocking_lock);
        return;
    }
    g_blocking_workers = saq_blocking_workers();
    g_blocking_started = 1;
    for (int index = 0; index < g_blocking_workers; index++) {
        if (pthread_create(&g_blocking_threads[index], NULL,
                           saq_blocking_worker_main, NULL) != 0) {
            fprintf(stderr, "saqima blocking pool could not start worker\n");
            exit(111);
        }
    }
    pthread_mutex_unlock(&g_blocking_lock);
}

void *saq_blocking_submit(void *closure, void *result, void *run) {
    saq_blocking_ensure_started();
    saq_blocking_job *job = calloc(1, sizeof(*job));
    if (!job) {
        abort();
    }
    job->closure = closure;
    job->result = result;
    job->run = (void (*)(void *, void *))run;
    atomic_init(&job->done, 0);
    pthread_mutex_lock(&g_blocking_lock);
    if (g_blocking_tail) {
        g_blocking_tail->next = job;
    } else {
        g_blocking_head = job;
    }
    g_blocking_tail = job;
    pthread_cond_signal(&g_blocking_cond);
    pthread_mutex_unlock(&g_blocking_lock);
    return job;
}

int32_t saq_blocking_is_done(void *handle) {
    saq_blocking_job *job = (saq_blocking_job *)handle;
    return job ? (int32_t)atomic_load(&job->done) : 1;
}

void saq_blocking_set_waiter(void *handle) {
    saq_blocking_job *job = (saq_blocking_job *)handle;
    if (!job || !g_current_task) {
        return;
    }
    pthread_mutex_lock(&g_blocking_lock);
    if (!atomic_load(&job->done) && !job->waiter) {
        job->waiter = g_current_task;
        saq_task_retain(job->waiter);
    }
    pthread_mutex_unlock(&g_blocking_lock);
}

void *saq_blocking_take_result(void *handle) {
    saq_blocking_job *job = (saq_blocking_job *)handle;
    if (!job || !atomic_load(&job->done)) {
        return NULL;
    }
    pthread_mutex_lock(&g_blocking_lock);
    saq_task *waiter = job->waiter;
    job->waiter = NULL;
    pthread_mutex_unlock(&g_blocking_lock);
    if (waiter) {
        task_release(waiter);
    }
    void *result = job->result;
    free(job->closure);
    free(job);
    return result;
}

void saq_blocking_result_free(void *result) {
    free(result);
}

int32_t saq_task_park(void) {
    saq_task *task = g_current_task;
    if (!task) {
        sched_yield();
        return 0;
    }
    pthread_mutex_lock(&task->wait_lock);
    if (task->wait_parked == 2) {
        task->wait_parked = 0;
        pthread_mutex_unlock(&task->wait_lock);
        return 0;
    }
    task->wait_parked = 1;
    pthread_mutex_unlock(&task->wait_lock);
    __atomic_fetch_add(&g_waker_parks, 1, __ATOMIC_RELAXED);
    return 1;
}

int64_t saq_waker_park_count(void) {
    return __atomic_load_n(&g_waker_parks, __ATOMIC_RELAXED);
}

int64_t saq_waker_wake_count(void) {
    return __atomic_load_n(&g_waker_wakes, __ATOMIC_RELAXED);
}

void saq_task_destroy(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (!task) {
        return;
    }
    atomic_store(&task->cancel, 1);
    task_cancel_scopes(task);
    int wake = 0;
    pthread_mutex_lock(&task->wait_lock);
    if (!task->wait_running && task->wait_parked == 1) {
        task->wait_parked = 0;
        wake = 1;
    }
    pthread_mutex_unlock(&task->wait_lock);
    if (wake) {
        task_enqueue(task);
    }
    task_wait_done(task);
    saq_timer_cancel_waiters(task);
    // Destroy the state eagerly once the task is done. State destruction may
    // drop wakers that still hold references to this task; those keep only the
    // task control block alive, while the state (and its future locals) is
    // released exactly once. Waking an already-destroyed task is a no-op.
    if (atomic_exchange(&task->destroyed, 1) == 0) {
        if (task->destroy) {
            task->destroy(task->state);
        }
        atomic_fetch_add(&g_dropped, 1);
    }
    task_release(task);
}

typedef struct saq_scope_entry {
    saq_task *task;
    struct saq_scope_entry *next;
} saq_scope_entry;

struct saq_scope {
    saq_scope_entry *head;
    saq_scope *task_next;
    saq_task *owner;
};

static void task_scope_link(saq_scope *scope) {
    scope->owner = g_current_task;
    if (!scope->owner) {
        return;
    }
    pthread_mutex_lock(&scope->owner->lock);
    scope->task_next = scope->owner->scopes;
    scope->owner->scopes = scope;
    pthread_mutex_unlock(&scope->owner->lock);
}

static void task_scope_unlink(saq_scope *scope) {
    if (!scope->owner) {
        return;
    }
    saq_task *owner = scope->owner;
    pthread_mutex_lock(&owner->lock);
    saq_scope **cursor = &owner->scopes;
    while (*cursor) {
        if (*cursor == scope) {
            *cursor = scope->task_next;
            break;
        }
        cursor = &(*cursor)->task_next;
    }
    pthread_mutex_unlock(&owner->lock);
    scope->owner = NULL;
    scope->task_next = NULL;
}

static void task_cancel_scopes(saq_task *task) {
    if (!task) {
        return;
    }
    pthread_mutex_lock(&task->lock);
    for (saq_scope *scope = task->scopes; scope; scope = scope->task_next) {
        for (saq_scope_entry *entry = scope->head; entry; entry = entry->next) {
            task_cancel_child(entry->task);
        }
    }
    pthread_mutex_unlock(&task->lock);
}

static void task_discard_scopes(saq_task *task) {
    if (!task) {
        return;
    }
    pthread_mutex_lock(&task->lock);
    saq_scope *scope = task->scopes;
    task->scopes = NULL;
    pthread_mutex_unlock(&task->lock);
    while (scope) {
        saq_scope *next_scope = scope->task_next;
        saq_scope_entry *entry = scope->head;
        while (entry) {
            saq_scope_entry *next = entry->next;
            task_cancel_child(entry->task);
            task_wait_done(entry->task);
            task_release(entry->task);
            free(entry);
            entry = next;
        }
        free(scope);
        scope = next_scope;
    }
}

void *saq_scope_begin(void) {
    saq_scope *scope = calloc(1, sizeof(saq_scope));
    if (!scope) {
        exit(106);
    }
    task_scope_link(scope);
    return scope;
}

void saq_scope_add(void *handle, void *task_handle) {
    saq_scope *scope = (saq_scope *)handle;
    saq_task *task = (saq_task *)task_handle;
    if (!scope || !task) {
        return;
    }
    saq_scope_entry *entry = calloc(1, sizeof(saq_scope_entry));
    if (!entry) {
        exit(106);
    }
    atomic_fetch_add(&task->refs, 1);
    entry->task = task;
    entry->next = scope->head;
    scope->head = entry;
}

void saq_scope_cancel(void *handle) {
    saq_scope *scope = (saq_scope *)handle;
    if (!scope) {
        return;
    }
    for (saq_scope_entry *entry = scope->head; entry; entry = entry->next) {
        task_cancel_child(entry->task);
    }
}

static void task_wait_done_with_parent(saq_task *task, saq_task *parent) {
    pthread_mutex_lock(&task->lock);
    while (!atomic_load(&task->done)) {
        if (parent && atomic_load(&parent->cancel)) {
            // The parent may be cancelled after it entered scope teardown but
            // before the child is parked. Cancel and, when possible, finish
            // the child; a single-worker executor has no other thread that
            // could poll a parked child.
            pthread_mutex_unlock(&task->lock);
            task_cancel_child(task);
            pthread_mutex_lock(&task->lock);
            continue;
        }
        struct timespec deadline;
        clock_gettime(CLOCK_REALTIME, &deadline);
        deadline.tv_nsec += 1000000; /* 1 ms */
        if (deadline.tv_nsec >= 1000000000) {
            deadline.tv_nsec -= 1000000000;
            deadline.tv_sec += 1;
        }
        pthread_cond_timedwait(&task->done_cond, &task->lock, &deadline);
    }
    pthread_mutex_unlock(&task->lock);
}

void saq_scope_end(void *handle) {
    saq_scope *scope = (saq_scope *)handle;
    if (!scope) {
        return;
    }
    task_scope_unlink(scope);
    saq_task *parent = g_current_task;
    if (parent && atomic_load(&parent->cancel)) {
        saq_scope_cancel(scope);
    }
    saq_scope_entry *entry = scope->head;
    while (entry) {
        saq_scope_entry *next = entry->next;
        if (parent && atomic_load(&parent->cancel)) {
            task_cancel_child(entry->task);
        }
        task_wait_done_with_parent(entry->task, parent);
        task_release(entry->task);
        free(entry);
        entry = next;
    }
    scope->head = NULL;
    free(scope);
}

int32_t saq_executor_configure_workers(int32_t workers) {
    if (workers < 1) {
        return 0;
    }
    pthread_mutex_lock(&g_start_lock);
    if (atomic_load(&g_started)) {
        pthread_mutex_unlock(&g_start_lock);
        return 0;
    }
    if (workers > SAQ_MAX_WORKERS) {
        workers = SAQ_MAX_WORKERS;
    }
    g_configured_workers = workers;
    pthread_mutex_unlock(&g_start_lock);
    return 1;
}

int32_t saq_executor_workers(void) {
    ensure_started();
    return atomic_load(&g_started) ? g_worker_count : 0;
}

int32_t saq_executor_pending(void) { return atomic_load(&g_active); }

int32_t saq_executor_dropped(void) { return atomic_load(&g_dropped); }

int32_t saq_executor_shutdown(void) {
    if (g_worker_index >= 0) {
        fprintf(stderr, "saqima executor shutdown called from a worker task\n");
        exit(109);
    }
    pthread_mutex_lock(&g_start_lock);
    if (!atomic_load(&g_started)) {
        pthread_mutex_unlock(&g_start_lock);
        return 0;
    }
    int expected = 0;
    if (!atomic_compare_exchange_strong(&g_stopping, &expected, 1)) {
        pthread_mutex_unlock(&g_start_lock);
        return 0;
    }
    pthread_mutex_lock(&g_all_lock);
    for (saq_task *task = g_all_tasks; task; task = task->all_next) {
        atomic_store(&task->cancel, 1);
    }
    pthread_mutex_unlock(&g_all_lock);
    saq_timer_thread_shutdown();
    saq_reactor_thread_shutdown();
    pthread_mutex_lock(&g_all_lock);
    for (saq_task *task = g_all_tasks; task; task = task->all_next) {
        task_wake(task);
    }
    pthread_mutex_unlock(&g_all_lock);
    pthread_mutex_lock(&g_wait_lock);
    pthread_cond_broadcast(&g_wait_cond);
    pthread_mutex_unlock(&g_wait_lock);

    for (int i = 0; i < g_worker_count; i++) {
        pthread_join(g_worker_threads[i], NULL);
    }
    g_worker_count = 0;
    atomic_store(&g_started, 0);

    int dropped = 0;
    pthread_mutex_lock(&g_all_lock);
    size_t count = 0;
    for (saq_task *task = g_all_tasks; task; task = task->all_next) {
        count += 1;
    }
    saq_task **tasks = count == 0 ? NULL : malloc(count * sizeof(*tasks));
    if (count != 0 && !tasks) {
        abort();
    }
    size_t index = 0;
    for (saq_task *task = g_all_tasks; task; task = task->all_next) {
        saq_task_retain(task);
        tasks[index++] = task;
    }
    pthread_mutex_unlock(&g_all_lock);
    for (size_t i = 0; i < count; i++) {
        saq_task *task = tasks[i];
        if (!atomic_load(&task->done)) {
            task_finish(task);
        }
        if (atomic_exchange(&task->destroyed, 1) == 0) {
            if (task->destroy) {
                // State destruction may drop wakers that release task refs.
                // Do not hold g_all_lock here: task_release takes it again.
                task->destroy(task->state);
            }
            atomic_fetch_add(&g_dropped, 1);
            dropped += 1;
        }
    }
    for (size_t i = 0; i < count; i++) {
        task_release(tasks[i]);
    }
    free(tasks);
    pthread_mutex_unlock(&g_start_lock);
    return dropped;
}

/* ------------------------------------------------------------------------- */
/* mpsc_i32: runtime-backed, unbounded, polled by the Saqima wrapper.        */
/* ------------------------------------------------------------------------- */

typedef struct saq_mpsc_i32_node {
    int32_t value;
    struct saq_mpsc_i32_node *next;
} saq_mpsc_i32_node;

typedef struct {
    pthread_mutex_t lock;
    saq_mpsc_i32_node *head;
    saq_mpsc_i32_node *tail;
    int closed;
    int wake_read;
    int wake_write;
} saq_mpsc_i32;

static void saq_mpsc_i32_signal(saq_mpsc_i32 *channel) {
    if (channel && channel->wake_write >= 0) {
        char byte = 1;
        ssize_t ignored = write(channel->wake_write, &byte, 1);
        (void)ignored;
    }
}

uint64_t saq_mpsc_i32_new(void) {
    saq_mpsc_i32 *channel = calloc(1, sizeof(*channel));
    if (!channel) {
        abort();
    }
    pthread_mutex_init(&channel->lock, NULL);
    channel->wake_read = -1;
    channel->wake_write = -1;
    int fds[2];
    if (pipe(fds) == 0) {
        fcntl(fds[0], F_SETFL, fcntl(fds[0], F_GETFL, 0) | O_NONBLOCK);
        fcntl(fds[1], F_SETFL, fcntl(fds[1], F_GETFL, 0) | O_NONBLOCK);
        channel->wake_read = fds[0];
        channel->wake_write = fds[1];
    }
    return (uint64_t)(uintptr_t)channel;
}

int32_t saq_mpsc_i32_send(uint64_t handle, int32_t value) {
    saq_mpsc_i32 *channel = (saq_mpsc_i32 *)(uintptr_t)handle;
    if (!channel) {
        return -1;
    }
    saq_mpsc_i32_node *node = malloc(sizeof(*node));
    if (!node) {
        abort();
    }
    node->value = value;
    node->next = NULL;
    pthread_mutex_lock(&channel->lock);
    if (channel->closed) {
        pthread_mutex_unlock(&channel->lock);
        free(node);
        return 1;
    }
    if (channel->tail) {
        channel->tail->next = node;
    } else {
        channel->head = node;
    }
    channel->tail = node;
    pthread_mutex_unlock(&channel->lock);
    saq_mpsc_i32_signal(channel);
    return 0;
}

int64_t saq_mpsc_i32_try_recv(uint64_t handle) {
    saq_mpsc_i32 *channel = (saq_mpsc_i32 *)(uintptr_t)handle;
    if (!channel) {
        return -2;
    }
    pthread_mutex_lock(&channel->lock);
    saq_mpsc_i32_node *node = channel->head;
    if (!node) {
        int closed = channel->closed;
        pthread_mutex_unlock(&channel->lock);
        return closed ? -2 : -1;
    }
    channel->head = node->next;
    if (!channel->head) {
        channel->tail = NULL;
    }
    pthread_mutex_unlock(&channel->lock);
    int32_t value = node->value;
    free(node);
    return (int64_t)(uint32_t)value;
}

void saq_mpsc_i32_close(uint64_t handle) {
    saq_mpsc_i32 *channel = (saq_mpsc_i32 *)(uintptr_t)handle;
    if (!channel) {
        return;
    }
    pthread_mutex_lock(&channel->lock);
    channel->closed = 1;
    pthread_mutex_unlock(&channel->lock);
    saq_mpsc_i32_signal(channel);
}

void saq_mpsc_i32_free(uint64_t handle) {
    saq_mpsc_i32 *channel = (saq_mpsc_i32 *)(uintptr_t)handle;
    if (!channel) {
        return;
    }
    pthread_mutex_lock(&channel->lock);
    saq_mpsc_i32_node *node = channel->head;
    channel->head = NULL;
    channel->tail = NULL;
    channel->closed = 1;
    pthread_mutex_unlock(&channel->lock);
    while (node) {
        saq_mpsc_i32_node *next = node->next;
        free(node);
        node = next;
    }
    pthread_mutex_destroy(&channel->lock);
    if (channel->wake_read >= 0) {
        close(channel->wake_read);
    }
    if (channel->wake_write >= 0) {
        close(channel->wake_write);
    }
    free(channel);
}

/* ------------------------------------------------------------------------- */
/* poll(2) reactor: parks tasks on socket readability/writability and mpsc   */
/* wake pipes until the fd is ready or the per-wait deadline expires.         */
/* ------------------------------------------------------------------------- */

typedef struct saq_io_wait {
    int fd;
    short events;
    int kind;
    int64_t deadline_ns;
    saq_task *task;
    struct saq_io_wait *next;
} saq_io_wait;

static saq_io_wait *g_io_waits;
static pthread_mutex_t g_io_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_t g_io_thread;
static int g_io_thread_started;
static atomic_int g_io_thread_stop;
static int g_io_wake_read = -1;
static int g_io_wake_write = -1;
static int64_t g_io_parks;
static int64_t g_io_wakes;

static void saq_io_wake_signal(void) {
    if (g_io_wake_write >= 0) {
        char byte = 1;
        ssize_t ignored = write(g_io_wake_write, &byte, 1);
        (void)ignored;
    }
}

static void saq_io_drain(int fd) {
    char buffer[128];
    while (read(fd, buffer, sizeof(buffer)) > 0) {
    }
}

static int32_t saq_reactor_register(int fd, short events, int kind, int64_t timeout_ns) {
    if (fd < 0) {
        return 0;
    }
    saq_task *task = g_current_task;
    if (!task) {
        if (timeout_ns == 0) {
            return 0;
        }
        int millis = timeout_ns < 0 ? -1 : (int)((timeout_ns + 999999) / 1000000);
        struct pollfd poll_fd;
        poll_fd.fd = fd;
        poll_fd.events = events;
        poll_fd.revents = 0;
        poll(&poll_fd, 1, millis);
        return 0;
    }
    if (timeout_ns == 0) {
        return 0;
    }
    saq_io_wait *wait = (saq_io_wait *)calloc(1, sizeof(*wait));
    if (!wait) {
        abort();
    }
    wait->fd = fd;
    wait->events = events;
    wait->kind = kind;
    wait->deadline_ns = timeout_ns < 0 ? 0 : saq_timer_now_ns() + timeout_ns;
    wait->task = task;
    saq_task_retain(task);
    pthread_mutex_lock(&task->wait_lock);
    task->wait_parked = 1;
    pthread_mutex_unlock(&task->wait_lock);
    pthread_mutex_lock(&g_io_lock);
    wait->next = g_io_waits;
    g_io_waits = wait;
    g_io_parks += 1;
    pthread_mutex_unlock(&g_io_lock);
    saq_io_wake_signal();
    return 1;
}

static void *saq_reactor_thread_main(void *argument) {
    (void)argument;
    for (;;) {
        pthread_mutex_lock(&g_io_lock);
        if (atomic_load(&g_io_thread_stop)) {
            saq_io_wait *waits = g_io_waits;
            g_io_waits = NULL;
            pthread_mutex_unlock(&g_io_lock);
            while (waits) {
                saq_io_wait *next = waits->next;
                task_wake(waits->task);
                task_release(waits->task);
                free(waits);
                waits = next;
            }
            break;
        }
        size_t count = 0;
        int64_t earliest = 0;
        for (saq_io_wait *wait = g_io_waits; wait; wait = wait->next) {
            count += 1;
            if (wait->deadline_ns != 0 &&
                (earliest == 0 || wait->deadline_ns < earliest)) {
                earliest = wait->deadline_ns;
            }
        }
        struct pollfd *poll_fds = (struct pollfd *)calloc(count + 1, sizeof(*poll_fds));
        saq_io_wait **waits = (saq_io_wait **)calloc(count ? count : 1, sizeof(*waits));
        if (!poll_fds || !waits) {
            pthread_mutex_unlock(&g_io_lock);
            free(poll_fds);
            free(waits);
            abort();
        }
        poll_fds[0].fd = g_io_wake_read;
        poll_fds[0].events = POLLIN;
        size_t index = 0;
        for (saq_io_wait *wait = g_io_waits; wait; wait = wait->next) {
            waits[index] = wait;
            poll_fds[index + 1].fd = wait->fd;
            poll_fds[index + 1].events = wait->events;
            index += 1;
        }
        int timeout_ms = -1;
        if (earliest != 0) {
            int64_t remaining = earliest - saq_timer_now_ns();
            if (remaining < 0) {
                remaining = 0;
            }
            timeout_ms = (int)((remaining + 999999) / 1000000);
        }
        pthread_mutex_unlock(&g_io_lock);
        int ready = poll(poll_fds, count + 1, timeout_ms);
        if (ready > 0 && (poll_fds[0].revents & POLLIN)) {
            saq_io_drain(g_io_wake_read);
        }
        int64_t now = saq_timer_now_ns();
        for (size_t i = 0; i < count; i++) {
            saq_io_wait *wait = waits[i];
            short revents = poll_fds[i + 1].revents;
            int fire = (revents & (wait->events | POLLERR | POLLHUP | POLLNVAL)) != 0 ||
                       (wait->deadline_ns != 0 && now >= wait->deadline_ns);
            if (!fire) {
                continue;
            }
            int removed = 0;
            pthread_mutex_lock(&g_io_lock);
            saq_io_wait **cursor = &g_io_waits;
            while (*cursor) {
                if (*cursor == wait) {
                    *cursor = wait->next;
                    removed = 1;
                    break;
                }
                cursor = &(*cursor)->next;
            }
            pthread_mutex_unlock(&g_io_lock);
            if (!removed) {
                continue;
            }
            if (wait->kind == 5) {
                saq_io_drain(wait->fd);
            }
            pthread_mutex_lock(&g_io_lock);
            g_io_wakes += 1;
            pthread_mutex_unlock(&g_io_lock);
            task_wake(wait->task);
            task_release(wait->task);
            free(wait);
        }
        free(poll_fds);
        free(waits);
    }
    return NULL;
}

static void saq_reactor_thread_start(void) {
    if (g_io_thread_started) {
        return;
    }
    int fds[2];
    if (pipe(fds) != 0) {
        return;
    }
    fcntl(fds[0], F_SETFL, fcntl(fds[0], F_GETFL, 0) | O_NONBLOCK);
    fcntl(fds[1], F_SETFL, fcntl(fds[1], F_GETFL, 0) | O_NONBLOCK);
    g_io_wake_read = fds[0];
    g_io_wake_write = fds[1];
    atomic_store(&g_io_thread_stop, 0);
    if (pthread_create(&g_io_thread, NULL, saq_reactor_thread_main, NULL) == 0) {
        g_io_thread_started = 1;
    }
}

static void saq_reactor_thread_shutdown(void) {
    if (!g_io_thread_started) {
        return;
    }
    atomic_store(&g_io_thread_stop, 1);
    saq_io_wake_signal();
    pthread_join(g_io_thread, NULL);
    g_io_thread_started = 0;
    if (g_io_wake_read >= 0) {
        close(g_io_wake_read);
        g_io_wake_read = -1;
    }
    if (g_io_wake_write >= 0) {
        close(g_io_wake_write);
        g_io_wake_write = -1;
    }
}

int64_t saq_io_park_count(void) {
    pthread_mutex_lock(&g_io_lock);
    int64_t count = g_io_parks;
    pthread_mutex_unlock(&g_io_lock);
    return count;
}

int64_t saq_io_wake_count(void) {
    pthread_mutex_lock(&g_io_lock);
    int64_t count = g_io_wakes;
    pthread_mutex_unlock(&g_io_lock);
    return count;
}

/* ------------------------------------------------------------------------- */
/* mutex_i32: opaque pthread mutex + i32 payload for the Saqima wrapper.     */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    int32_t value;
} saq_mutex_i32;

uint64_t saq_mutex_i32_new(int32_t value) {
    saq_mutex_i32 *mutex = calloc(1, sizeof(*mutex));
    if (!mutex) {
        abort();
    }
    pthread_mutex_init(&mutex->lock, NULL);
    mutex->value = value;
    return (uint64_t)(uintptr_t)mutex;
}

int32_t saq_mutex_i32_try_lock(uint64_t handle) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    if (!mutex) {
        return 0;
    }
    return pthread_mutex_trylock(&mutex->lock) == 0 ? 1 : 0;
}

int32_t saq_mutex_i32_lock(uint64_t handle) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    if (!mutex) {
        return 0;
    }
    return pthread_mutex_lock(&mutex->lock) == 0 ? 1 : 0;
}

void saq_mutex_i32_unlock(uint64_t handle) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    if (mutex) {
        pthread_mutex_unlock(&mutex->lock);
    }
}

int32_t saq_mutex_i32_get(uint64_t handle) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    return mutex ? mutex->value : 0;
}

void saq_mutex_i32_set(uint64_t handle, int32_t value) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    if (mutex) {
        mutex->value = value;
    }
}

void saq_mutex_i32_free(uint64_t handle) {
    saq_mutex_i32 *mutex = (saq_mutex_i32 *)(uintptr_t)handle;
    if (!mutex) {
        return;
    }
    pthread_mutex_destroy(&mutex->lock);
    free(mutex);
}

/* ------------------------------------------------------------------------- */
/* rwlock_i32: opaque pthread rwlock + i32 payload for the Saqima wrapper.   */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_rwlock_t lock;
    int32_t value;
} saq_rwlock_i32;

uint64_t saq_rwlock_i32_new(int32_t value) {
    saq_rwlock_i32 *rwlock = calloc(1, sizeof(*rwlock));
    if (!rwlock) {
        abort();
    }
    pthread_rwlock_init(&rwlock->lock, NULL);
    rwlock->value = value;
    return (uint64_t)(uintptr_t)rwlock;
}

int32_t saq_rwlock_i32_try_read_lock(uint64_t handle) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    if (!rwlock) {
        return 0;
    }
    return pthread_rwlock_tryrdlock(&rwlock->lock) == 0 ? 1 : 0;
}

int32_t saq_rwlock_i32_try_write_lock(uint64_t handle) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    if (!rwlock) {
        return 0;
    }
    return pthread_rwlock_trywrlock(&rwlock->lock) == 0 ? 1 : 0;
}

void saq_rwlock_i32_unlock(uint64_t handle) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    if (rwlock) {
        pthread_rwlock_unlock(&rwlock->lock);
    }
}

int32_t saq_rwlock_i32_get(uint64_t handle) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    return rwlock ? rwlock->value : 0;
}

void saq_rwlock_i32_set(uint64_t handle, int32_t value) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    if (rwlock) {
        rwlock->value = value;
    }
}

void saq_rwlock_i32_free(uint64_t handle) {
    saq_rwlock_i32 *rwlock = (saq_rwlock_i32 *)(uintptr_t)handle;
    if (!rwlock) {
        return;
    }
    pthread_rwlock_destroy(&rwlock->lock);
    free(rwlock);
}

/* ------------------------------------------------------------------------- */
/* semaphore_i32: opaque counting semaphore for the Saqima wrapper.          */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    int32_t count;
} saq_semaphore_i32;

uint64_t saq_semaphore_i32_new(int32_t count) {
    saq_semaphore_i32 *sem = calloc(1, sizeof(*sem));
    if (!sem) {
        abort();
    }
    pthread_mutex_init(&sem->lock, NULL);
    sem->count = count < 0 ? 0 : count;
    return (uint64_t)(uintptr_t)sem;
}

int32_t saq_semaphore_i32_try_acquire(uint64_t handle) {
    saq_semaphore_i32 *sem = (saq_semaphore_i32 *)(uintptr_t)handle;
    if (!sem) {
        return 0;
    }
    pthread_mutex_lock(&sem->lock);
    int32_t acquired = 0;
    if (sem->count > 0) {
        sem->count -= 1;
        acquired = 1;
    }
    pthread_mutex_unlock(&sem->lock);
    return acquired;
}

void saq_semaphore_i32_release(uint64_t handle) {
    saq_semaphore_i32 *sem = (saq_semaphore_i32 *)(uintptr_t)handle;
    if (!sem) {
        return;
    }
    pthread_mutex_lock(&sem->lock);
    sem->count += 1;
    pthread_mutex_unlock(&sem->lock);
}

int32_t saq_semaphore_i32_count(uint64_t handle) {
    saq_semaphore_i32 *sem = (saq_semaphore_i32 *)(uintptr_t)handle;
    if (!sem) {
        return 0;
    }
    pthread_mutex_lock(&sem->lock);
    int32_t count = sem->count;
    pthread_mutex_unlock(&sem->lock);
    return count;
}

void saq_semaphore_i32_free(uint64_t handle) {
    saq_semaphore_i32 *sem = (saq_semaphore_i32 *)(uintptr_t)handle;
    if (!sem) {
        return;
    }
    pthread_mutex_destroy(&sem->lock);
    free(sem);
}

/* ------------------------------------------------------------------------- */
/* broadcast_i32: every subscriber receives every value sent after subscribe. */
/* ------------------------------------------------------------------------- */

typedef struct saq_bcast_msg {
    int32_t value;
    uint64_t seq;
    struct saq_bcast_msg *next;
} saq_bcast_msg;

typedef struct {
    pthread_mutex_t lock;
    saq_bcast_msg *head;
    saq_bcast_msg *tail;
    uint64_t seq;
    int closed;
} saq_bcast_hub;

typedef struct {
    saq_bcast_hub *hub;
    uint64_t cursor;
} saq_bcast_rx;

uint64_t saq_bcast_i32_new(void) {
    saq_bcast_hub *hub = calloc(1, sizeof(*hub));
    if (!hub) {
        abort();
    }
    pthread_mutex_init(&hub->lock, NULL);
    return (uint64_t)(uintptr_t)hub;
}

uint64_t saq_bcast_i32_subscribe(uint64_t handle) {
    saq_bcast_hub *hub = (saq_bcast_hub *)(uintptr_t)handle;
    saq_bcast_rx *rx = calloc(1, sizeof(*rx));
    if (!rx) {
        abort();
    }
    rx->hub = hub;
    pthread_mutex_lock(&hub->lock);
    rx->cursor = hub->seq;
    pthread_mutex_unlock(&hub->lock);
    return (uint64_t)(uintptr_t)rx;
}

int32_t saq_bcast_i32_send(uint64_t handle, int32_t value) {
    saq_bcast_hub *hub = (saq_bcast_hub *)(uintptr_t)handle;
    if (!hub) {
        return -1;
    }
    saq_bcast_msg *msg = malloc(sizeof(*msg));
    if (!msg) {
        abort();
    }
    pthread_mutex_lock(&hub->lock);
    if (hub->closed) {
        pthread_mutex_unlock(&hub->lock);
        free(msg);
        return 1;
    }
    hub->seq += 1;
    msg->value = value;
    msg->seq = hub->seq;
    msg->next = NULL;
    if (hub->tail) {
        hub->tail->next = msg;
    } else {
        hub->head = msg;
    }
    hub->tail = msg;
    pthread_mutex_unlock(&hub->lock);
    return 0;
}

int64_t saq_bcast_i32_try_recv(uint64_t handle) {
    saq_bcast_rx *rx = (saq_bcast_rx *)(uintptr_t)handle;
    if (!rx || !rx->hub) {
        return -2;
    }
    saq_bcast_hub *hub = rx->hub;
    pthread_mutex_lock(&hub->lock);
    uint64_t want = rx->cursor + 1;
    saq_bcast_msg *msg = hub->head;
    while (msg && msg->seq < want) {
        msg = msg->next;
    }
    if (msg && msg->seq == want) {
        int32_t value = msg->value;
        rx->cursor = want;
        pthread_mutex_unlock(&hub->lock);
        return (int64_t)(uint32_t)value;
    }
    int closed = hub->closed;
    pthread_mutex_unlock(&hub->lock);
    return closed ? -2 : -1;
}

void saq_bcast_i32_close(uint64_t handle) {
    saq_bcast_hub *hub = (saq_bcast_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    hub->closed = 1;
    pthread_mutex_unlock(&hub->lock);
}

void saq_bcast_i32_free_rx(uint64_t handle) {
    saq_bcast_rx *rx = (saq_bcast_rx *)(uintptr_t)handle;
    free(rx);
}

void saq_bcast_i32_free_hub(uint64_t handle) {
    saq_bcast_hub *hub = (saq_bcast_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    saq_bcast_msg *msg = hub->head;
    hub->head = NULL;
    hub->tail = NULL;
    pthread_mutex_unlock(&hub->lock);
    while (msg) {
        saq_bcast_msg *next = msg->next;
        free(msg);
        msg = next;
    }
    pthread_mutex_destroy(&hub->lock);
    free(hub);
}

/* ------------------------------------------------------------------------- */
/* watch_i32: latest-value broadcast with per-receiver versions.             */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    int32_t value;
    uint64_t version;
    int closed;
} saq_watch_hub;

typedef struct {
    saq_watch_hub *hub;
    uint64_t seen;
} saq_watch_rx;

uint64_t saq_watch_i32_new(int32_t value) {
    saq_watch_hub *hub = calloc(1, sizeof(*hub));
    if (!hub) {
        abort();
    }
    pthread_mutex_init(&hub->lock, NULL);
    hub->value = value;
    hub->version = 1;
    return (uint64_t)(uintptr_t)hub;
}

uint64_t saq_watch_i32_subscribe(uint64_t handle) {
    saq_watch_hub *hub = (saq_watch_hub *)(uintptr_t)handle;
    saq_watch_rx *rx = calloc(1, sizeof(*rx));
    if (!rx) {
        abort();
    }
    rx->hub = hub;
    rx->seen = 0;
    return (uint64_t)(uintptr_t)rx;
}

void saq_watch_i32_send(uint64_t handle, int32_t value) {
    saq_watch_hub *hub = (saq_watch_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    if (!hub->closed) {
        hub->value = value;
        hub->version += 1;
    }
    pthread_mutex_unlock(&hub->lock);
}

int64_t saq_watch_i32_try_recv(uint64_t handle) {
    saq_watch_rx *rx = (saq_watch_rx *)(uintptr_t)handle;
    if (!rx || !rx->hub) {
        return -2;
    }
    saq_watch_hub *hub = rx->hub;
    pthread_mutex_lock(&hub->lock);
    if (rx->seen < hub->version) {
        int32_t value = hub->value;
        rx->seen = hub->version;
        pthread_mutex_unlock(&hub->lock);
        return (int64_t)(uint32_t)value;
    }
    int closed = hub->closed;
    pthread_mutex_unlock(&hub->lock);
    return closed ? -2 : -1;
}

void saq_watch_i32_close(uint64_t handle) {
    saq_watch_hub *hub = (saq_watch_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    hub->closed = 1;
    pthread_mutex_unlock(&hub->lock);
}

void saq_watch_i32_free_rx(uint64_t handle) {
    saq_watch_rx *rx = (saq_watch_rx *)(uintptr_t)handle;
    free(rx);
}

void saq_watch_i32_free_hub(uint64_t handle) {
    saq_watch_hub *hub = (saq_watch_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_destroy(&hub->lock);
    free(hub);
}

/* ------------------------------------------------------------------------- */
/* oneshot_i32: a single split sender/receiver slot.                         */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    int32_t value;
    int ready;
    int closed;
    int consumed;
} saq_oneshot_i32;

uint64_t saq_oneshot_i32_new(void) {
    saq_oneshot_i32 *slot = calloc(1, sizeof(*slot));
    if (!slot) {
        abort();
    }
    pthread_mutex_init(&slot->lock, NULL);
    return (uint64_t)(uintptr_t)slot;
}

int32_t saq_oneshot_i32_send(uint64_t handle, int32_t value) {
    saq_oneshot_i32 *slot = (saq_oneshot_i32 *)(uintptr_t)handle;
    if (!slot) {
        return 2;
    }
    pthread_mutex_lock(&slot->lock);
    int32_t status = 0;
    if (slot->closed || slot->consumed) {
        status = 2;
    } else if (slot->ready) {
        status = 1;
    } else {
        slot->value = value;
        slot->ready = 1;
    }
    pthread_mutex_unlock(&slot->lock);
    return status;
}

int64_t saq_oneshot_i32_try_recv(uint64_t handle) {
    saq_oneshot_i32 *slot = (saq_oneshot_i32 *)(uintptr_t)handle;
    if (!slot) {
        return -2;
    }
    pthread_mutex_lock(&slot->lock);
    if (slot->ready && !slot->consumed) {
        int32_t value = slot->value;
        slot->consumed = 1;
        pthread_mutex_unlock(&slot->lock);
        return (int64_t)(uint32_t)value;
    }
    int closed = slot->closed || slot->consumed;
    pthread_mutex_unlock(&slot->lock);
    return closed ? -2 : -1;
}

void saq_oneshot_i32_close(uint64_t handle) {
    saq_oneshot_i32 *slot = (saq_oneshot_i32 *)(uintptr_t)handle;
    if (!slot) {
        return;
    }
    pthread_mutex_lock(&slot->lock);
    slot->closed = 1;
    pthread_mutex_unlock(&slot->lock);
}

void saq_oneshot_i32_free(uint64_t handle) {
    saq_oneshot_i32 *slot = (saq_oneshot_i32 *)(uintptr_t)handle;
    if (!slot) {
        return;
    }
    pthread_mutex_destroy(&slot->lock);
    free(slot);
}

/* ------------------------------------------------------------------------- */
/* mpsc<T>: byte-copy queue for Copy-like payloads (size supplied per send).  */
/* ------------------------------------------------------------------------- */

typedef struct saq_mpsc_node {
    size_t size;
    void (*drop)(void *);
    struct saq_mpsc_node *next;
    unsigned char data[];
} saq_mpsc_node;

typedef struct {
    pthread_mutex_t lock;
    saq_mpsc_node *head;
    saq_mpsc_node *tail;
    int closed;
} saq_mpsc;

uint64_t saq_mpsc_new(void) {
    saq_mpsc *queue = calloc(1, sizeof(*queue));
    if (!queue) {
        abort();
    }
    pthread_mutex_init(&queue->lock, NULL);
    return (uint64_t)(uintptr_t)queue;
}

int32_t saq_mpsc_send(uint64_t handle, const void *value, uint64_t size, uint64_t drop) {
    saq_mpsc *queue = (saq_mpsc *)(uintptr_t)handle;
    if (!queue || !value) {
        return -1;
    }
    saq_mpsc_node *node = malloc(sizeof(*node) + (size_t)size);
    if (!node) {
        abort();
    }
    node->size = (size_t)size;
    node->drop = (void (*)(void *))(uintptr_t)drop;
    node->next = NULL;
    memcpy(node->data, value, (size_t)size);
    pthread_mutex_lock(&queue->lock);
    if (queue->closed) {
        pthread_mutex_unlock(&queue->lock);
        if (node->drop) {
            node->drop(node->data);
        }
        free(node);
        return 1;
    }
    if (queue->tail) {
        queue->tail->next = node;
    } else {
        queue->head = node;
    }
    queue->tail = node;
    pthread_mutex_unlock(&queue->lock);
    return 0;
}

int32_t saq_mpsc_try_recv(uint64_t handle, void *out, uint64_t size) {
    saq_mpsc *queue = (saq_mpsc *)(uintptr_t)handle;
    if (!queue || !out) {
        return -1;
    }
    pthread_mutex_lock(&queue->lock);
    saq_mpsc_node *node = queue->head;
    if (!node) {
        int closed = queue->closed;
        pthread_mutex_unlock(&queue->lock);
        return closed ? -1 : 0;
    }
    if (node->size != (size_t)size) {
        pthread_mutex_unlock(&queue->lock);
        return -1;
    }
    queue->head = node->next;
    if (!queue->head) {
        queue->tail = NULL;
    }
    pthread_mutex_unlock(&queue->lock);
    memcpy(out, node->data, (size_t)size);
    free(node);
    return 1;
}

void saq_mpsc_close(uint64_t handle) {
    saq_mpsc *queue = (saq_mpsc *)(uintptr_t)handle;
    if (!queue) {
        return;
    }
    pthread_mutex_lock(&queue->lock);
    queue->closed = 1;
    pthread_mutex_unlock(&queue->lock);
}

void saq_mpsc_free(uint64_t handle) {
    saq_mpsc *queue = (saq_mpsc *)(uintptr_t)handle;
    if (!queue) {
        return;
    }
    pthread_mutex_lock(&queue->lock);
    saq_mpsc_node *node = queue->head;
    queue->head = NULL;
    queue->tail = NULL;
    queue->closed = 1;
    pthread_mutex_unlock(&queue->lock);
    while (node) {
        saq_mpsc_node *next = node->next;
        if (node->drop) {
            node->drop(node->data);
        }
        free(node);
        node = next;
    }
    pthread_mutex_destroy(&queue->lock);
    free(queue);
}

/* ------------------------------------------------------------------------- */
/* Generic broadcast<T>/watch<T>: byte-copy payloads with size per send.     */
/* ------------------------------------------------------------------------- */

typedef struct saq_gbcast_msg {
    uint64_t seq;
    size_t size;
    void (*drop)(void *);
    void (*clone)(void *, const void *);
    struct saq_gbcast_msg *next;
    unsigned char data[];
} saq_gbcast_msg;

typedef struct {
    pthread_mutex_t lock;
    saq_gbcast_msg *head;
    saq_gbcast_msg *tail;
    uint64_t seq;
    int closed;
} saq_gbcast_hub;

typedef struct {
    saq_gbcast_hub *hub;
    uint64_t cursor;
} saq_gbcast_rx;

uint64_t saq_bcast_generic_new(void) {
    saq_gbcast_hub *hub = calloc(1, sizeof(*hub));
    if (!hub) {
        abort();
    }
    pthread_mutex_init(&hub->lock, NULL);
    return (uint64_t)(uintptr_t)hub;
}

uint64_t saq_bcast_generic_subscribe(uint64_t handle) {
    saq_gbcast_hub *hub = (saq_gbcast_hub *)(uintptr_t)handle;
    saq_gbcast_rx *rx = calloc(1, sizeof(*rx));
    if (!rx) {
        abort();
    }
    rx->hub = hub;
    pthread_mutex_lock(&hub->lock);
    rx->cursor = hub->seq;
    pthread_mutex_unlock(&hub->lock);
    return (uint64_t)(uintptr_t)rx;
}

int32_t saq_bcast_generic_send_owned(uint64_t handle, const void *value, uint64_t size,
                                     uint64_t drop, uint64_t clone) {
    saq_gbcast_hub *hub = (saq_gbcast_hub *)(uintptr_t)handle;
    if (!hub || !value) {
        return -1;
    }
    saq_gbcast_msg *msg = malloc(sizeof(*msg) + (size_t)size);
    if (!msg) {
        abort();
    }
    pthread_mutex_lock(&hub->lock);
    if (hub->closed) {
        pthread_mutex_unlock(&hub->lock);
        free(msg);
        return 1;
    }
    hub->seq += 1;
    msg->seq = hub->seq;
    msg->size = (size_t)size;
    msg->drop = (void (*)(void *))(uintptr_t)drop;
    msg->clone = (void (*)(void *, const void *))(uintptr_t)clone;
    msg->next = NULL;
    memcpy(msg->data, value, (size_t)size);
    if (hub->tail) {
        hub->tail->next = msg;
    } else {
        hub->head = msg;
    }
    hub->tail = msg;
    pthread_mutex_unlock(&hub->lock);
    return 0;
}

int32_t saq_bcast_generic_send(uint64_t handle, const void *value, uint64_t size) {
    return saq_bcast_generic_send_owned(handle, value, size, 0, 0);
}

int32_t saq_bcast_generic_try_recv(uint64_t handle, void *out, uint64_t size) {
    saq_gbcast_rx *rx = (saq_gbcast_rx *)(uintptr_t)handle;
    if (!rx || !rx->hub || !out) {
        return -1;
    }
    saq_gbcast_hub *hub = rx->hub;
    pthread_mutex_lock(&hub->lock);
    uint64_t want = rx->cursor + 1;
    saq_gbcast_msg *msg = hub->head;
    while (msg && msg->seq < want) {
        msg = msg->next;
    }
    if (msg && msg->seq == want) {
        if (msg->size != (size_t)size) {
            pthread_mutex_unlock(&hub->lock);
            return -1;
        }
        if (msg->clone) {
            msg->clone(out, msg->data);
        } else {
            memcpy(out, msg->data, (size_t)size);
        }
        rx->cursor = want;
        pthread_mutex_unlock(&hub->lock);
        return 1;
    }
    int closed = hub->closed;
    pthread_mutex_unlock(&hub->lock);
    return closed ? -1 : 0;
}

void saq_bcast_generic_close(uint64_t handle) {
    saq_gbcast_hub *hub = (saq_gbcast_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    hub->closed = 1;
    pthread_mutex_unlock(&hub->lock);
}

void saq_bcast_generic_free_rx(uint64_t handle) {
    free((saq_gbcast_rx *)(uintptr_t)handle);
}

void saq_bcast_generic_free_hub(uint64_t handle) {
    saq_gbcast_hub *hub = (saq_gbcast_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    saq_gbcast_msg *msg = hub->head;
    hub->head = NULL;
    hub->tail = NULL;
    pthread_mutex_unlock(&hub->lock);
    while (msg) {
        saq_gbcast_msg *next = msg->next;
        if (msg->drop) {
            msg->drop(msg->data);
        }
        free(msg);
        msg = next;
    }
    pthread_mutex_destroy(&hub->lock);
    free(hub);
}

typedef struct {
    pthread_mutex_t lock;
    unsigned char *value;
    size_t size;
    void (*drop)(void *);
    void (*clone)(void *, const void *);
    uint64_t version;
    int closed;
} saq_gwatch_hub;

typedef struct {
    saq_gwatch_hub *hub;
    uint64_t seen;
} saq_gwatch_rx;

uint64_t saq_watch_generic_new_owned(const void *value, uint64_t size,
                                     uint64_t drop, uint64_t clone) {
    saq_gwatch_hub *hub = calloc(1, sizeof(*hub));
    if (!hub) {
        abort();
    }
    pthread_mutex_init(&hub->lock, NULL);
    hub->value = malloc((size_t)size);
    if (!hub->value) {
        abort();
    }
    hub->drop = (void (*)(void *))(uintptr_t)drop;
    hub->clone = (void (*)(void *, const void *))(uintptr_t)clone;
    if (hub->clone) {
        hub->clone(hub->value, value);
    } else {
        memcpy(hub->value, value, (size_t)size);
    }
    hub->size = (size_t)size;
    hub->version = 1;
    return (uint64_t)(uintptr_t)hub;
}

uint64_t saq_watch_generic_new(const void *value, uint64_t size) {
    return saq_watch_generic_new_owned(value, size, 0, 0);
}

uint64_t saq_watch_generic_subscribe(uint64_t handle) {
    saq_gwatch_hub *hub = (saq_gwatch_hub *)(uintptr_t)handle;
    saq_gwatch_rx *rx = calloc(1, sizeof(*rx));
    if (!rx) {
        abort();
    }
    rx->hub = hub;
    rx->seen = 0;
    return (uint64_t)(uintptr_t)rx;
}

void saq_watch_generic_send_owned(uint64_t handle, const void *value, uint64_t size,
                                  uint64_t drop, uint64_t clone) {
    saq_gwatch_hub *hub = (saq_gwatch_hub *)(uintptr_t)handle;
    if (!hub || !value) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    if (!hub->closed && hub->size == (size_t)size) {
        if (hub->drop) {
            hub->drop(hub->value);
        }
        memcpy(hub->value, value, (size_t)size);
        hub->drop = (void (*)(void *))(uintptr_t)drop;
        hub->clone = (void (*)(void *, const void *))(uintptr_t)clone;
        hub->version += 1;
    }
    pthread_mutex_unlock(&hub->lock);
}

void saq_watch_generic_send(uint64_t handle, const void *value, uint64_t size) {
    saq_watch_generic_send_owned(handle, value, size, 0, 0);
}

int32_t saq_watch_generic_try_recv(uint64_t handle, void *out, uint64_t size) {
    saq_gwatch_rx *rx = (saq_gwatch_rx *)(uintptr_t)handle;
    if (!rx || !rx->hub || !out) {
        return -1;
    }
    saq_gwatch_hub *hub = rx->hub;
    pthread_mutex_lock(&hub->lock);
    if (rx->seen < hub->version) {
        if (hub->size != (size_t)size) {
            pthread_mutex_unlock(&hub->lock);
            return -1;
        }
        if (hub->clone) {
            hub->clone(out, hub->value);
        } else {
            memcpy(out, hub->value, (size_t)size);
        }
        rx->seen = hub->version;
        pthread_mutex_unlock(&hub->lock);
        return 1;
    }
    int closed = hub->closed;
    pthread_mutex_unlock(&hub->lock);
    return closed ? -1 : 0;
}

void saq_watch_generic_close(uint64_t handle) {
    saq_gwatch_hub *hub = (saq_gwatch_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    pthread_mutex_lock(&hub->lock);
    hub->closed = 1;
    pthread_mutex_unlock(&hub->lock);
}

void saq_watch_generic_free_rx(uint64_t handle) {
    free((saq_gwatch_rx *)(uintptr_t)handle);
}

void saq_watch_generic_free_hub(uint64_t handle) {
    saq_gwatch_hub *hub = (saq_gwatch_hub *)(uintptr_t)handle;
    if (!hub) {
        return;
    }
    if (hub->drop) {
        hub->drop(hub->value);
    }
    free(hub->value);
    pthread_mutex_destroy(&hub->lock);
    free(hub);
}

/* ------------------------------------------------------------------------- */
/* Generic mutex<T>/rwlock<T>: byte-copy payloads with size per operation.   */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    size_t size;
    void (*drop)(void *);
    void (*clone)(void *, const void *);
    unsigned char value[];
} saq_generic_mutex;

uint64_t saq_mutex_generic_new_owned(const void *value, uint64_t size,
                                     uint64_t drop, uint64_t clone) {
    saq_generic_mutex *mutex = calloc(1, sizeof(*mutex) + (size_t)size);
    if (!mutex) {
        abort();
    }
    pthread_mutex_init(&mutex->lock, NULL);
    mutex->size = (size_t)size;
    mutex->drop = (void (*)(void *))(uintptr_t)drop;
    mutex->clone = (void (*)(void *, const void *))(uintptr_t)clone;
    if (value && size > 0) {
        if (mutex->clone) {
            mutex->clone(mutex->value, value);
        } else {
            memcpy(mutex->value, value, (size_t)size);
        }
    }
    return (uint64_t)(uintptr_t)mutex;
}

uint64_t saq_mutex_generic_new(const void *value, uint64_t size) {
    return saq_mutex_generic_new_owned(value, size, 0, 0);
}

int32_t saq_mutex_generic_try_lock(uint64_t handle) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (!mutex) {
        return 0;
    }
    return pthread_mutex_trylock(&mutex->lock) == 0 ? 1 : 0;
}

int32_t saq_mutex_generic_lock(uint64_t handle) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (!mutex) {
        return 0;
    }
    return pthread_mutex_lock(&mutex->lock) == 0 ? 1 : 0;
}

void saq_mutex_generic_unlock(uint64_t handle) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (mutex) {
        pthread_mutex_unlock(&mutex->lock);
    }
}

int32_t saq_mutex_generic_get_into(uint64_t handle, void *out, uint64_t size) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (!mutex || !out || mutex->size != (size_t)size) {
        return 0;
    }
    if (size > 0) {
        if (mutex->clone) {
            mutex->clone(out, mutex->value);
        } else {
            memcpy(out, mutex->value, (size_t)size);
        }
    }
    return 1;
}

int32_t saq_mutex_generic_set_owned(uint64_t handle, const void *value, uint64_t size,
                                    uint64_t drop) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (!mutex || !value || mutex->size != (size_t)size) {
        return 0;
    }
    if (mutex->drop) {
        mutex->drop(mutex->value);
    }
    if (size > 0) {
        memcpy(mutex->value, value, (size_t)size);
    }
    mutex->drop = (void (*)(void *))(uintptr_t)drop;
    return 1;
}

int32_t saq_mutex_generic_set(uint64_t handle, const void *value, uint64_t size) {
    return saq_mutex_generic_set_owned(handle, value, size, 0);
}

void saq_mutex_generic_free(uint64_t handle) {
    saq_generic_mutex *mutex = (saq_generic_mutex *)(uintptr_t)handle;
    if (!mutex) {
        return;
    }
    if (mutex->drop) {
        mutex->drop(mutex->value);
    }
    pthread_mutex_destroy(&mutex->lock);
    free(mutex);
}

typedef struct {
    pthread_rwlock_t lock;
    size_t size;
    void (*drop)(void *);
    void (*clone)(void *, const void *);
    unsigned char value[];
} saq_generic_rwlock;

uint64_t saq_rwlock_generic_new_owned(const void *value, uint64_t size,
                                      uint64_t drop, uint64_t clone) {
    saq_generic_rwlock *rwlock = calloc(1, sizeof(*rwlock) + (size_t)size);
    if (!rwlock) {
        abort();
    }
    pthread_rwlock_init(&rwlock->lock, NULL);
    rwlock->size = (size_t)size;
    rwlock->drop = (void (*)(void *))(uintptr_t)drop;
    rwlock->clone = (void (*)(void *, const void *))(uintptr_t)clone;
    if (value && size > 0) {
        if (rwlock->clone) {
            rwlock->clone(rwlock->value, value);
        } else {
            memcpy(rwlock->value, value, (size_t)size);
        }
    }
    return (uint64_t)(uintptr_t)rwlock;
}

uint64_t saq_rwlock_generic_new(const void *value, uint64_t size) {
    return saq_rwlock_generic_new_owned(value, size, 0, 0);
}

int32_t saq_rwlock_generic_try_read_lock(uint64_t handle) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (!rwlock) {
        return 0;
    }
    return pthread_rwlock_tryrdlock(&rwlock->lock) == 0 ? 1 : 0;
}

int32_t saq_rwlock_generic_try_write_lock(uint64_t handle) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (!rwlock) {
        return 0;
    }
    return pthread_rwlock_trywrlock(&rwlock->lock) == 0 ? 1 : 0;
}

void saq_rwlock_generic_unlock(uint64_t handle) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (rwlock) {
        pthread_rwlock_unlock(&rwlock->lock);
    }
}

int32_t saq_rwlock_generic_get_into(uint64_t handle, void *out, uint64_t size) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (!rwlock || !out || rwlock->size != (size_t)size) {
        return 0;
    }
    if (size > 0) {
        if (rwlock->clone) {
            rwlock->clone(out, rwlock->value);
        } else {
            memcpy(out, rwlock->value, (size_t)size);
        }
    }
    return 1;
}

int32_t saq_rwlock_generic_set_owned(uint64_t handle, const void *value, uint64_t size,
                                     uint64_t drop) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (!rwlock || !value || rwlock->size != (size_t)size) {
        return 0;
    }
    if (rwlock->drop) {
        rwlock->drop(rwlock->value);
    }
    if (size > 0) {
        memcpy(rwlock->value, value, (size_t)size);
    }
    rwlock->drop = (void (*)(void *))(uintptr_t)drop;
    return 1;
}

int32_t saq_rwlock_generic_set(uint64_t handle, const void *value, uint64_t size) {
    return saq_rwlock_generic_set_owned(handle, value, size, 0);
}

void saq_rwlock_generic_free(uint64_t handle) {
    saq_generic_rwlock *rwlock = (saq_generic_rwlock *)(uintptr_t)handle;
    if (!rwlock) {
        return;
    }
    if (rwlock->drop) {
        rwlock->drop(rwlock->value);
    }
    pthread_rwlock_destroy(&rwlock->lock);
    free(rwlock);
}


/* ------------------------------------------------------------------------- */
/* ByteBuf: reusable dynamic byte storage for byte-oriented I/O.             */
/* ------------------------------------------------------------------------- */

typedef struct {
    unsigned char *data;
    size_t len;
    size_t cap;
} saq_byte_buf;

static int saq_byte_buf_ensure(saq_byte_buf *buffer, size_t capacity) {
    if (!buffer) {
        return 0;
    }
    if (capacity <= buffer->cap) {
        return 1;
    }
    size_t next = buffer->cap ? buffer->cap : 64;
    while (next < capacity) {
        if (next > SIZE_MAX / 2) {
            next = capacity;
            break;
        }
        next *= 2;
    }
    unsigned char *data = (unsigned char *)realloc(buffer->data, next);
    if (!data) {
        return 0;
    }
    buffer->data = data;
    buffer->cap = next;
    return 1;
}

uint64_t saq_byte_buf_new(int32_t capacity) {
    saq_byte_buf *buffer = (saq_byte_buf *)calloc(1, sizeof(*buffer));
    if (!buffer) {
        abort();
    }
    size_t initial = capacity > 0 ? (size_t)capacity : 64;
    if (!saq_byte_buf_ensure(buffer, initial)) {
        free(buffer);
        return 0;
    }
    return (uint64_t)(uintptr_t)buffer;
}

void saq_byte_buf_free(uint64_t handle) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer) {
        return;
    }
    free(buffer->data);
    free(buffer);
}

int32_t saq_byte_buf_len(uint64_t handle) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    return buffer ? (int32_t)buffer->len : 0;
}

int32_t saq_byte_buf_capacity(uint64_t handle) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    return buffer ? (int32_t)buffer->cap : 0;
}

void saq_byte_buf_clear(uint64_t handle) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (buffer) {
        buffer->len = 0;
    }
}

int32_t saq_byte_buf_reserve(uint64_t handle, int32_t capacity) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer || capacity < 0) {
        return 0;
    }
    return saq_byte_buf_ensure(buffer, (size_t)capacity) ? 1 : 0;
}

int32_t saq_byte_buf_resize(uint64_t handle, int32_t length) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer || length < 0) {
        return 0;
    }
    if (!saq_byte_buf_ensure(buffer, (size_t)length)) {
        return 0;
    }
    if ((size_t)length > buffer->len) {
        memset(buffer->data + buffer->len, 0, (size_t)length - buffer->len);
    }
    buffer->len = (size_t)length;
    return 1;
}

int32_t saq_byte_buf_get(uint64_t handle, int32_t index) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer || index < 0 || (size_t)index >= buffer->len) {
        return -1;
    }
    return (int32_t)buffer->data[index];
}

int32_t saq_byte_buf_set(uint64_t handle, int32_t index, int32_t value) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer || index < 0 || (size_t)index >= buffer->len) {
        return 0;
    }
    buffer->data[index] = (unsigned char)value;
    return 1;
}

int32_t saq_byte_buf_push(uint64_t handle, int32_t value) {
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    if (!buffer || !saq_byte_buf_ensure(buffer, buffer->len + 1)) {
        return 0;
    }
    buffer->data[buffer->len++] = (unsigned char)value;
    return 1;
}

int32_t saq_byte_buf_load_string(uint64_t handle, const char **value_ref) {
    /* FFI passes `&String` as a pointer to the string slot, not as char **. */
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)handle;
    const char *value = value_ref ? *value_ref : NULL;
    if (!buffer) {
        return 0;
    }
    size_t length = value ? strlen(value) : 0;
    if (!saq_byte_buf_ensure(buffer, length)) {
        return 0;
    }
    if (length > 0) {
        memcpy(buffer->data, value, length);
    }
    buffer->len = length;
    return 1;
}

/* ------------------------------------------------------------------------- */
/* Cooperative timer queue: monotonic min-heap of deadline handles.          */
/* ------------------------------------------------------------------------- */

typedef struct saq_timer {
    int64_t deadline_ns;
    int active;
    int expired;
    saq_task *owner;
    saq_task *waiter;
    saq_task *cancel_task;
} saq_timer;

static saq_timer **g_timers;
static size_t g_timer_len;
static size_t g_timer_cap;
static int64_t g_timer_created;
static int64_t g_timer_expired;
static int64_t g_timer_parks;
static int64_t g_timer_wakes;
static pthread_mutex_t g_timer_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_timer_cond = PTHREAD_COND_INITIALIZER;
static pthread_t g_timer_thread;
static int g_timer_thread_started;
static atomic_int g_timer_thread_stop;

static int64_t saq_timer_now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
}

int64_t saq_monotonic_now_ns(void) {
    return saq_timer_now_ns();
}

static int saq_timer_less(const saq_timer *left, const saq_timer *right) {
    return left->deadline_ns < right->deadline_ns;
}

static void saq_timer_swap(size_t left, size_t right) {
    saq_timer *tmp = g_timers[left];
    g_timers[left] = g_timers[right];
    g_timers[right] = tmp;
}

static void saq_timer_sift_up(size_t index) {
    while (index > 0) {
        size_t parent = (index - 1) / 2;
        if (!saq_timer_less(g_timers[index], g_timers[parent])) {
            break;
        }
        saq_timer_swap(index, parent);
        index = parent;
    }
}

static void saq_timer_sift_down(size_t index) {
    for (;;) {
        size_t left = index * 2 + 1;
        size_t right = left + 1;
        size_t smallest = index;
        if (left < g_timer_len && saq_timer_less(g_timers[left], g_timers[smallest])) {
            smallest = left;
        }
        if (right < g_timer_len && saq_timer_less(g_timers[right], g_timers[smallest])) {
            smallest = right;
        }
        if (smallest == index) {
            return;
        }
        saq_timer_swap(index, smallest);
        index = smallest;
    }
}

static int saq_timer_reserve(size_t capacity) {
    if (capacity <= g_timer_cap) {
        return 1;
    }
    size_t next = g_timer_cap ? g_timer_cap : 16;
    while (next < capacity) {
        next *= 2;
    }
    saq_timer **items = (saq_timer **)realloc(g_timers, next * sizeof(*items));
    if (!items) {
        return 0;
    }
    g_timers = items;
    g_timer_cap = next;
    return 1;
}

static size_t saq_timer_find(const saq_timer *timer) {
    for (size_t index = 0; index < g_timer_len; index++) {
        if (g_timers[index] == timer) {
            return index;
        }
    }
    return SIZE_MAX;
}

static void saq_timer_remove(size_t index) {
    if (index >= g_timer_len) {
        return;
    }
    size_t last = g_timer_len - 1;
    if (index != last) {
        g_timers[index] = g_timers[last];
    }
    g_timer_len = last;
    if (index < g_timer_len) {
        saq_timer_sift_down(index);
        saq_timer_sift_up(index);
    }
}

uint64_t saq_timer_after_ns(int64_t delay_ns) {
    if (delay_ns < 0) {
        delay_ns = 0;
    }
    saq_timer *timer = (saq_timer *)calloc(1, sizeof(*timer));
    if (!timer) {
        abort();
    }
    timer->deadline_ns = saq_timer_now_ns() + delay_ns;
    timer->active = 1;
    timer->owner = g_current_task;
    pthread_mutex_lock(&g_timer_lock);
    if (!saq_timer_reserve(g_timer_len + 1)) {
        pthread_mutex_unlock(&g_timer_lock);
        free(timer);
        return 0;
    }
    g_timers[g_timer_len] = timer;
    g_timer_len += 1;
    saq_timer_sift_up(g_timer_len - 1);
    g_timer_created += 1;
    pthread_cond_signal(&g_timer_cond);
    pthread_mutex_unlock(&g_timer_lock);
    return (uint64_t)(uintptr_t)timer;
}

int32_t saq_timer_ready(uint64_t handle) {
    saq_timer *timer = (saq_timer *)(uintptr_t)handle;
    if (!timer) {
        return -1;
    }
    pthread_mutex_lock(&g_timer_lock);
    if (timer->expired) {
        pthread_mutex_unlock(&g_timer_lock);
        return 1;
    }
    if (saq_timer_now_ns() < timer->deadline_ns) {
        pthread_mutex_unlock(&g_timer_lock);
        return 0;
    }
    timer->expired = 1;
    size_t index = saq_timer_find(timer);
    if (index != SIZE_MAX) {
        timer->active = 0;
        saq_timer_remove(index);
    }
    g_timer_expired += 1;
    saq_task *waiter = timer->waiter;
    saq_task *cancel = timer->cancel_task;
    timer->waiter = NULL;
    timer->cancel_task = NULL;
    if (waiter) {
        g_timer_wakes += 1;
    }
    pthread_mutex_unlock(&g_timer_lock);
    if (waiter) {
        task_wake(waiter);
    }
    if (cancel) {
        atomic_store(&cancel->cancel, 1);
        task_wake(cancel);
        task_release(cancel);
    }
    return 1;
}

int64_t saq_timer_remaining_ns(uint64_t handle) {
    saq_timer *timer = (saq_timer *)(uintptr_t)handle;
    if (!timer) {
        return -1;
    }
    pthread_mutex_lock(&g_timer_lock);
    if (!timer->active || timer->expired) {
        pthread_mutex_unlock(&g_timer_lock);
        return 0;
    }
    int64_t remaining = timer->deadline_ns - saq_timer_now_ns();
    if (remaining < 0) {
        remaining = 0;
    }
    pthread_mutex_unlock(&g_timer_lock);
    return remaining;
}

void saq_timer_free(uint64_t handle) {
    saq_timer *timer = (saq_timer *)(uintptr_t)handle;
    if (!timer) {
        return;
    }
    pthread_mutex_lock(&g_timer_lock);
    if (timer->active) {
        size_t index = saq_timer_find(timer);
        if (index != SIZE_MAX) {
            saq_timer_remove(index);
        }
        timer->active = 0;
    }
    saq_task *waiter = timer->waiter;
    saq_task *cancel = timer->cancel_task;
    timer->waiter = NULL;
    timer->cancel_task = NULL;
    pthread_mutex_unlock(&g_timer_lock);
    if (waiter) {
        task_wake(waiter);
    }
    if (cancel) {
        task_release(cancel);
    }
    free(timer);
}

void saq_timer_cancel_task(uint64_t handle, uint64_t task_handle) {
    saq_timer *timer = (saq_timer *)(uintptr_t)handle;
    saq_task *task = (saq_task *)(uintptr_t)task_handle;
    if (!timer || !task) {
        return;
    }
    int immediate = 0;
    pthread_mutex_lock(&g_timer_lock);
    if (timer->expired || !timer->active) {
        immediate = 1;
    } else {
        if (timer->cancel_task) {
            task_release(timer->cancel_task);
        }
        timer->cancel_task = task;
        saq_task_retain(task);
    }
    pthread_mutex_unlock(&g_timer_lock);
    if (immediate) {
        atomic_store(&task->cancel, 1);
        task_wake(task);
    }
}

int32_t saq_task_park_timer(uint64_t handle) {
    saq_timer *timer = (saq_timer *)(uintptr_t)handle;
    if (!timer) {
        return 0;
    }
    saq_task *task = g_current_task;
    if (!task) {
        while (!saq_timer_ready(handle)) {
            struct timespec pause;
            pause.tv_sec = 0;
            pause.tv_nsec = 1000000L;
            nanosleep(&pause, NULL);
        }
        return 0;
    }
    pthread_mutex_lock(&g_timer_lock);
    if (atomic_load(&task->cancel)) {
        pthread_mutex_unlock(&g_timer_lock);
        return 1;
    }
    if (timer->expired || !timer->active) {
        pthread_mutex_unlock(&g_timer_lock);
        return 0;
    }
    pthread_mutex_lock(&task->wait_lock);
    if (task->wait_parked == 2) {
        task->wait_parked = 0;
        pthread_mutex_unlock(&task->wait_lock);
        pthread_mutex_unlock(&g_timer_lock);
        return 0;
    }
    task->wait_parked = 1;
    pthread_mutex_unlock(&task->wait_lock);
    timer->waiter = task;
    g_timer_parks += 1;
    pthread_mutex_unlock(&g_timer_lock);
    return 1;
}

void saq_timer_cancel_waiters(saq_task *task) {
    if (!task) {
        return;
    }
    saq_timer *free_list[64];
    size_t free_count = 0;
    pthread_mutex_lock(&g_timer_lock);
    size_t index = 0;
    while (index < g_timer_len) {
        saq_timer *timer = g_timers[index];
        if (timer->waiter == task || timer->owner == task) {
            timer->waiter = NULL;
            timer->owner = NULL;
            timer->active = 0;
            saq_timer_remove(index);
            if (free_count < sizeof(free_list) / sizeof(free_list[0])) {
                free_list[free_count++] = timer;
            } else {
                free(timer);
            }
            continue;
        }
        index += 1;
    }
    pthread_mutex_unlock(&g_timer_lock);
    for (size_t i = 0; i < free_count; i++) {
        free(free_list[i]);
    }
}

static void *saq_timer_thread_main(void *argument) {
    (void)argument;
    for (;;) {
        pthread_mutex_lock(&g_timer_lock);
        if (atomic_load(&g_timer_thread_stop)) {
            pthread_mutex_unlock(&g_timer_lock);
            break;
        }
        if (g_timer_len == 0) {
            pthread_cond_wait(&g_timer_cond, &g_timer_lock);
            pthread_mutex_unlock(&g_timer_lock);
            continue;
        }
        int64_t now = saq_timer_now_ns();
        if (g_timers[0]->deadline_ns > now) {
            int64_t delta = g_timers[0]->deadline_ns - now;
            struct timespec deadline;
            clock_gettime(CLOCK_REALTIME, &deadline);
            deadline.tv_sec += (time_t)(delta / 1000000000LL);
            deadline.tv_nsec += (long)(delta % 1000000000LL);
            if (deadline.tv_nsec >= 1000000000L) {
                deadline.tv_nsec -= 1000000000L;
                deadline.tv_sec += 1;
            }
            pthread_cond_timedwait(&g_timer_cond, &g_timer_lock, &deadline);
            pthread_mutex_unlock(&g_timer_lock);
            continue;
        }
        saq_timer *timer = g_timers[0];
        saq_timer_remove(0);
        timer->active = 0;
        timer->expired = 1;
        g_timer_expired += 1;
        saq_task *waiter = timer->waiter;
        saq_task *cancel = timer->cancel_task;
        timer->waiter = NULL;
        timer->cancel_task = NULL;
        if (waiter) {
            g_timer_wakes += 1;
        }
        pthread_mutex_unlock(&g_timer_lock);
        if (waiter) {
            task_wake(waiter);
        }
        if (cancel) {
            atomic_store(&cancel->cancel, 1);
            task_wake(cancel);
            task_release(cancel);
        }
    }
    return NULL;
}

static void saq_timer_thread_start(void) {
    if (g_timer_thread_started) {
        return;
    }
    atomic_store(&g_timer_thread_stop, 0);
    if (pthread_create(&g_timer_thread, NULL, saq_timer_thread_main, NULL) == 0) {
        g_timer_thread_started = 1;
    }
}

static void saq_timer_thread_shutdown(void) {
    if (!g_timer_thread_started) {
        return;
    }
    atomic_store(&g_timer_thread_stop, 1);
    pthread_mutex_lock(&g_timer_lock);
    pthread_cond_broadcast(&g_timer_cond);
    pthread_mutex_unlock(&g_timer_lock);
    pthread_join(g_timer_thread, NULL);
    g_timer_thread_started = 0;
}

int32_t saq_timer_active_count(void) {
    pthread_mutex_lock(&g_timer_lock);
    int32_t count = (int32_t)g_timer_len;
    pthread_mutex_unlock(&g_timer_lock);
    return count;
}

int64_t saq_timer_created_count(void) {
    pthread_mutex_lock(&g_timer_lock);
    int64_t count = g_timer_created;
    pthread_mutex_unlock(&g_timer_lock);
    return count;
}

int64_t saq_timer_expired_count(void) {
    pthread_mutex_lock(&g_timer_lock);
    int64_t count = g_timer_expired;
    pthread_mutex_unlock(&g_timer_lock);
    return count;
}

int64_t saq_timer_park_count(void) {
    pthread_mutex_lock(&g_timer_lock);
    int64_t count = g_timer_parks;
    pthread_mutex_unlock(&g_timer_lock);
    return count;
}

int64_t saq_timer_wake_count(void) {
    pthread_mutex_lock(&g_timer_lock);
    int64_t count = g_timer_wakes;
    pthread_mutex_unlock(&g_timer_lock);
    return count;
}

int64_t saq_timer_next_ns(void) {
    pthread_mutex_lock(&g_timer_lock);
    if (g_timer_len == 0) {
        pthread_mutex_unlock(&g_timer_lock);
        return -1;
    }
    int64_t remaining = g_timers[0]->deadline_ns - saq_timer_now_ns();
    if (remaining < 0) {
        remaining = 0;
    }
    pthread_mutex_unlock(&g_timer_lock);
    return remaining;
}

/* ------------------------------------------------------------------------- */
/* TCP: opaque nonblocking listener/stream handles for cooperative I/O.      */
/* ------------------------------------------------------------------------- */

#define SAQ_TCP_BUFFER 4096

typedef struct {
    int fd;
    int port;
} saq_tcp_listener;

typedef struct {
    int fd;
    int state; /* 0 connecting, 1 connected, -1 failed */
    size_t line_len;
    char line[SAQ_TCP_BUFFER];
    char line_history[4][SAQ_TCP_BUFFER];
    int line_next;
    int line_ready;
    size_t out_off;
    size_t out_len;
    char out[SAQ_TCP_BUFFER];
    size_t byte_out_off;
    size_t byte_out_len;
    unsigned char *byte_out;
    size_t byte_out_cap;
    int eof;
} saq_tcp_stream;

static int saq_tcp_set_nonblocking(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) {
        return -1;
    }
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static void saq_tcp_no_sigpipe(int fd) {
#ifdef SO_NOSIGPIPE
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
#else
    (void)fd;
#endif
}

uint64_t saq_tcp_listener_new(const char *host, int32_t port) {
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_PASSIVE;
    char service[16];
    snprintf(service, sizeof(service), "%d", (int)port);
    const char *node = (host && host[0]) ? host : NULL;
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(node, service, &hints, &addresses) != 0) {
        return 0;
    }
    int fd = -1;
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        fd = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (fd < 0) {
            continue;
        }
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
        if (bind(fd, address->ai_addr, address->ai_addrlen) == 0 && listen(fd, 128) == 0) {
            break;
        }
        close(fd);
        fd = -1;
    }
    freeaddrinfo(addresses);
    if (fd < 0 || saq_tcp_set_nonblocking(fd) != 0) {
        if (fd >= 0) {
            close(fd);
        }
        return 0;
    }
    saq_tcp_listener *listener = calloc(1, sizeof(*listener));
    if (!listener) {
        abort();
    }
    listener->fd = fd;
    struct sockaddr_storage local;
    socklen_t local_len = sizeof(local);
    if (getsockname(fd, (struct sockaddr *)&local, &local_len) == 0) {
        if (local.ss_family == AF_INET) {
            listener->port = ntohs(((struct sockaddr_in *)&local)->sin_port);
        } else if (local.ss_family == AF_INET6) {
            listener->port = ntohs(((struct sockaddr_in6 *)&local)->sin6_port);
        }
    }
    return (uint64_t)(uintptr_t)listener;
}

int32_t saq_tcp_listener_port(uint64_t handle) {
    saq_tcp_listener *listener = (saq_tcp_listener *)(uintptr_t)handle;
    return listener ? listener->port : 0;
}

uint64_t saq_tcp_listener_try_accept(uint64_t handle) {
    saq_tcp_listener *listener = (saq_tcp_listener *)(uintptr_t)handle;
    if (!listener || listener->fd < 0) {
        return 0;
    }
    for (;;) {
        int fd = accept(listener->fd, NULL, NULL);
        if (fd >= 0) {
            if (saq_tcp_set_nonblocking(fd) != 0) {
                close(fd);
                return 0;
            }
            saq_tcp_no_sigpipe(fd);
            saq_tcp_stream *stream = calloc(1, sizeof(*stream));
            if (!stream) {
                abort();
            }
            stream->fd = fd;
            stream->state = 1;
            return (uint64_t)(uintptr_t)stream;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return 0;
    }
}

void saq_tcp_listener_free(uint64_t handle) {
    saq_tcp_listener *listener = (saq_tcp_listener *)(uintptr_t)handle;
    if (!listener) {
        return;
    }
    if (listener->fd >= 0) {
        close(listener->fd);
    }
    free(listener);
}

uint64_t saq_tcp_connect_start(const char *host, int32_t port) {
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    char service[16];
    snprintf(service, sizeof(service), "%d", (int)port);
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(host && host[0] ? host : "127.0.0.1", service, &hints, &addresses) != 0) {
        return 0;
    }
    int fd = -1;
    int state = -1;
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        fd = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (fd < 0) {
            continue;
        }
        saq_tcp_no_sigpipe(fd);
        if (saq_tcp_set_nonblocking(fd) != 0) {
            close(fd);
            fd = -1;
            continue;
        }
        if (connect(fd, address->ai_addr, address->ai_addrlen) == 0) {
            state = 1;
            break;
        }
        if (errno == EINPROGRESS) {
            state = 0;
            break;
        }
        close(fd);
        fd = -1;
    }
    freeaddrinfo(addresses);
    if (fd < 0) {
        return 0;
    }
    saq_tcp_stream *stream = calloc(1, sizeof(*stream));
    if (!stream) {
        abort();
    }
    stream->fd = fd;
    stream->state = state;
    return (uint64_t)(uintptr_t)stream;
}

int32_t saq_tcp_connect_status(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream) {
        return -1;
    }
    if (stream->state == 1) {
        return 1;
    }
    if (stream->state < 0) {
        return -1;
    }
    struct pollfd poll_fd;
    poll_fd.fd = stream->fd;
    poll_fd.events = POLLOUT;
    poll_fd.revents = 0;
    int ready = poll(&poll_fd, 1, 0);
    if (ready == 0) {
        return 0;
    }
    if (ready < 0) {
        if (errno == EINTR) {
            return 0;
        }
        stream->state = -1;
        return -1;
    }
    int error = 0;
    socklen_t error_len = sizeof(error);
    if (getsockopt(stream->fd, SOL_SOCKET, SO_ERROR, &error, &error_len) != 0 || error != 0) {
        stream->state = -1;
        return -1;
    }
    stream->state = 1;
    return 1;
}

void saq_timer_sleep_ms(int32_t millis) {
    if (millis <= 0) {
        return;
    }
    if (millis > 3600000) {
        millis = 3600000;
    }
    struct timespec pause;
    pause.tv_sec = millis / 1000;
    pause.tv_nsec = (long)(millis % 1000) * 1000000L;
    while (nanosleep(&pause, &pause) != 0 && errno == EINTR) {
    }
}

static int32_t saq_stream_wait(uint64_t handle, int32_t millis, short events) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0 || stream->state < 0) {
        return -1;
    }
    struct pollfd descriptor;
    descriptor.fd = stream->fd;
    descriptor.events = events;
    descriptor.revents = 0;
    int result = poll(&descriptor, 1, millis < 0 ? -1 : millis);
    if (result < 0) {
        return errno == EINTR ? 0 : -1;
    }
    if (result == 0) {
        return 0;
    }
    return (descriptor.revents & (events | POLLHUP | POLLERR)) ? 1 : 0;
}

int32_t saq_tcp_stream_wait_readable(uint64_t handle, int32_t millis) {
    return saq_stream_wait(handle, millis, POLLIN);
}

int32_t saq_tcp_stream_wait_writable(uint64_t handle, int32_t millis) {
    return saq_stream_wait(handle, millis, POLLOUT);
}

static void saq_tcp_stream_save_line(saq_tcp_stream *stream, const char *line) {
    int slot = stream->line_next;
    snprintf(stream->line_history[slot], SAQ_TCP_BUFFER, "%s", line);
    stream->line_ready = slot;
    stream->line_next = (slot + 1) % 4;
}

static int32_t saq_tcp_stream_read_line(saq_tcp_stream *stream) {
    while (stream->line_len < sizeof(stream->line) - 1) {
        char byte = 0;
        ssize_t read_count = recv(stream->fd, &byte, 1, 0);
        if (read_count == 1) {
            if (byte == '\n') {
                stream->line[stream->line_len] = '\0';
                stream->line_len = 0;
                return 1;
            }
            if (byte != '\r') {
                stream->line[stream->line_len++] = byte;
            }
            continue;
        }
        if (read_count == 0) {
            stream->eof = 1;
            if (stream->line_len > 0) {
                stream->line[stream->line_len] = '\0';
                stream->line_len = 0;
                return 1;
            }
            return -1;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (stream->line_len > 0) {
                stream->line[stream->line_len] = '\0';
                stream->line_len = 0;
                return 1;
            }
            return 0;
        }
        return -1;
    }
    stream->line[stream->line_len] = '\0';
    stream->line_len = 0;
    return 1;
}

int32_t saq_tcp_stream_try_read_line(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0 || stream->state < 0) {
        return -1;
    }
    if (stream->eof) {
        return -1;
    }
    int32_t status = saq_tcp_stream_read_line(stream);
    if (status == 1) {
        saq_tcp_stream_save_line(stream, stream->line);
    }
    return status;
}

const char *saq_tcp_stream_line(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    return saq_retain_string(stream ? stream->line_history[stream->line_ready] : "");
}

int32_t saq_tcp_stream_flush(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0 || stream->state < 0) {
        return -1;
    }
    while (stream->out_off < stream->out_len) {
        ssize_t sent = send(stream->fd, stream->out + stream->out_off, stream->out_len - stream->out_off, 0);
        if (sent > 0) {
            stream->out_off += (size_t)sent;
            continue;
        }
        if (sent == 0) {
            return -1;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
    stream->out_off = 0;
    stream->out_len = 0;
    return 1;
}

int32_t saq_tcp_stream_write_line(uint64_t handle, const char *line) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0 || stream->state < 0) {
        return -1;
    }
    if (stream->out_off < stream->out_len) {
        return saq_tcp_stream_flush(handle);
    }
    size_t length = line ? strlen(line) : 0;
    if (length > sizeof(stream->out) - 1) {
        length = sizeof(stream->out) - 1;
    }
    if (length > 0) {
        memcpy(stream->out, line, length);
    }
    stream->out[length] = '\n';
    stream->out_len = length + 1;
    stream->out_off = 0;
    return saq_tcp_stream_flush(handle);
}

int32_t saq_tcp_stream_try_read_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!stream || stream->fd < 0 || stream->state < 0 || !buffer) {
        return -1;
    }
    if (stream->eof) {
        buffer->len = 0;
        return 2;
    }
    if (buffer->cap == 0 && !saq_byte_buf_ensure(buffer, 64)) {
        return -1;
    }
    for (;;) {
        ssize_t read_count = recv(stream->fd, buffer->data, buffer->cap, 0);
        if (read_count > 0) {
            buffer->len = (size_t)read_count;
            return 1;
        }
        if (read_count == 0) {
            stream->eof = 1;
            buffer->len = 0;
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

int32_t saq_tcp_stream_flush_bytes(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0 || stream->state < 0) {
        return -1;
    }
    while (stream->byte_out_off < stream->byte_out_len) {
        ssize_t sent = send(stream->fd, stream->byte_out + stream->byte_out_off,
                            stream->byte_out_len - stream->byte_out_off, 0);
        if (sent > 0) {
            stream->byte_out_off += (size_t)sent;
            continue;
        }
        if (sent == 0) {
            return -1;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
    stream->byte_out_off = 0;
    stream->byte_out_len = 0;
    return 1;
}

int32_t saq_tcp_stream_write_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!stream || stream->fd < 0 || stream->state < 0 || !buffer) {
        return -1;
    }
    if (stream->byte_out_off < stream->byte_out_len) {
        return saq_tcp_stream_flush_bytes(handle);
    }
    if (buffer->len > stream->byte_out_cap) {
        unsigned char *data = (unsigned char *)realloc(stream->byte_out, buffer->len);
        if (!data) {
            return -1;
        }
        stream->byte_out = data;
        stream->byte_out_cap = buffer->len;
    }
    if (buffer->len > 0) {
        memcpy(stream->byte_out, buffer->data, buffer->len);
    }
    stream->byte_out_len = buffer->len;
    stream->byte_out_off = 0;
    return saq_tcp_stream_flush_bytes(handle);
}

int32_t saq_tcp_stream_shutdown_write(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream || stream->fd < 0) {
        return -1;
    }
    return shutdown(stream->fd, SHUT_WR) == 0 ? 1 : -1;
}

void saq_tcp_stream_free(uint64_t handle) {
    saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
    if (!stream) {
        return;
    }
    if (stream->fd >= 0) {
        close(stream->fd);
    }
    free(stream->byte_out);
    free(stream);
}

int32_t saq_str_len(const char *value) {
    return value ? (int32_t)strlen(value) : 0;
}

int32_t saq_str_eq(const char *left, const char *right) {
    if (!left || !right) {
        return left == right ? 1 : 0;
    }
    return strcmp(left, right) == 0 ? 1 : 0;
}

/* ------------------------------------------------------------------------- */
/* UDP: opaque nonblocking datagram handles with line payloads.              */
/* ------------------------------------------------------------------------- */

typedef struct {
    int fd;
    int port;
    char line[SAQ_TCP_BUFFER];
    char host[64];
    int peer_port;
    char out[SAQ_TCP_BUFFER];
    size_t out_len;
    struct sockaddr_storage out_addr;
    socklen_t out_addr_len;
    int pending;
    unsigned char *byte_out;
    size_t byte_out_len;
    size_t byte_out_off;
    size_t byte_out_cap;
    struct sockaddr_storage byte_out_addr;
    socklen_t byte_out_addr_len;
    int byte_pending;
} saq_udp_socket;

uint64_t saq_udp_socket_new(const char *host, int32_t port) {
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_flags = AI_PASSIVE;
    char service[16];
    snprintf(service, sizeof(service), "%d", (int)port);
    const char *node = (host && host[0]) ? host : NULL;
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(node, service, &hints, &addresses) != 0) {
        return 0;
    }
    int fd = -1;
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        fd = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (fd < 0) {
            continue;
        }
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
        if (bind(fd, address->ai_addr, address->ai_addrlen) == 0) {
            break;
        }
        close(fd);
        fd = -1;
    }
    freeaddrinfo(addresses);
    if (fd < 0 || saq_tcp_set_nonblocking(fd) != 0) {
        if (fd >= 0) {
            close(fd);
        }
        return 0;
    }
    saq_udp_socket *socket_handle = calloc(1, sizeof(*socket_handle));
    if (!socket_handle) {
        abort();
    }
    socket_handle->fd = fd;
    struct sockaddr_storage local;
    socklen_t local_len = sizeof(local);
    if (getsockname(fd, (struct sockaddr *)&local, &local_len) == 0) {
        if (local.ss_family == AF_INET) {
            socket_handle->port = ntohs(((struct sockaddr_in *)&local)->sin_port);
        } else if (local.ss_family == AF_INET6) {
            socket_handle->port = ntohs(((struct sockaddr_in6 *)&local)->sin6_port);
        }
    }
    return (uint64_t)(uintptr_t)socket_handle;
}

int32_t saq_udp_socket_port(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    return socket_handle ? socket_handle->port : 0;
}

int32_t saq_udp_socket_try_recv(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    if (!socket_handle || socket_handle->fd < 0) {
        return -1;
    }
    for (;;) {
        struct sockaddr_storage peer;
        socklen_t peer_len = sizeof(peer);
        ssize_t received = recvfrom(socket_handle->fd, socket_handle->line,
                                    sizeof(socket_handle->line) - 1, 0,
                                    (struct sockaddr *)&peer, &peer_len);
        if (received >= 0) {
            socket_handle->line[received] = '\0';
            while (received > 0 &&
                   (socket_handle->line[received - 1] == '\n' ||
                    socket_handle->line[received - 1] == '\r')) {
                socket_handle->line[--received] = '\0';
            }
            socket_handle->host[0] = '\0';
            socket_handle->peer_port = 0;
            if (getnameinfo((struct sockaddr *)&peer, peer_len,
                            socket_handle->host, sizeof(socket_handle->host),
                            NULL, 0, NI_NUMERICHOST) == 0) {
                if (peer.ss_family == AF_INET) {
                    socket_handle->peer_port = ntohs(((struct sockaddr_in *)&peer)->sin_port);
                } else if (peer.ss_family == AF_INET6) {
                    socket_handle->peer_port = ntohs(((struct sockaddr_in6 *)&peer)->sin6_port);
                }
            }
            return 1;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

const char *saq_udp_socket_line(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    return saq_retain_string(socket_handle ? socket_handle->line : "");
}

const char *saq_udp_socket_peer_host(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    return saq_retain_string(socket_handle ? socket_handle->host : "");
}

int32_t saq_udp_socket_peer_port(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    return socket_handle ? socket_handle->peer_port : 0;
}

int32_t saq_udp_socket_flush(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    if (!socket_handle || socket_handle->fd < 0) {
        return -1;
    }
    if (!socket_handle->pending) {
        return 1;
    }
    for (;;) {
        ssize_t sent = sendto(socket_handle->fd, socket_handle->out,
                              socket_handle->out_len, 0,
                              (struct sockaddr *)&socket_handle->out_addr,
                              socket_handle->out_addr_len);
        if (sent == (ssize_t)socket_handle->out_len) {
            socket_handle->pending = 0;
            socket_handle->out_len = 0;
            return 1;
        }
        if (sent < 0 && errno == EINTR) {
            continue;
        }
        if (sent < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return 0;
        }
        socket_handle->pending = 0;
        socket_handle->out_len = 0;
        return -1;
    }
}

int32_t saq_udp_socket_send_to(uint64_t handle, const char *host, int32_t port, const char *line) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    if (!socket_handle || socket_handle->fd < 0) {
        return -1;
    }
    if (socket_handle->pending) {
        return saq_udp_socket_flush(handle);
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    char service[16];
    snprintf(service, sizeof(service), "%d", (int)port);
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(host && host[0] ? host : "127.0.0.1", service, &hints, &addresses) != 0) {
        return -1;
    }
    int32_t status = -1;
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        if (address->ai_addrlen > sizeof(socket_handle->out_addr)) {
            continue;
        }
        size_t length = line ? strlen(line) : 0;
        if (length >= sizeof(socket_handle->out)) {
            length = sizeof(socket_handle->out) - 1;
        }
        if (length > 0) {
            memcpy(socket_handle->out, line, length);
        }
        socket_handle->out_len = length;
        memcpy(&socket_handle->out_addr, address->ai_addr, address->ai_addrlen);
        socket_handle->out_addr_len = address->ai_addrlen;
        socket_handle->pending = 1;
        status = saq_udp_socket_flush(handle);
        break;
    }
    freeaddrinfo(addresses);
    return status;
}


int32_t saq_udp_socket_try_recv_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!socket_handle || socket_handle->fd < 0 || !buffer) {
        return -1;
    }
    if (buffer->cap == 0 && !saq_byte_buf_ensure(buffer, SAQ_TCP_BUFFER)) {
        return -1;
    }
    for (;;) {
        struct sockaddr_storage peer;
        socklen_t peer_len = sizeof(peer);
        ssize_t received = recvfrom(socket_handle->fd, buffer->data, buffer->cap, 0,
                                    (struct sockaddr *)&peer, &peer_len);
        if (received >= 0) {
            buffer->len = (size_t)received;
            socket_handle->host[0] = '\0';
            socket_handle->peer_port = 0;
            if (getnameinfo((struct sockaddr *)&peer, peer_len,
                            socket_handle->host, sizeof(socket_handle->host),
                            NULL, 0, NI_NUMERICHOST) == 0) {
                if (peer.ss_family == AF_INET) {
                    socket_handle->peer_port = ntohs(((struct sockaddr_in *)&peer)->sin_port);
                } else if (peer.ss_family == AF_INET6) {
                    socket_handle->peer_port = ntohs(((struct sockaddr_in6 *)&peer)->sin6_port);
                }
            }
            return 1;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

int32_t saq_udp_socket_flush_bytes(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    if (!socket_handle || socket_handle->fd < 0) {
        return -1;
    }
    if (!socket_handle->byte_pending) {
        return 1;
    }
    for (;;) {
        ssize_t sent = sendto(socket_handle->fd, socket_handle->byte_out,
                              socket_handle->byte_out_len, 0,
                              (struct sockaddr *)&socket_handle->byte_out_addr,
                              socket_handle->byte_out_addr_len);
        if (sent == (ssize_t)socket_handle->byte_out_len) {
            socket_handle->byte_pending = 0;
            socket_handle->byte_out_len = 0;
            socket_handle->byte_out_off = 0;
            return 1;
        }
        if (sent < 0 && errno == EINTR) {
            continue;
        }
        if (sent < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return 0;
        }
        socket_handle->byte_pending = 0;
        socket_handle->byte_out_len = 0;
        socket_handle->byte_out_off = 0;
        return -1;
    }
}

int32_t saq_udp_socket_send_bytes_to(uint64_t handle, const char **host_ref, int32_t port,
                                     uint64_t buffer_handle) {
    /* FFI passes `&String` as a pointer to the string slot. */
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    const char *host = host_ref ? *host_ref : NULL;
    if (!socket_handle || socket_handle->fd < 0 || !buffer) {
        return -1;
    }
    if (socket_handle->byte_pending) {
        return saq_udp_socket_flush_bytes(handle);
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    char service[16];
    snprintf(service, sizeof(service), "%d", (int)port);
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(host && host[0] ? host : "127.0.0.1", service, &hints, &addresses) != 0) {
        return -1;
    }
    int32_t status = -1;
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        if (address->ai_addrlen > sizeof(socket_handle->byte_out_addr)) {
            continue;
        }
        if (buffer->len > socket_handle->byte_out_cap) {
            unsigned char *data = (unsigned char *)realloc(socket_handle->byte_out, buffer->len);
            if (!data) {
                continue;
            }
            socket_handle->byte_out = data;
            socket_handle->byte_out_cap = buffer->len;
        }
        if (buffer->len > 0) {
            memcpy(socket_handle->byte_out, buffer->data, buffer->len);
        }
        socket_handle->byte_out_len = buffer->len;
        socket_handle->byte_out_off = 0;
        memcpy(&socket_handle->byte_out_addr, address->ai_addr, address->ai_addrlen);
        socket_handle->byte_out_addr_len = address->ai_addrlen;
        socket_handle->byte_pending = 1;
        status = saq_udp_socket_flush_bytes(handle);
        break;
    }
    freeaddrinfo(addresses);
    return status;
}

void saq_udp_socket_free(uint64_t handle) {
    saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
    if (!socket_handle) {
        return;
    }
    if (socket_handle->fd >= 0) {
        close(socket_handle->fd);
    }
    free(socket_handle->byte_out);
    free(socket_handle);
}

/* ------------------------------------------------------------------------- */
/* Files: opaque handles with cooperative line reads/writes.                 */
/* ------------------------------------------------------------------------- */

typedef struct {
    int fd;
    int eof;
    size_t line_len;
    char line[SAQ_TCP_BUFFER];
    char line_history[4][SAQ_TCP_BUFFER];
    int line_next;
    int line_ready;
    size_t out_off;
    size_t out_len;
    char out[SAQ_TCP_BUFFER];
    size_t byte_out_off;
    size_t byte_out_len;
    unsigned char *byte_out;
    size_t byte_out_cap;
} saq_file;

uint64_t saq_file_open(const char *path, const char *mode) {
    if (!path || !mode) {
        return 0;
    }
    int flags = -1;
    if (strcmp(mode, "r") == 0) {
        flags = O_RDONLY;
    } else if (strcmp(mode, "w") == 0) {
        flags = O_WRONLY | O_CREAT | O_TRUNC;
    } else if (strcmp(mode, "a") == 0) {
        flags = O_WRONLY | O_CREAT | O_APPEND;
    }
    if (flags < 0) {
        return 0;
    }
    int fd = open(path, flags, 0644);
    if (fd < 0) {
        return 0;
    }
    saq_file *file = calloc(1, sizeof(*file));
    if (!file) {
        abort();
    }
    file->fd = fd;
    return (uint64_t)(uintptr_t)file;
}

static void saq_file_save_line(saq_file *file, const char *line) {
    int slot = file->line_next;
    snprintf(file->line_history[slot], SAQ_TCP_BUFFER, "%s", line);
    file->line_ready = slot;
    file->line_next = (slot + 1) % 4;
}

static int32_t saq_file_read_line(saq_file *file) {
    if (file->eof && file->line_len == 0) {
        return 2;
    }
    size_t budget = 256;
    while (budget-- > 0 && file->line_len < sizeof(file->line) - 1) {
        char byte = 0;
        ssize_t read_count = read(file->fd, &byte, 1);
        if (read_count == 1) {
            if (byte == '\n') {
                file->line[file->line_len] = '\0';
                file->line_len = 0;
                return 1;
            }
            if (byte != '\r') {
                file->line[file->line_len++] = byte;
            }
            continue;
        }
        if (read_count == 0) {
            file->eof = 1;
            if (file->line_len > 0) {
                file->line[file->line_len] = '\0';
                file->line_len = 0;
                return 1;
            }
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        return 2;
    }
    if (file->line_len >= sizeof(file->line) - 1) {
        file->line[file->line_len] = '\0';
        file->line_len = 0;
        return 1;
    }
    return 0;
}

int32_t saq_file_try_read_line(uint64_t handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    if (!file || file->fd < 0) {
        return 2;
    }
    int32_t status = saq_file_read_line(file);
    if (status == 1) {
        saq_file_save_line(file, file->line);
    }
    return status;
}

const char *saq_file_line(uint64_t handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    return saq_retain_string(file ? file->line_history[file->line_ready] : "");
}

int32_t saq_file_flush(uint64_t handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    if (!file || file->fd < 0) {
        return -1;
    }
    while (file->out_off < file->out_len) {
        ssize_t written = write(file->fd, file->out + file->out_off,
                                file->out_len - file->out_off);
        if (written > 0) {
            file->out_off += (size_t)written;
            continue;
        }
        if (written < 0 && errno == EINTR) {
            continue;
        }
        return -1;
    }
    file->out_off = 0;
    file->out_len = 0;
    return 1;
}

int32_t saq_file_write_line(uint64_t handle, const char *line) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    if (!file || file->fd < 0) {
        return -1;
    }
    if (file->out_off < file->out_len) {
        return saq_file_flush(handle);
    }
    size_t length = line ? strlen(line) : 0;
    if (length > sizeof(file->out) - 1) {
        length = sizeof(file->out) - 1;
    }
    if (length > 0) {
        memcpy(file->out, line, length);
    }
    file->out[length] = '\n';
    file->out_len = length + 1;
    file->out_off = 0;
    return saq_file_flush(handle);
}

int32_t saq_file_try_read_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!file || file->fd < 0 || !buffer) {
        return -1;
    }
    if (file->eof) {
        buffer->len = 0;
        return 2;
    }
    if (buffer->cap == 0 && !saq_byte_buf_ensure(buffer, SAQ_TCP_BUFFER)) {
        return -1;
    }
    for (;;) {
        ssize_t read_count = read(file->fd, buffer->data, buffer->cap);
        if (read_count > 0) {
            buffer->len = (size_t)read_count;
            return 1;
        }
        if (read_count == 0) {
            file->eof = 1;
            buffer->len = 0;
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

int32_t saq_file_flush_bytes(uint64_t handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    if (!file || file->fd < 0) {
        return -1;
    }
    while (file->byte_out_off < file->byte_out_len) {
        ssize_t written = write(file->fd, file->byte_out + file->byte_out_off,
                                file->byte_out_len - file->byte_out_off);
        if (written > 0) {
            file->byte_out_off += (size_t)written;
            continue;
        }
        if (written < 0 && errno == EINTR) {
            continue;
        }
        if (written < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return 0;
        }
        return -1;
    }
    file->byte_out_off = 0;
    file->byte_out_len = 0;
    return 1;
}

int32_t saq_file_write_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!file || file->fd < 0 || !buffer) {
        return -1;
    }
    if (file->byte_out_off < file->byte_out_len) {
        return saq_file_flush_bytes(handle);
    }
    if (buffer->len > file->byte_out_cap) {
        unsigned char *data = (unsigned char *)realloc(file->byte_out, buffer->len);
        if (!data) {
            return -1;
        }
        file->byte_out = data;
        file->byte_out_cap = buffer->len;
    }
    if (buffer->len > 0) {
        memcpy(file->byte_out, buffer->data, buffer->len);
    }
    file->byte_out_len = buffer->len;
    file->byte_out_off = 0;
    return saq_file_flush_bytes(handle);
}

void saq_file_free(uint64_t handle) {
    saq_file *file = (saq_file *)(uintptr_t)handle;
    if (!file) {
        return;
    }
    if (file->fd >= 0) {
        saq_file_flush(handle);
        saq_file_flush_bytes(handle);
        close(file->fd);
    }
    free(file->byte_out);
    free(file);
}

int32_t saq_fs_remove(const char *path) {
    if (!path) {
        return 0;
    }
    return unlink(path) == 0 ? 1 : 0;
}

int32_t saq_fs_exists(const char *path) {
    if (!path) {
        return 0;
    }
    return access(path, F_OK) == 0 ? 1 : 0;
}

/* ------------------------------------------------------------------------- */
/* JoinSetI32: dynamic task sets for variadic-by-collection join/select.     */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint64_t *items;
    size_t len;
    size_t cap;
    int joined;
    int selected;
} saq_joinset_i32;

uint64_t saq_joinset_i32_new(void) {
    saq_joinset_i32 *set = calloc(1, sizeof(*set));
    if (!set) {
        abort();
    }
    return (uint64_t)(uintptr_t)set;
}

void saq_joinset_i32_push(uint64_t handle, uint64_t task) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    if (!set || set->joined || set->selected) {
        return;
    }
    if (set->len == set->cap) {
        size_t cap = set->cap == 0 ? 4 : set->cap * 2;
        uint64_t *items = realloc(set->items, cap * sizeof(uint64_t));
        if (!items) {
            abort();
        }
        set->items = items;
        set->cap = cap;
    }
    set->items[set->len++] = task;
}

int32_t saq_joinset_i32_len(uint64_t handle) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    return set ? (int32_t)set->len : 0;
}

static void saq_joinset_i32_destroy_all(saq_joinset_i32 *set) {
    if (!set) {
        return;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (set->items[i]) {
            saq_task_destroy((void *)(uintptr_t)set->items[i]);
            set->items[i] = 0;
        }
    }
    set->len = 0;
}

int32_t saq_joinset_i32_try_sum_into(uint64_t handle, int32_t *out) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    if (!set || !out) {
        return 0;
    }
    if (set->joined) {
        return 1;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (!saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            return 0;
        }
    }
    int32_t sum = 0;
    for (size_t i = 0; i < set->len; i++) {
        sum += (int32_t)saq_task_try_result_i32((void *)(uintptr_t)set->items[i]);
    }
    saq_joinset_i32_destroy_all(set);
    set->joined = 1;
    *out = sum;
    return 1;
}

int32_t saq_joinset_i32_try_select_index_into(uint64_t handle, int32_t *out_value,
                                               int32_t *out_index) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    if (!set || !out_value || !out_index) {
        return 0;
    }
    if (set->selected) {
        return 0;
    }
    if (set->len == 0) {
        set->selected = 1;
        *out_value = -1;
        *out_index = -1;
        return 1;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            int32_t value = (int32_t)saq_task_try_result_i32((void *)(uintptr_t)set->items[i]);
            saq_joinset_i32_destroy_all(set);
            set->selected = 1;
            *out_value = value;
            *out_index = (int32_t)i;
            return 1;
        }
    }
    return 0;
}

int32_t saq_joinset_i32_try_select_into(uint64_t handle, int32_t *out) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    if (!set || !out) {
        return 0;
    }
    if (set->selected) {
        return 0;
    }
    if (set->len == 0) {
        set->selected = 1;
        *out = -1;
        return 1;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            int32_t value = (int32_t)saq_task_try_result_i32((void *)(uintptr_t)set->items[i]);
            saq_joinset_i32_destroy_all(set);
            set->selected = 1;
            *out = value;
            return 1;
        }
    }
    return 0;
}

void saq_joinset_i32_free(uint64_t handle) {
    saq_joinset_i32 *set = (saq_joinset_i32 *)(uintptr_t)handle;
    if (!set) {
        return;
    }
    if (!set->joined && !set->selected) {
        saq_joinset_i32_destroy_all(set);
    }
    free(set->items);
    free(set);
}

/* ------------------------------------------------------------------------- */
/* Generic JoinSet: dynamic handles, result copying is codegen-driven.       */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint64_t *items;
    size_t len;
    size_t cap;
    int selected;
} saq_generic_joinset;

uint64_t saq_joinset_generic_new(void) {
    saq_generic_joinset *set = calloc(1, sizeof(*set));
    if (!set) {
        abort();
    }
    return (uint64_t)(uintptr_t)set;
}

void saq_joinset_generic_push(uint64_t handle, uint64_t task) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    if (!set || set->selected) {
        return;
    }
    if (set->len == set->cap) {
        size_t cap = set->cap == 0 ? 4 : set->cap * 2;
        uint64_t *items = realloc(set->items, cap * sizeof(uint64_t));
        if (!items) {
            abort();
        }
        set->items = items;
        set->cap = cap;
    }
    set->items[set->len++] = task;
}

int32_t saq_joinset_generic_len(uint64_t handle) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    return set ? (int32_t)set->len : 0;
}

uint64_t saq_joinset_generic_take_done(uint64_t handle) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    if (!set || set->selected) {
        return 0;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            uint64_t task = set->items[i];
            set->items[i] = set->items[set->len - 1];
            set->len -= 1;
            return task;
        }
    }
    return 0;
}

uint64_t saq_joinset_generic_select_index_done(uint64_t handle, int32_t *out_index) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    if (!set || set->selected || !out_index) {
        return 0;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            uint64_t winner = set->items[i];
            *out_index = (int32_t)i;
            for (size_t j = 0; j < set->len; j++) {
                if (j != i) {
                    saq_task_destroy((void *)(uintptr_t)set->items[j]);
                }
            }
            set->len = 0;
            set->selected = 1;
            return winner;
        }
    }
    return 0;
}

uint64_t saq_joinset_generic_select_done(uint64_t handle) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    if (!set || set->selected) {
        return 0;
    }
    for (size_t i = 0; i < set->len; i++) {
        if (saq_task_is_done((void *)(uintptr_t)set->items[i])) {
            uint64_t winner = set->items[i];
            for (size_t j = 0; j < set->len; j++) {
                if (j != i) {
                    saq_task_destroy((void *)(uintptr_t)set->items[j]);
                }
            }
            set->len = 0;
            set->selected = 1;
            return winner;
        }
    }
    return 0;
}

void saq_joinset_generic_free(uint64_t handle) {
    saq_generic_joinset *set = (saq_generic_joinset *)(uintptr_t)handle;
    if (!set) {
        return;
    }
    if (!set->selected) {
        for (size_t i = 0; i < set->len; i++) {
            if (set->items[i]) {
                saq_task_destroy((void *)(uintptr_t)set->items[i]);
            }
        }
    }
    free(set->items);
    free(set);
}


/* ------------------------------------------------------------------------- */
/* Unix domain sockets: line-oriented listener/stream over AF_UNIX.          */
/* ------------------------------------------------------------------------- */

static int saq_unix_path_ok(const char *path, struct sockaddr_un *address) {
    if (!path) {
        return 0;
    }
    size_t length = strlen(path);
    if (length == 0 || length >= sizeof(address->sun_path)) {
        return 0;
    }
    memset(address, 0, sizeof(*address));
    address->sun_family = AF_UNIX;
    memcpy(address->sun_path, path, length + 1);
    return 1;
}

uint64_t saq_unix_listener_new(const char *path) {
    struct sockaddr_un address;
    if (!saq_unix_path_ok(path, &address)) {
        return 0;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return 0;
    }
    if (bind(fd, (struct sockaddr *)&address, sizeof(address)) != 0 ||
        listen(fd, 128) != 0 ||
        saq_tcp_set_nonblocking(fd) != 0) {
        close(fd);
        return 0;
    }
    saq_tcp_listener *listener = calloc(1, sizeof(*listener));
    if (!listener) {
        abort();
    }
    listener->fd = fd;
    return (uint64_t)(uintptr_t)listener;
}

uint64_t saq_unix_listener_try_accept(uint64_t handle) {
    return saq_tcp_listener_try_accept(handle);
}

void saq_unix_listener_free(uint64_t handle) {
    saq_tcp_listener_free(handle);
}

uint64_t saq_unix_connect_start(const char *path) {
    struct sockaddr_un address;
    if (!saq_unix_path_ok(path, &address)) {
        return 0;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return 0;
    }
    saq_tcp_no_sigpipe(fd);
    if (saq_tcp_set_nonblocking(fd) != 0) {
        close(fd);
        return 0;
    }
    int state = -1;
    if (connect(fd, (struct sockaddr *)&address, sizeof(address)) == 0) {
        state = 1;
    } else if (errno == EINPROGRESS) {
        state = 0;
    } else {
        close(fd);
        return 0;
    }
    saq_tcp_stream *stream = calloc(1, sizeof(*stream));
    if (!stream) {
        abort();
    }
    stream->fd = fd;
    stream->state = state;
    return (uint64_t)(uintptr_t)stream;
}

int32_t saq_unix_connect_status(uint64_t handle) {
    return saq_tcp_connect_status(handle);
}

int32_t saq_unix_stream_try_read_line(uint64_t handle) {
    return saq_tcp_stream_try_read_line(handle);
}

int32_t saq_unix_stream_wait_readable(uint64_t handle, int32_t millis) {
    return saq_tcp_stream_wait_readable(handle, millis);
}

int32_t saq_unix_stream_wait_writable(uint64_t handle, int32_t millis) {
    return saq_tcp_stream_wait_writable(handle, millis);
}

const char *saq_unix_stream_line(uint64_t handle) {
    return saq_tcp_stream_line(handle);
}

int32_t saq_unix_stream_write_line(uint64_t handle, const char *line) {
    return saq_tcp_stream_write_line(handle, line);
}

int32_t saq_unix_stream_flush(uint64_t handle) {
    return saq_tcp_stream_flush(handle);
}

int32_t saq_unix_stream_try_read_bytes(uint64_t handle, uint64_t buffer) {
    return saq_tcp_stream_try_read_bytes(handle, buffer);
}

int32_t saq_unix_stream_write_bytes(uint64_t handle, uint64_t buffer) {
    return saq_tcp_stream_write_bytes(handle, buffer);
}

int32_t saq_unix_stream_flush_bytes(uint64_t handle) {
    return saq_tcp_stream_flush_bytes(handle);
}

int32_t saq_unix_stream_shutdown_write(uint64_t handle) {
    return saq_tcp_stream_shutdown_write(handle);
}

void saq_unix_stream_free(uint64_t handle) {
    saq_tcp_stream_free(handle);
}

static int32_t saq_task_wait_io_core(int32_t kind, uint64_t handle, int64_t timeout_ns) {
    int fd = -1;
    short events = POLLIN;
    if (kind == 1 || kind == 2) {
        saq_tcp_stream *stream = (saq_tcp_stream *)(uintptr_t)handle;
        if (!stream || stream->fd < 0) {
            return 0;
        }
        fd = stream->fd;
        events = kind == 1 ? POLLIN : POLLOUT;
    } else if (kind == 6) {
        saq_tcp_listener *listener = (saq_tcp_listener *)(uintptr_t)handle;
        if (!listener || listener->fd < 0) {
            return 0;
        }
        fd = listener->fd;
        events = POLLIN;
    } else if (kind == 3 || kind == 4) {
        saq_udp_socket *socket_handle = (saq_udp_socket *)(uintptr_t)handle;
        if (!socket_handle || socket_handle->fd < 0) {
            return 0;
        }
        fd = socket_handle->fd;
        events = kind == 3 ? POLLIN : POLLOUT;
    } else if (kind == 5) {
        saq_mpsc_i32 *channel = (saq_mpsc_i32 *)(uintptr_t)handle;
        if (!channel || channel->wake_read < 0) {
            return 0;
        }
        if (g_current_task) {
            pthread_mutex_lock(&channel->lock);
            if (channel->head || channel->closed) {
                pthread_mutex_unlock(&channel->lock);
                return 0;
            }
            saq_io_drain(channel->wake_read);
            int32_t status = saq_reactor_register(channel->wake_read, POLLIN, kind, timeout_ns);
            pthread_mutex_unlock(&channel->lock);
            return status;
        }
        pthread_mutex_lock(&channel->lock);
        int ready = channel->head != NULL || channel->closed;
        if (!ready) {
            saq_io_drain(channel->wake_read);
        }
        pthread_mutex_unlock(&channel->lock);
        if (ready) {
            return 0;
        }
        return saq_reactor_register(channel->wake_read, POLLIN, kind, timeout_ns);
    } else {
        return 0;
    }
    if (fd < 0) {
        return 0;
    }
    struct pollfd poll_fd;
    poll_fd.fd = fd;
    poll_fd.events = events;
    poll_fd.revents = 0;
    if (poll(&poll_fd, 1, 0) > 0) {
        return 0;
    }
    return saq_reactor_register(fd, events, kind, timeout_ns);
}


/* ------------------------------------------------------------------------- */
/* Child processes: pipes + nonblocking stdio + waitpid.                     */
/* ------------------------------------------------------------------------- */

typedef struct saq_process_scope_entry {
    uint64_t handle;
    struct saq_process_scope_entry *next;
} saq_process_scope_entry;

struct saq_process_scope {
    saq_process_scope_entry *head;
    struct saq_process_scope *parent;
    atomic_int refs;
    atomic_int closed;
    pthread_mutex_t lock;
};

static void saq_process_scope_add(void *scope_handle, uint64_t handle);

static void saq_process_scope_retain(saq_process_scope *scope) {
    if (scope) {
        atomic_fetch_add(&scope->refs, 1);
    }
}

static void saq_process_scope_release(saq_process_scope *scope) {
    if (scope && atomic_fetch_sub(&scope->refs, 1) == 1) {
        pthread_mutex_destroy(&scope->lock);
        free(scope);
    }
}

typedef struct {
    pid_t pid;
    int stdin_fd;
    int stdout_fd;
    int stderr_fd;
    int is_pty;
    int reaped;
    int status;
    int term_signal;
    int exited;
    int refs;
    int user_freed;
    size_t line_len;
    char line[SAQ_TCP_BUFFER];
    char line_history[4][SAQ_TCP_BUFFER];
    int line_next;
    int line_ready;
    size_t out_off;
    size_t out_len;
    char out[SAQ_TCP_BUFFER];
    size_t byte_out_off;
    size_t byte_out_len;
    unsigned char *byte_out;
    size_t byte_out_cap;
    size_t err_len;
    char err_line[SAQ_TCP_BUFFER];
    char err_history[4][SAQ_TCP_BUFFER];
    int err_next;
    int err_ready;
} saq_process;

int32_t saq_task_wait_io(int32_t kind, uint64_t handle, int64_t timeout_ns) {
    int fd = -1;
    short events = POLLIN;
    if (kind == 7 || kind == 8) {
        saq_file *file = (saq_file *)(uintptr_t)handle;
        if (!file || file->fd < 0) {
            return 0;
        }
        fd = file->fd;
        events = kind == 7 ? POLLIN : POLLOUT;
    } else if (kind >= 9 && kind <= 11) {
        saq_process *process = (saq_process *)(uintptr_t)handle;
        if (!process) {
            return 0;
        }
        if (kind == 9) {
            fd = process->stdout_fd;
        } else if (kind == 10) {
            fd = process->stderr_fd;
        } else {
            fd = process->stdin_fd;
        }
        events = kind == 11 ? POLLOUT : POLLIN;
    } else {
        return saq_task_wait_io_core(kind, handle, timeout_ns);
    }
    if (fd < 0) {
        return 0;
    }
    struct pollfd poll_fd;
    poll_fd.fd = fd;
    poll_fd.events = events;
    poll_fd.revents = 0;
    if (poll(&poll_fd, 1, 0) > 0) {
        return 0;
    }
    return saq_reactor_register(fd, events, kind, timeout_ns);
}

static char **saq_process_argv(const char *program, const char *args) {
    size_t cap = 16;
    size_t count = 0;
    char **argv = malloc(cap * sizeof(char *));
    if (!argv) {
        abort();
    }
    size_t program_len = strlen(program);
    argv[count] = malloc(program_len + 1);
    if (!argv[count]) {
        abort();
    }
    memcpy(argv[count], program, program_len + 1);
    count += 1;
    const char *cursor = args ? args : "";
    while (*cursor) {
        while (*cursor == ' ' || *cursor == '\t' || *cursor == '\n') {
            cursor += 1;
        }
        if (!*cursor) {
            break;
        }
        const char *start = cursor;
        while (*cursor && *cursor != ' ' && *cursor != '\t' && *cursor != '\n') {
            cursor += 1;
        }
        size_t length = (size_t)(cursor - start);
        if (count + 1 >= cap) {
            cap *= 2;
            char **resized = realloc(argv, cap * sizeof(char *));
            if (!resized) {
                abort();
            }
            argv = resized;
        }
        argv[count] = malloc(length + 1);
        if (!argv[count]) {
            abort();
        }
        memcpy(argv[count], start, length);
        argv[count][length] = '\0';
        count += 1;
    }
    argv[count] = NULL;
    return argv;
}

static void saq_process_argv_free(char **argv) {
    if (!argv) {
        return;
    }
    for (size_t i = 0; argv[i]; i++) {
        free(argv[i]);
    }
    free(argv);
}

static char **saq_process_lines(const char *text) {
    size_t cap = 16;
    size_t count = 0;
    char **items = malloc(cap * sizeof(char *));
    if (!items) {
        abort();
    }
    const char *cursor = text ? text : "";
    while (*cursor) {
        const char *start = cursor;
        while (*cursor && *cursor != '\n') {
            cursor += 1;
        }
        size_t length = (size_t)(cursor - start);
        if (length > 0 && start[length - 1] == '\r') {
            length -= 1;
        }
        if (length > 0) {
            if (count + 1 >= cap) {
                cap *= 2;
                char **resized = realloc(items, cap * sizeof(char *));
                if (!resized) {
                    abort();
                }
                items = resized;
            }
            items[count] = malloc(length + 1);
            if (!items[count]) {
                abort();
            }
            memcpy(items[count], start, length);
            items[count][length] = '\0';
            count += 1;
        }
        if (*cursor == '\n') {
            cursor += 1;
        }
    }
    items[count] = NULL;
    return items;
}

typedef struct {
    unsigned char *data;
    size_t len;
    size_t cap;
} saq_process_vector;

uint64_t saq_process_vector_new(void) {
    saq_process_vector *vector = calloc(1, sizeof(*vector));
    if (!vector) {
        abort();
    }
    vector->cap = 64;
    vector->data = malloc(vector->cap);
    if (!vector->data) {
        abort();
    }
    return (uint64_t)(uintptr_t)vector;
}

int32_t saq_process_vector_push(uint64_t handle, const char *value) {
    saq_process_vector *vector = (saq_process_vector *)(uintptr_t)handle;
    if (!vector || !value) {
        return -1;
    }
    size_t length = strlen(value);
    if (length > 0xffffffffu) {
        return -1;
    }
    size_t needed = vector->len + 4 + length;
    if (needed > vector->cap) {
        size_t cap = vector->cap;
        while (cap < needed) {
            cap *= 2;
        }
        unsigned char *data = realloc(vector->data, cap);
        if (!data) {
            abort();
        }
        vector->data = data;
        vector->cap = cap;
    }
    uint32_t prefix = (uint32_t)length;
    memcpy(vector->data + vector->len, &prefix, 4);
    memcpy(vector->data + vector->len + 4, value, length);
    vector->len += 4 + length;
    return 1;
}

void saq_process_vector_free(uint64_t handle) {
    saq_process_vector *vector = (saq_process_vector *)(uintptr_t)handle;
    if (!vector) {
        return;
    }
    free(vector->data);
    free(vector);
}

static char **saq_process_vector_decode(uint64_t handle) {
    saq_process_vector *vector = (saq_process_vector *)(uintptr_t)handle;
    if (!vector) {
        return NULL;
    }
    size_t count = 0;
    size_t offset = 0;
    while (offset + 4 <= vector->len) {
        uint32_t length = 0;
        memcpy(&length, vector->data + offset, 4);
        offset += 4;
        if (offset + length > vector->len) {
            return NULL;
        }
        offset += length;
        count += 1;
    }
    if (offset != vector->len) {
        return NULL;
    }
    char **items = malloc((count + 1) * sizeof(char *));
    if (!items) {
        abort();
    }
    offset = 0;
    for (size_t index = 0; index < count; index++) {
        uint32_t length = 0;
        memcpy(&length, vector->data + offset, 4);
        offset += 4;
        items[index] = malloc((size_t)length + 1);
        if (!items[index]) {
            abort();
        }
        memcpy(items[index], vector->data + offset, length);
        items[index][length] = '\0';
        offset += length;
    }
    items[count] = NULL;
    return items;
}

static int saq_process_env_has_path(char **envp) {
    if (!envp) {
        return 0;
    }
    for (size_t index = 0; envp[index]; index++) {
        if (strncmp(envp[index], "PATH=", 5) == 0) {
            return 1;
        }
    }
    return 0;
}

static char **saq_process_env_with_path(char **envp) {
    if (!envp || saq_process_env_has_path(envp)) {
        return envp;
    }
    const char *path = getenv("PATH");
    if (!path) {
        return envp;
    }
    size_t count = 0;
    while (envp[count]) {
        count += 1;
    }
    char **resized = realloc(envp, (count + 2) * sizeof(char *));
    if (!resized) {
        abort();
    }
    size_t length = strlen(path) + 6;
    resized[count] = malloc(length);
    if (!resized[count]) {
        abort();
    }
    snprintf(resized[count], length, "PATH=%s", path);
    resized[count + 1] = NULL;
    return resized;
}

static uint64_t saq_process_spawn_common(const char *program, char **extra,
                                         size_t extra_count, const char *cwd,
                                         char **envp) {
    if (!program || !program[0]) {
        return 0;
    }
    int stdin_pipe[2];
    int stdout_pipe[2];
    int stderr_pipe[2];
    if (pipe(stdin_pipe) != 0) {
        return 0;
    }
    if (pipe(stdout_pipe) != 0) {
        close(stdin_pipe[0]);
        close(stdin_pipe[1]);
        return 0;
    }
    if (pipe(stderr_pipe) != 0) {
        close(stdin_pipe[0]);
        close(stdin_pipe[1]);
        close(stdout_pipe[0]);
        close(stdout_pipe[1]);
        return 0;
    }
    char **argv = malloc((extra_count + 2) * sizeof(char *));
    if (!argv) {
        abort();
    }
    argv[0] = (char *)program;
    for (size_t i = 0; i < extra_count; i++) {
        argv[i + 1] = extra[i];
    }
    argv[extra_count + 1] = NULL;
    pid_t pid = fork();
    if (pid < 0) {
        close(stdin_pipe[0]);
        close(stdin_pipe[1]);
        close(stdout_pipe[0]);
        close(stdout_pipe[1]);
        close(stderr_pipe[0]);
        close(stderr_pipe[1]);
        free(argv);
        return 0;
    }
    if (pid == 0) {
        setpgid(0, 0);
        close(stdin_pipe[1]);
        close(stdout_pipe[0]);
        close(stderr_pipe[0]);
        dup2(stdin_pipe[0], STDIN_FILENO);
        dup2(stdout_pipe[1], STDOUT_FILENO);
        dup2(stderr_pipe[1], STDERR_FILENO);
        close(stdin_pipe[0]);
        close(stdout_pipe[1]);
        close(stderr_pipe[1]);
        if (cwd && cwd[0] && chdir(cwd) != 0) {
            _exit(126);
        }
        if (envp) {
            execve(program, argv, envp);
        } else {
            execvp(program, argv);
        }
        _exit(127);
    }
    free(argv);
    setpgid(pid, pid);
    close(stdin_pipe[0]);
    close(stdout_pipe[1]);
    close(stderr_pipe[1]);
    saq_tcp_set_nonblocking(stdin_pipe[1]);
    saq_tcp_set_nonblocking(stdout_pipe[0]);
    saq_tcp_set_nonblocking(stderr_pipe[0]);
    saq_process *process = calloc(1, sizeof(*process));
    if (!process) {
        abort();
    }
    process->pid = pid;
    process->stdin_fd = stdin_pipe[1];
    process->stdout_fd = stdout_pipe[0];
    process->stderr_fd = stderr_pipe[0];
    process->refs = 1;
    uint64_t handle = (uint64_t)(uintptr_t)process;
    if (g_process_scope) {
        saq_process_scope_add(g_process_scope, handle);
    }
    return handle;
}

static uint64_t saq_process_spawn_pty_common(const char *program, char **extra,
                                              size_t extra_count, const char *cwd,
                                              char **envp) {
    if (!program || !program[0]) {
        return 0;
    }
    int master = posix_openpt(O_RDWR | O_NOCTTY);
    if (master < 0) {
        return 0;
    }
    if (grantpt(master) != 0 || unlockpt(master) != 0) {
        close(master);
        return 0;
    }
    char *slave_name = ptsname(master);
    if (!slave_name) {
        close(master);
        return 0;
    }
    int slave = open(slave_name, O_RDWR | O_NOCTTY);
    if (slave < 0) {
        close(master);
        return 0;
    }
    struct termios terminal;
    if (tcgetattr(slave, &terminal) == 0) {
        cfmakeraw(&terminal);
        tcsetattr(slave, TCSANOW, &terminal);
    }
    char **argv = malloc((extra_count + 2) * sizeof(char *));
    if (!argv) {
        abort();
    }
    argv[0] = (char *)program;
    for (size_t i = 0; i < extra_count; i++) {
        argv[i + 1] = extra[i];
    }
    argv[extra_count + 1] = NULL;
    pid_t pid = fork();
    if (pid < 0) {
        close(master);
        close(slave);
        free(argv);
        return 0;
    }
    if (pid == 0) {
        close(master);
        setsid();
        ioctl(slave, TIOCSCTTY, 0);
        dup2(slave, STDIN_FILENO);
        dup2(slave, STDOUT_FILENO);
        dup2(slave, STDERR_FILENO);
        if (slave > STDERR_FILENO) {
            close(slave);
        }
        if (cwd && cwd[0] && chdir(cwd) != 0) {
            _exit(126);
        }
        if (envp) {
            execve(program, argv, envp);
        } else {
            execvp(program, argv);
        }
        _exit(127);
    }
    free(argv);
    close(slave);
    saq_tcp_set_nonblocking(master);
    int write_fd = dup(master);
    if (write_fd < 0) {
        close(master);
        kill(pid, SIGKILL);
        waitpid(pid, NULL, 0);
        return 0;
    }
    saq_tcp_set_nonblocking(write_fd);
    saq_process *process = calloc(1, sizeof(*process));
    if (!process) {
        abort();
    }
    process->pid = pid;
    process->stdin_fd = write_fd;
    process->stdout_fd = master;
    process->stderr_fd = -1;
    process->is_pty = 1;
    process->refs = 1;
    uint64_t handle = (uint64_t)(uintptr_t)process;
    if (g_process_scope) {
        saq_process_scope_add(g_process_scope, handle);
    }
    return handle;
}

uint64_t saq_process_spawn_pty(const char *program, const char *args) {
    char **parsed = saq_process_argv(program, args);
    size_t count = 0;
    while (parsed[count]) {
        count += 1;
    }
    uint64_t handle = saq_process_spawn_pty_common(
        program, parsed + 1, count > 0 ? count - 1 : 0, NULL, NULL);
    saq_process_argv_free(parsed);
    return handle;
}

uint64_t saq_process_spawn_pty_argv(const char *program, const char *args,
                                    const char *cwd, const char *env) {
    char **extra = saq_process_lines(args);
    size_t count = 0;
    while (extra[count]) {
        count += 1;
    }
    char **envp = NULL;
    if (env && env[0]) {
        envp = saq_process_env_with_path(saq_process_lines(env));
    }
    uint64_t handle = saq_process_spawn_pty_common(program, extra, count, cwd, envp);
    saq_process_argv_free(extra);
    saq_process_argv_free(envp);
    return handle;
}

int32_t saq_process_signal(uint64_t handle, int32_t sig) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->reaped || process->pid <= 0 || sig < 0) {
        return 0;
    }
    return kill(process->pid, sig) == 0 ? 1 : 0;
}

int32_t saq_process_is_pty(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    return process && process->is_pty ? 1 : 0;
}

int32_t saq_process_set_pty_size(uint64_t handle, int32_t rows, int32_t cols) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || !process->is_pty || process->stdout_fd < 0) {
        return 0;
    }
    if (rows <= 0 || cols <= 0 || rows > 65535 || cols > 65535) {
        return 0;
    }
    struct winsize size;
    memset(&size, 0, sizeof(size));
    size.ws_row = (unsigned short)rows;
    size.ws_col = (unsigned short)cols;
    if (ioctl(process->stdout_fd, TIOCSWINSZ, &size) != 0) {
        return 0;
    }
    if (process->pid > 0 && getpgid(process->pid) == process->pid) {
        kill(-process->pid, SIGWINCH);
    }
    return 1;
}

int32_t saq_process_pty_rows(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || !process->is_pty || process->stdout_fd < 0) {
        return -1;
    }
    struct winsize size;
    memset(&size, 0, sizeof(size));
    if (ioctl(process->stdout_fd, TIOCGWINSZ, &size) != 0) {
        return -1;
    }
    return (int32_t)size.ws_row;
}

int32_t saq_process_pty_cols(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || !process->is_pty || process->stdout_fd < 0) {
        return -1;
    }
    struct winsize size;
    memset(&size, 0, sizeof(size));
    if (ioctl(process->stdout_fd, TIOCGWINSZ, &size) != 0) {
        return -1;
    }
    return (int32_t)size.ws_col;
}

int32_t saq_process_signal_group(uint64_t handle, int32_t sig) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->reaped || process->pid <= 0 || sig < 0) {
        return 0;
    }
    if (getpgid(process->pid) != process->pid) {
        return 0;
    }
    return kill(-process->pid, sig) == 0 ? 1 : 0;
}

uint64_t saq_process_spawn(const char *program, const char *args) {
    char **parsed = saq_process_argv(program, args);
    size_t count = 0;
    while (parsed[count]) {
        count += 1;
    }
    uint64_t handle = saq_process_spawn_common(
        program, parsed + 1, count > 0 ? count - 1 : 0, NULL, NULL);
    saq_process_argv_free(parsed);
    return handle;
}

uint64_t saq_process_spawn_argv(const char *program, const char *args,
                                const char *cwd, const char *env) {
    char **extra = saq_process_lines(args);
    size_t count = 0;
    while (extra[count]) {
        count += 1;
    }
    char **envp = NULL;
    if (env && env[0]) {
        envp = saq_process_env_with_path(saq_process_lines(env));
    }
    uint64_t handle = saq_process_spawn_common(program, extra, count, cwd, envp);
    saq_process_argv_free(extra);
    saq_process_argv_free(envp);
    return handle;
}

uint64_t saq_process_spawn_vectors(const char *program, uint64_t argv_vector,
                                   const char *cwd, uint64_t env_vector) {
    char **extra = saq_process_vector_decode(argv_vector);
    size_t count = 0;
    if (extra) {
        while (extra[count]) {
            count += 1;
        }
    }
    char **envp = NULL;
    if (env_vector) {
        envp = saq_process_env_with_path(saq_process_vector_decode(env_vector));
    }
    uint64_t handle = saq_process_spawn_common(program, extra, count, cwd, envp);
    saq_process_argv_free(extra);
    saq_process_argv_free(envp);
    return handle;
}

int32_t saq_process_pid(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    return process ? (int32_t)process->pid : 0;
}

static void saq_process_save_line(char history[4][SAQ_TCP_BUFFER], int *next,
                                  int *ready, const char *line) {
    int slot = *next;
    snprintf(history[slot], SAQ_TCP_BUFFER, "%s", line);
    *ready = slot;
    *next = (slot + 1) % 4;
}

static int32_t saq_process_read_line(int fd, char *buffer, size_t *length,
                                     size_t capacity) {
    if (fd < 0) {
        return 2;
    }
    size_t budget = 256;
    while (budget-- > 0 && *length < capacity - 1) {
        char byte = 0;
        ssize_t read_count = read(fd, &byte, 1);
        if (read_count == 1) {
            if (byte == '\n') {
                buffer[*length] = '\0';
                *length = 0;
                return 1;
            }
            if (byte != '\r') {
                buffer[(*length)++] = byte;
            }
            continue;
        }
        if (read_count == 0) {
            if (*length > 0) {
                buffer[*length] = '\0';
                *length = 0;
                return 1;
            }
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (*length > 0) {
                buffer[*length] = '\0';
                *length = 0;
                return 1;
            }
            return 0;
        }
        return 2;
    }
    if (*length >= capacity - 1) {
        buffer[*length] = '\0';
        *length = 0;
        return 1;
    }
    return 0;
}

int32_t saq_process_try_read_line(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return 2;
    }
    int32_t status = saq_process_read_line(process->stdout_fd, process->line,
                                           &process->line_len, sizeof(process->line));
    if (status == 1) {
        saq_process_save_line(process->line_history, &process->line_next,
                              &process->line_ready, process->line);
    }
    return status;
}

int32_t saq_process_try_read_stderr_line(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return 2;
    }
    int32_t status = saq_process_read_line(process->stderr_fd, process->err_line,
                                           &process->err_len, sizeof(process->err_line));
    if (status == 1) {
        saq_process_save_line(process->err_history, &process->err_next,
                              &process->err_ready, process->err_line);
    }
    return status;
}

const char *saq_process_stderr_line(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    return saq_retain_string(process ? process->err_history[process->err_ready] : "");
}

const char *saq_process_line(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    return saq_retain_string(process ? process->line_history[process->line_ready] : "");
}

int32_t saq_process_flush(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->stdin_fd < 0) {
        return -1;
    }
    while (process->out_off < process->out_len) {
        ssize_t written = write(process->stdin_fd, process->out + process->out_off,
                                process->out_len - process->out_off);
        if (written > 0) {
            process->out_off += (size_t)written;
            continue;
        }
        if (written < 0 && errno == EINTR) {
            continue;
        }
        if (written < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return 0;
        }
        return -1;
    }
    process->out_off = 0;
    process->out_len = 0;
    return 1;
}

int32_t saq_process_write_line(uint64_t handle, const char *line) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->stdin_fd < 0) {
        return -1;
    }
    if (process->out_off < process->out_len) {
        return saq_process_flush(handle);
    }
    size_t length = line ? strlen(line) : 0;
    if (length > sizeof(process->out) - 1) {
        length = sizeof(process->out) - 1;
    }
    if (length > 0) {
        memcpy(process->out, line, length);
    }
    process->out[length] = '\n';
    process->out_len = length + 1;
    process->out_off = 0;
    return saq_process_flush(handle);
}

int32_t saq_process_try_read_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!process || process->stdout_fd < 0 || !buffer) {
        return -1;
    }
    if (buffer->cap == 0 && !saq_byte_buf_ensure(buffer, SAQ_TCP_BUFFER)) {
        return -1;
    }
    for (;;) {
        ssize_t read_count = read(process->stdout_fd, buffer->data, buffer->cap);
        if (read_count > 0) {
            buffer->len = (size_t)read_count;
            return 1;
        }
        if (read_count == 0) {
            buffer->len = 0;
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

int32_t saq_process_try_read_stderr_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!process || process->stderr_fd < 0 || !buffer) {
        return -1;
    }
    if (buffer->cap == 0 && !saq_byte_buf_ensure(buffer, SAQ_TCP_BUFFER)) {
        return -1;
    }
    for (;;) {
        ssize_t read_count = read(process->stderr_fd, buffer->data, buffer->cap);
        if (read_count > 0) {
            buffer->len = (size_t)read_count;
            return 1;
        }
        if (read_count == 0) {
            buffer->len = 0;
            return 2;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

int32_t saq_process_flush_bytes(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->stdin_fd < 0) {
        return -1;
    }
    while (process->byte_out_off < process->byte_out_len) {
        ssize_t written = write(process->stdin_fd, process->byte_out + process->byte_out_off,
                                process->byte_out_len - process->byte_out_off);
        if (written > 0) {
            process->byte_out_off += (size_t)written;
            continue;
        }
        if (written < 0 && errno == EINTR) {
            continue;
        }
        if (written < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return 0;
        }
        return -1;
    }
    process->byte_out_off = 0;
    process->byte_out_len = 0;
    return 1;
}

int32_t saq_process_write_bytes(uint64_t handle, uint64_t buffer_handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    saq_byte_buf *buffer = (saq_byte_buf *)(uintptr_t)buffer_handle;
    if (!process || process->stdin_fd < 0 || !buffer) {
        return -1;
    }
    if (process->byte_out_off < process->byte_out_len) {
        return saq_process_flush_bytes(handle);
    }
    if (buffer->len > process->byte_out_cap) {
        unsigned char *data = (unsigned char *)realloc(process->byte_out, buffer->len);
        if (!data) {
            return -1;
        }
        process->byte_out = data;
        process->byte_out_cap = buffer->len;
    }
    if (buffer->len > 0) {
        memcpy(process->byte_out, buffer->data, buffer->len);
    }
    process->byte_out_len = buffer->len;
    process->byte_out_off = 0;
    return saq_process_flush_bytes(handle);
}

void saq_process_close_stdin(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return;
    }
    if (process->stdin_fd >= 0) {
        close(process->stdin_fd);
        process->stdin_fd = -1;
    }
}

static int saq_process_try_reap(saq_process *process, int block) {
    if (!process) {
        return -1;
    }
    if (process->reaped) {
        return 1;
    }
    int status = 0;
    pid_t result = waitpid(process->pid, &status, block ? 0 : WNOHANG);
    if (result == 0) {
        return 0;
    }
    if (result < 0) {
        return -1;
    }
    process->reaped = 1;
    process->term_signal = 0;
    process->exited = 0;
    if (WIFEXITED(status)) {
        process->status = WEXITSTATUS(status);
        process->exited = 1;
    } else if (WIFSIGNALED(status)) {
        process->status = 128 + WTERMSIG(status);
        process->term_signal = WTERMSIG(status);
    } else {
        process->status = -1;
    }
    return 1;
}

int32_t saq_process_try_wait_into(uint64_t handle, int32_t *out) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || !out) {
        return 0;
    }
    int reaped = saq_process_try_reap(process, 0);
    if (reaped == 1) {
        *out = process->status;
        return 1;
    }
    return reaped < 0 ? -1 : 0;
}

int32_t saq_process_cancel(uint64_t handle, int32_t grace_ms) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    if (process->reaped) {
        return process->status;
    }
    if (process->pid > 0) {
        kill(process->pid, SIGTERM);
    }
    int waited = 0;
    int grace = grace_ms > 0 ? grace_ms : 0;
    while (waited < grace) {
        int step = grace - waited < 10 ? grace - waited : 10;
        struct timespec pause = {0, (long)step * 1000000L};
        nanosleep(&pause, NULL);
        waited += step;
        if (saq_process_try_reap(process, 0) != 0) {
            return process->reaped ? process->status : -1;
        }
    }
    if (process->pid > 0 && !process->reaped) {
        kill(process->pid, SIGKILL);
    }
    saq_process_try_reap(process, 1);
    return process->reaped ? process->status : -1;
}

int32_t saq_process_kill(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    if (!process->reaped && process->pid > 0) {
        kill(process->pid, SIGKILL);
    }
    saq_process_try_reap(process, 1);
    return process->reaped ? process->status : -1;
}

int32_t saq_process_exit_code(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    saq_process_try_reap(process, 0);
    if (!process->reaped || !process->exited || process->term_signal != 0) {
        return -1;
    }
    return process->status;
}

int32_t saq_process_termination_signal(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    saq_process_try_reap(process, 0);
    if (!process->reaped) {
        return -1;
    }
    return process->term_signal;
}

int32_t saq_process_is_running(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process) {
        return 0;
    }
    if (saq_process_try_reap(process, 0) == 0) {
        return 1;
    }
    return 0;
}

void saq_process_free(uint64_t handle) {
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!process || process->user_freed) {
        return;
    }
    process->user_freed = 1;
    if (process->stdin_fd >= 0) {
        close(process->stdin_fd);
        process->stdin_fd = -1;
    }
    if (process->stdout_fd >= 0) {
        close(process->stdout_fd);
        process->stdout_fd = -1;
    }
    if (process->stderr_fd >= 0) {
        close(process->stderr_fd);
        process->stderr_fd = -1;
    }
    if (--process->refs == 0) {
        if (!process->reaped) {
            if (process->pid > 0) {
                kill(process->pid, SIGTERM);
            }
            saq_process_try_reap(process, 1);
        }
        free(process->byte_out);
        free(process);
    }
}

/* ------------------------------------------------------------------------- */
/* Structured process scopes: every child spawned in the block is terminated */
/* and reaped at block exit.                                                  */
/* ------------------------------------------------------------------------- */

void *saq_process_scope_begin(void) {
    saq_process_scope *scope = calloc(1, sizeof(*scope));
    if (!scope) {
        abort();
    }
    scope->parent = g_process_scope;
    atomic_init(&scope->refs, 1);
    atomic_init(&scope->closed, 0);
    pthread_mutex_init(&scope->lock, NULL);
    g_process_scope = scope;
    return scope;
}

void saq_process_scope_add(void *scope_handle, uint64_t handle) {
    saq_process_scope *scope = (saq_process_scope *)scope_handle;
    saq_process *process = (saq_process *)(uintptr_t)handle;
    if (!scope || !process) {
        return;
    }
    pthread_mutex_lock(&scope->lock);
    if (atomic_load(&scope->closed)) {
        pthread_mutex_unlock(&scope->lock);
        saq_process_cancel(handle, 50);
        return;
    }
    saq_process_scope_entry *entry = calloc(1, sizeof(*entry));
    if (!entry) {
        abort();
    }
    process->refs += 1;
    entry->handle = handle;
    entry->next = scope->head;
    scope->head = entry;
    pthread_mutex_unlock(&scope->lock);
}

void saq_process_scope_end(void *scope_handle) {
    saq_process_scope *scope = (saq_process_scope *)scope_handle;
    if (!scope) {
        return;
    }
    pthread_mutex_lock(&scope->lock);
    if (atomic_load(&scope->closed)) {
        pthread_mutex_unlock(&scope->lock);
        return;
    }
    atomic_store(&scope->closed, 1);
    if (g_process_scope == scope) {
        g_process_scope = scope->parent;
    }
    saq_process_scope_entry *entry = scope->head;
    scope->head = NULL;
    pthread_mutex_unlock(&scope->lock);
    while (entry) {
        saq_process_scope_entry *next = entry->next;
        saq_process *process = (saq_process *)(uintptr_t)entry->handle;
        if (process && !process->reaped) {
            saq_process_cancel(entry->handle, 250);
        }
        if (process && --process->refs == 0) {
            if (!process->reaped) {
                if (process->pid > 0) {
                    kill(process->pid, SIGKILL);
                }
                saq_process_try_reap(process, 1);
            }
            free(process);
        }
        free(entry);
        entry = next;
    }
    saq_process_scope_release(scope);
}

/* ------------------------------------------------------------------------- */
/* Semaphore: runtime-backed i64 counting semaphore with permit handles.     */
/* ------------------------------------------------------------------------- */

typedef struct {
    pthread_mutex_t lock;
    int64_t count;
} saq_semaphore;

uint64_t saq_semaphore_new(int64_t count) {
    saq_semaphore *sem = calloc(1, sizeof(*sem));
    if (!sem) {
        abort();
    }
    pthread_mutex_init(&sem->lock, NULL);
    sem->count = count < 0 ? 0 : count;
    return (uint64_t)(uintptr_t)sem;
}

int32_t saq_semaphore_try_acquire(uint64_t handle) {
    saq_semaphore *sem = (saq_semaphore *)(uintptr_t)handle;
    if (!sem) {
        return 0;
    }
    pthread_mutex_lock(&sem->lock);
    int32_t acquired = 0;
    if (sem->count > 0) {
        sem->count -= 1;
        acquired = 1;
    }
    pthread_mutex_unlock(&sem->lock);
    return acquired;
}

void saq_semaphore_release(uint64_t handle) {
    saq_semaphore *sem = (saq_semaphore *)(uintptr_t)handle;
    if (!sem) {
        return;
    }
    pthread_mutex_lock(&sem->lock);
    sem->count += 1;
    pthread_mutex_unlock(&sem->lock);
}

int64_t saq_semaphore_available(uint64_t handle) {
    saq_semaphore *sem = (saq_semaphore *)(uintptr_t)handle;
    if (!sem) {
        return 0;
    }
    pthread_mutex_lock(&sem->lock);
    int64_t count = sem->count;
    pthread_mutex_unlock(&sem->lock);
    return count;
}

void saq_semaphore_free(uint64_t handle) {
    saq_semaphore *sem = (saq_semaphore *)(uintptr_t)handle;
    if (!sem) {
        return;
    }
    pthread_mutex_destroy(&sem->lock);
    free(sem);
}
