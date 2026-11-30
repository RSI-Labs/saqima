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

#define SAQ_MAX_WORKERS 16
#define SAQ_QUEUE_CAPACITY 4096

typedef struct saq_task saq_task;

struct saq_task {
    void *state;
    int (*poll)(void *);
    void *(*result)(void *);
    void (*destroy)(void *);
    atomic_int cancel;
    atomic_int done;
    atomic_int destroyed;
    atomic_int refs;
    pthread_mutex_t lock;
    pthread_cond_t done_cond;
    saq_task *all_next;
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
static saq_task *g_all_tasks;

static __thread int g_worker_index = -1;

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

static void task_run_on_worker(saq_task *task) {
    if (atomic_load(&task->cancel)) {
        task_finish(task);
        return;
    }
    int status = task->poll(task->state);
    if (status == 1 || atomic_load(&task->cancel)) {
        task_finish(task);
        return;
    }
    if (atomic_load(&g_stopping)) {
        task_finish(task);
        return;
    }
    /* Requeue at the front/tail and let another worker steal it. */
    task_enqueue(task);
    sched_yield();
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
    const char *override = getenv("SAQ_WORKERS");
    if (override && atoi(override) > 0) {
        hw = atoi(override);
        if (hw < 2) {
            hw = 2;
        }
        if (hw > SAQ_MAX_WORKERS) {
            hw = SAQ_MAX_WORKERS;
        }
    }
    g_worker_count = (int)hw;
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
    atomic_init(&task->cancel, 0);
    atomic_init(&task->done, 0);
    atomic_init(&task->destroyed, 0);
    atomic_init(&task->refs, 1);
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

static void task_wait_done(saq_task *task) {
    pthread_mutex_lock(&task->lock);
    while (!atomic_load(&task->done)) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
}

static void task_release(saq_task *task) {
    if (atomic_fetch_sub(&task->refs, 1) != 1) {
        return;
    }
    if (atomic_exchange(&task->destroyed, 1) == 0) {
        if (task->destroy) {
            task->destroy(task->state);
        }
        atomic_fetch_add(&g_dropped, 1);
    }
    task_unlink(task);
    pthread_mutex_destroy(&task->lock);
    pthread_cond_destroy(&task->done_cond);
    free(task);
}

void saq_task_retain(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (task) {
        atomic_fetch_add(&task->refs, 1);
    }
}

void saq_task_destroy(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (!task) {
        return;
    }
    atomic_store(&task->cancel, 1);
    task_wait_done(task);
    task_release(task);
}

typedef struct saq_scope_entry {
    saq_task *task;
    struct saq_scope_entry *next;
} saq_scope_entry;

typedef struct {
    saq_scope_entry *head;
} saq_scope;

void *saq_scope_begin(void) {
    saq_scope *scope = calloc(1, sizeof(saq_scope));
    if (!scope) {
        exit(106);
    }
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

void saq_scope_end(void *handle) {
    saq_scope *scope = (saq_scope *)handle;
    if (!scope) {
        return;
    }
    saq_scope_entry *entry = scope->head;
    while (entry) {
        saq_scope_entry *next = entry->next;
        task_wait_done(entry->task);
        task_release(entry->task);
        free(entry);
        entry = next;
    }
    free(scope);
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
    for (saq_task *task = g_all_tasks; task; task = task->all_next) {
        if (!atomic_load(&task->done)) {
            task_finish(task);
        }
        if (atomic_exchange(&task->destroyed, 1) == 0) {
            if (task->destroy) {
                task->destroy(task->state);
            }
            atomic_fetch_add(&g_dropped, 1);
            dropped += 1;
        }
    }
    pthread_mutex_unlock(&g_all_lock);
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
} saq_mpsc_i32;

uint64_t saq_mpsc_i32_new(void) {
    saq_mpsc_i32 *channel = calloc(1, sizeof(*channel));
    if (!channel) {
        abort();
    }
    pthread_mutex_init(&channel->lock, NULL);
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
    free(channel);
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
