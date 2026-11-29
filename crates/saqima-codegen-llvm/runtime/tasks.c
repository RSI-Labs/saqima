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

void saq_task_destroy(void *handle) {
    saq_task *task = (saq_task *)handle;
    if (!task) {
        return;
    }
    atomic_store(&task->cancel, 1);
    pthread_mutex_lock(&task->lock);
    while (!atomic_load(&task->done)) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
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
