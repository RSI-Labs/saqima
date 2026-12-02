/*
 * Windows CRT runtime subset for synchronous Saqima programs.
 *
 * Async task/process/network services remain POSIX-only; this file supplies
 * panics, allocator state and executor lifecycle symbols so sync programs and
 * catch/panic code can link against the MinGW CRT and run on Windows.
 */
#include <setjmp.h>
#include <stdint.h>
#include <winsock2.h>
#include <ws2tcpip.h>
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


/* ------------------------------------------------------------------------- */
/* Minimal Windows async executor.                                           */
/* ------------------------------------------------------------------------- */

#include <pthread.h>
#include <windows.h>

#define SAQ_WIN_QUEUE_CAPACITY 4096
#define SAQ_WIN_MAX_WORKERS 8

typedef struct saq_task {
    void *state;
    int (*poll)(void *);
    void *(*result)(void *);
    void (*destroy)(void *);
    int cancel;
    int done;
    int destroyed;
    int refs;
    pthread_mutex_t lock;
    pthread_cond_t done_cond;
    struct saq_task *next;
} saq_task;

static pthread_mutex_t g_queue_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_queue_cond = PTHREAD_COND_INITIALIZER;
static pthread_mutex_t g_all_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_t g_workers[SAQ_WIN_MAX_WORKERS];
static int g_worker_count;
static int g_started;
static int g_stopping;
static int g_active;
static int g_dropped;
static saq_task *g_queue[SAQ_WIN_QUEUE_CAPACITY];
static int g_queue_head;
static int g_queue_tail;
static saq_task *g_all_tasks;

static void enqueue_task(saq_task *task) {
    pthread_mutex_lock(&g_queue_lock);
    if (g_queue_tail < SAQ_WIN_QUEUE_CAPACITY) {
        g_queue[g_queue_tail++] = task;
        pthread_cond_signal(&g_queue_cond);
    } else {
        fprintf(stderr, "saqima Windows executor queue overflow\n");
        exit(110);
    }
    pthread_mutex_unlock(&g_queue_lock);
}

static saq_task *dequeue_task(void) {
    pthread_mutex_lock(&g_queue_lock);
    while (g_queue_head == g_queue_tail && !g_stopping) {
        pthread_cond_wait(&g_queue_cond, &g_queue_lock);
    }
    saq_task *task = NULL;
    if (g_queue_head < g_queue_tail) {
        task = g_queue[g_queue_head++];
        if (g_queue_head == g_queue_tail) {
            g_queue_head = 0;
            g_queue_tail = 0;
        }
    }
    pthread_mutex_unlock(&g_queue_lock);
    return task;
}

static void finish_task(saq_task *task) {
    if (!task->done) {
        task->done = 1;
        g_active -= 1;
        pthread_mutex_lock(&task->lock);
        pthread_cond_broadcast(&task->done_cond);
        pthread_mutex_unlock(&task->lock);
    }
}

static void *worker_main(void *argument) {
    (void)argument;
    for (;;) {
        saq_task *task = dequeue_task();
        if (!task) {
            if (g_stopping) {
                break;
            }
            continue;
        }
        if (task->cancel) {
            finish_task(task);
            continue;
        }
        int status = task->poll(task->state);
        if (status == 0) {
            enqueue_task(task);
            SwitchToThread();
        } else if (status == 1 || task->cancel || g_stopping) {
            finish_task(task);
        } else {
            fprintf(stderr, "panic: %s\n", "async task failed");
            fflush(stderr);
            finish_task(task);
        }
    }
    return NULL;
}

static void ensure_executor_started(void) {
    pthread_mutex_lock(&g_all_lock);
    if (g_started || g_stopping) {
        pthread_mutex_unlock(&g_all_lock);
        return;
    }
    const char *override = getenv("SAQ_WORKERS");
    int workers = 2;
    if (override && atoi(override) > 0) {
        workers = atoi(override);
    }
    if (workers < 1) {
        workers = 1;
    }
    if (workers > SAQ_WIN_MAX_WORKERS) {
        workers = SAQ_WIN_MAX_WORKERS;
    }
    g_worker_count = workers;
    for (int i = 0; i < workers; i++) {
        if (pthread_create(&g_workers[i], NULL, worker_main, NULL) != 0) {
            fprintf(stderr, "saqima executor could not start worker\n");
            exit(108);
        }
    }
    g_started = 1;
    pthread_mutex_unlock(&g_all_lock);
}

void *saq_task_spawn(void *state, void *poll, void *result, void *destroy) {
    ensure_executor_started();
    saq_task *task = calloc(1, sizeof(*task));
    if (!task) {
        exit(106);
    }
    task->state = state;
    task->poll = (int (*)(void *))poll;
    task->result = (void *(*)(void *))result;
    task->destroy = (void (*)(void *))destroy;
    task->refs = 1;
    pthread_mutex_init(&task->lock, NULL);
    pthread_cond_init(&task->done_cond, NULL);
    pthread_mutex_lock(&g_all_lock);
    task->next = g_all_tasks;
    g_all_tasks = task;
    pthread_mutex_unlock(&g_all_lock);
    g_active += 1;
    enqueue_task(task);
    return task;
}

void *saq_task_join(void *handle) {
    saq_task *task = handle;
    if (!task) {
        return NULL;
    }
    pthread_mutex_lock(&task->lock);
    while (!task->done) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
    return task->state;
}

void *saq_task_result_fn(void *handle) {
    saq_task *task = handle;
    return task ? (void *)task->result : NULL;
}

int32_t saq_task_is_done(void *handle) {
    saq_task *task = handle;
    return task ? task->done : 1;
}

int64_t saq_task_try_result_i32(void *handle) {
    saq_task *task = handle;
    if (!task || !task->done) {
        return -1;
    }
    void *value = task->result ? task->result(task->state) : NULL;
    return (int64_t)(uint32_t)(uintptr_t)value;
}

void saq_task_retain(void *handle) {
    saq_task *task = handle;
    if (task) {
        task->refs += 1;
    }
}

static void release_task(saq_task *task) {
    task->refs -= 1;
    if (task->refs > 0) {
        return;
    }
    if (!task->destroyed) {
        task->destroyed = 1;
        if (task->destroy) {
            task->destroy(task->state);
        }
        g_dropped += 1;
    }
    pthread_mutex_lock(&g_all_lock);
    saq_task **cursor = &g_all_tasks;
    while (*cursor) {
        if (*cursor == task) {
            *cursor = task->next;
            break;
        }
        cursor = &(*cursor)->next;
    }
    pthread_mutex_unlock(&g_all_lock);
    pthread_mutex_destroy(&task->lock);
    pthread_cond_destroy(&task->done_cond);
    free(task);
}

void saq_task_destroy(void *handle) {
    saq_task *task = handle;
    if (!task) {
        return;
    }
    task->cancel = 1;
    if (!task->done) {
        enqueue_task(task);
    }
    pthread_mutex_lock(&task->lock);
    while (!task->done) {
        pthread_cond_wait(&task->done_cond, &task->lock);
    }
    pthread_mutex_unlock(&task->lock);
    release_task(task);
}

int saq_panic_guard_async_i32(void *task, int (*poll)(void *),
                             int (*result)(void *)) {
    jmp_buf environment;
    jmp_buf *previous = g_panic_jump;
    g_panic_jump = &environment;
    if (setjmp(environment) == 0) {
        while (poll(task) != 1) {
            SwitchToThread();
        }
        int value = result ? result(task) : 0;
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
            SwitchToThread();
        }
        g_panic_jump = previous;
        return 0;
    }
    g_panic_jump = previous;
    return 101;
}

void *saq_scope_begin(void) { return NULL; }
void saq_scope_add(void *handle, void *task) { (void)handle; (void)task; }
void saq_scope_cancel(void *handle) { (void)handle; }
void saq_scope_end(void *handle) { (void)handle; }

int32_t saq_executor_workers(void) { return g_worker_count; }
int32_t saq_executor_pending(void) { return g_active; }
int32_t saq_executor_dropped(void) { return g_dropped; }

int32_t saq_executor_shutdown(void) {
    if (!g_started || g_stopping) {
        return 0;
    }
    g_stopping = 1;
    pthread_mutex_lock(&g_queue_lock);
    pthread_cond_broadcast(&g_queue_cond);
    pthread_mutex_unlock(&g_queue_lock);
    for (int i = 0; i < g_worker_count; i++) {
        pthread_join(g_workers[i], NULL);
    }
    pthread_mutex_lock(&g_all_lock);
    saq_task *task = g_all_tasks;
    while (task) {
        if (!task->done) {
            finish_task(task);
        }
        task = task->next;
    }
    pthread_mutex_unlock(&g_all_lock);
    return 0;
}

int32_t saq_timer_park_timer(uint64_t handle) { (void)handle; return -1; }
int32_t saq_task_wait_io(int32_t kind, uint64_t handle, int64_t timeout_ns) {
    (void)kind; (void)handle; (void)timeout_ns;
    return -1;
}
void saq_timer_sleep_ms(int32_t millis) { Sleep((DWORD)(millis < 0 ? 0 : millis)); }

/* ------------------------------------------------------------------------- */
/* Minimal Windows process runtime.                                          */
/* ------------------------------------------------------------------------- */

typedef struct {
    PROCESS_INFORMATION info;
    HANDLE stdin_write;
    HANDLE stdout_read;
    HANDLE stderr_read;
    int running;
    int exit_code;
    char line[8192];
    size_t line_len;
    char err_line[8192];
    size_t err_len;
    char out[8192];
    size_t out_len;
} saq_win_process;

static int make_pipe(HANDLE *read_end, HANDLE *write_end) {
    SECURITY_ATTRIBUTES attributes;
    attributes.nLength = sizeof(attributes);
    attributes.lpSecurityDescriptor = NULL;
    attributes.bInheritHandle = TRUE;
    return CreatePipe(read_end, write_end, &attributes, 0) ? 1 : 0;
}

uint64_t saq_process_spawn(const char *program, const char *args) {
    if (!program) {
        return 0;
    }
    size_t length = strlen(program) + (args ? strlen(args) : 0) + 2;
    char *command = (char *)malloc(length);
    if (!command) {
        return 0;
    }
    snprintf(command, length, "%s%s%s", program, args ? " " : "", args ? args : "");
    HANDLE stdin_read = NULL, stdin_write = NULL;
    HANDLE stdout_read = NULL, stdout_write = NULL;
    HANDLE stderr_read = NULL, stderr_write = NULL;
    if (!make_pipe(&stdin_read, &stdin_write) ||
        !make_pipe(&stdout_read, &stdout_write) ||
        !make_pipe(&stderr_read, &stderr_write)) {
        free(command);
        return 0;
    }
    SetHandleInformation(stdin_write, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(stdout_read, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(stderr_read, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOA startup;
    memset(&startup, 0, sizeof(startup));
    startup.cb = sizeof(startup);
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = stdin_read;
    startup.hStdOutput = stdout_write;
    startup.hStdError = stderr_write;
    saq_win_process *process = (saq_win_process *)calloc(1, sizeof(*process));
    if (!process) {
        free(command);
        return 0;
    }
    BOOL created = CreateProcessA(NULL, command, NULL, NULL, TRUE, 0, NULL, NULL,
                                  &startup, &process->info);
    free(command);
    CloseHandle(stdin_read);
    CloseHandle(stdout_write);
    CloseHandle(stderr_write);
    if (!created) {
        CloseHandle(stdin_write);
        CloseHandle(stdout_read);
        CloseHandle(stderr_read);
        free(process);
        return 0;
    }
    CloseHandle(process->info.hThread);
    process->stdin_write = stdin_write;
    process->stdout_read = stdout_read;
    process->stderr_read = stderr_read;
    process->running = 1;
    return (uint64_t)(uintptr_t)process;
}

uint64_t saq_process_spawn_argv(const char *program, const char *args,
                                uint64_t argv) {
    (void)argv;
    return saq_process_spawn(program, args);
}

uint64_t saq_process_spawn_vectors(const char *program, uint64_t argv,
                                   uint64_t envp, const char *args) {
    (void)argv;
    (void)envp;
    return saq_process_spawn(program, args);
}

int32_t saq_process_pid(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    return process ? (int32_t)GetProcessId(process->info.hProcess) : -1;
}

static int32_t read_pipe_line(HANDLE pipe, char *buffer, size_t *length,
                              size_t capacity, int *eof) {
    for (;;) {
        if (memchr(buffer, '\n', *length)) {
            return 1;
        }
        DWORD available = 0;
        if (!PeekNamedPipe(pipe, NULL, 0, NULL, &available, NULL)) {
            if (eof) {
                *eof = 1;
            }
            return *length > 0 ? 1 : 0;
        }
        if (available == 0) {
            return *length > 0 ? 1 : 0;
        }
        DWORD want = (DWORD)(capacity - 1 - *length);
        if (available < want) {
            want = available;
        }
        if (want == 0) {
            return 1;
        }
        DWORD read = 0;
        if (!ReadFile(pipe, buffer + *length, want, &read, NULL) || read == 0) {
            if (eof) {
                *eof = 1;
            }
            return *length > 0 ? 1 : 0;
        }
        *length += read;
        buffer[*length] = '\0';
    }
}

static const char *pipe_line(char *buffer, size_t length) {
    buffer[length] = '\0';
    char *newline = strchr(buffer, '\n');
    if (newline) {
        *newline = '\0';
        if (newline > buffer && newline[-1] == '\r') {
            newline[-1] = '\0';
        }
    }
    size_t trimmed = strlen(buffer);
    while (trimmed > 0 && (buffer[trimmed - 1] == ' ' || buffer[trimmed - 1] == '\t')) {
        buffer[--trimmed] = '\0';
    }
    return buffer;
}

static int process_update_exit(saq_win_process *process) {
    if (!process->running) {
        return 1;
    }
    if (WaitForSingleObject(process->info.hProcess, 0) == WAIT_OBJECT_0) {
        DWORD code = 0;
        GetExitCodeProcess(process->info.hProcess, &code);
        process->exit_code = (int32_t)code;
        process->running = 0;
        return 1;
    }
    return 0;
}

int32_t saq_process_try_read_line(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process || !process->stdout_read) {
        return -1;
    }
    int eof = 0;
    int32_t status = read_pipe_line(process->stdout_read, process->line,
                                    &process->line_len, sizeof(process->line), &eof);
    if (status == 1) {
        pipe_line(process->line, process->line_len);
        process->line_len = 0;
    }
    if (status == 0 && (eof || process_update_exit(process))) {
        return -1;
    }
    return status;
}

int32_t saq_process_try_read_stderr_line(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process || !process->stderr_read) {
        return -1;
    }
    int eof = 0;
    int32_t status = read_pipe_line(process->stderr_read, process->err_line,
                                    &process->err_len, sizeof(process->err_line), &eof);
    if (status == 1) {
        pipe_line(process->err_line, process->err_len);
        process->err_len = 0;
    }
    if (status == 0 && (eof || process_update_exit(process))) {
        return -1;
    }
    return status;
}

const char *saq_process_stderr_line(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    return process ? process->err_line : "";
}

const char *saq_process_line(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    return process ? process->line : "";
}

int32_t saq_process_flush(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process || !process->stdin_write || process->out_len == 0) {
        return process ? 0 : -1;
    }
    DWORD written = 0;
    if (!WriteFile(process->stdin_write, process->out, (DWORD)process->out_len,
                   &written, NULL) || written != process->out_len) {
        return -1;
    }
    process->out_len = 0;
    return 0;
}

int32_t saq_process_write_line(uint64_t handle, const char *line) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process || !process->stdin_write) {
        return -1;
    }
    size_t length = line ? strlen(line) : 0;
    if (length > sizeof(process->out) - 1) {
        length = sizeof(process->out) - 1;
    }
    if (length) {
        memcpy(process->out, line, length);
    }
    process->out[length] = '\n';
    process->out_len = length + 1;
    return saq_process_flush(handle);
}

int32_t saq_process_try_read_bytes(uint64_t handle, uint64_t buffer) {
    (void)handle;
    (void)buffer;
    return -1;
}
int32_t saq_process_try_read_stderr_bytes(uint64_t handle, uint64_t buffer) {
    (void)handle;
    (void)buffer;
    return -1;
}
int32_t saq_process_flush_bytes(uint64_t handle) { return saq_process_flush(handle); }
int32_t saq_process_write_bytes(uint64_t handle, uint64_t buffer) {
    (void)handle;
    (void)buffer;
    return -1;
}
void saq_process_close_stdin(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (process && process->stdin_write) {
        CloseHandle(process->stdin_write);
        process->stdin_write = NULL;
    }
}

int32_t saq_process_try_wait_into(uint64_t handle, int32_t *out) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    if (!process->running) {
        if (out) {
            *out = process->exit_code;
        }
        return 1;
    }
    if (WaitForSingleObject(process->info.hProcess, 0) == WAIT_OBJECT_0) {
        DWORD code = 0;
        GetExitCodeProcess(process->info.hProcess, &code);
        process->exit_code = (int32_t)code;
        process->running = 0;
        if (out) {
            *out = process->exit_code;
        }
        return 1;
    }
    return 0;
}

int32_t saq_process_cancel(uint64_t handle, int32_t grace_ms) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    if (grace_ms > 0) {
        if (WaitForSingleObject(process->info.hProcess, (DWORD)grace_ms) == WAIT_OBJECT_0) {
            DWORD code = 0;
            GetExitCodeProcess(process->info.hProcess, &code);
            process->exit_code = (int32_t)code;
            process->running = 0;
            return 0;
        }
    }
    return TerminateProcess(process->info.hProcess, 1) ? 0 : -1;
}

int32_t saq_process_kill(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    return TerminateProcess(process->info.hProcess, 1) ? 0 : -1;
}

int32_t saq_process_exit_code(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return -1;
    }
    if (process->running) {
        DWORD code = 0;
        if (!GetExitCodeProcess(process->info.hProcess, &code) ||
            code == STILL_ACTIVE) {
            return -1;
        }
        process->exit_code = (int32_t)code;
        process->running = 0;
    }
    return process->exit_code;
}

int32_t saq_process_termination_signal(uint64_t handle) { (void)handle; return 0; }

int32_t saq_process_is_running(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return 0;
    }
    if (process->running &&
        WaitForSingleObject(process->info.hProcess, 0) == WAIT_OBJECT_0) {
        DWORD code = 0;
        GetExitCodeProcess(process->info.hProcess, &code);
        process->exit_code = (int32_t)code;
        process->running = 0;
    }
    return process->running;
}

void saq_process_free(uint64_t handle) {
    saq_win_process *process = (saq_win_process *)(uintptr_t)handle;
    if (!process) {
        return;
    }
    if (process->stdin_write) {
        CloseHandle(process->stdin_write);
    }
    if (process->stdout_read) {
        CloseHandle(process->stdout_read);
    }
    if (process->stderr_read) {
        CloseHandle(process->stderr_read);
    }
    CloseHandle(process->info.hProcess);
    free(process);
}

void *saq_process_scope_begin(void) { return NULL; }
void saq_process_scope_add(void *scope, uint64_t handle) { (void)scope; (void)handle; }
void saq_process_scope_end(void *scope) { (void)scope; }

/* ------------------------------------------------------------------------- */
/* Minimal Windows TCP runtime.                                              */
/* ------------------------------------------------------------------------- */

typedef struct {
    SOCKET socket;
} saq_win_listener;

typedef struct {
    SOCKET socket;
    int state;
    char line[8192];
    size_t line_len;
} saq_win_stream;

static int g_winsock_started;

static void ensure_winsock(void) {
    if (!g_winsock_started) {
        WSADATA data;
        if (WSAStartup(MAKEWORD(2, 2), &data) == 0) {
            g_winsock_started = 1;
        }
    }
}

static int set_nonblocking(SOCKET socket) {
    u_long mode = 1;
    return ioctlsocket(socket, FIONBIO, &mode) == 0;
}

uint64_t saq_tcp_listener_new(const char *host, int32_t port) {
    ensure_winsock();
    struct addrinfo hints;
    struct addrinfo *result = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_PASSIVE;
    char port_text[16];
    snprintf(port_text, sizeof(port_text), "%d", port);
    if (getaddrinfo(host && *host ? host : "127.0.0.1", port_text, &hints, &result) != 0) {
        return 0;
    }
    SOCKET socket_handle = INVALID_SOCKET;
    for (struct addrinfo *entry = result; entry; entry = entry->ai_next) {
        socket_handle = socket(entry->ai_family, entry->ai_socktype, entry->ai_protocol);
        if (socket_handle == INVALID_SOCKET) {
            continue;
        }
        if (bind(socket_handle, entry->ai_addr, (int)entry->ai_addrlen) == 0 &&
            listen(socket_handle, 128) == 0 &&
            set_nonblocking(socket_handle)) {
            break;
        }
        closesocket(socket_handle);
        socket_handle = INVALID_SOCKET;
    }
    freeaddrinfo(result);
    if (socket_handle == INVALID_SOCKET) {
        return 0;
    }
    saq_win_listener *listener = (saq_win_listener *)calloc(1, sizeof(*listener));
    if (!listener) {
        closesocket(socket_handle);
        return 0;
    }
    listener->socket = socket_handle;
    return (uint64_t)(uintptr_t)listener;
}

int32_t saq_tcp_listener_port(uint64_t handle) {
    saq_win_listener *listener = (saq_win_listener *)(uintptr_t)handle;
    if (!listener) {
        return -1;
    }
    struct sockaddr_in address;
    int length = sizeof(address);
    if (getsockname(listener->socket, (struct sockaddr *)&address, &length) != 0) {
        return -1;
    }
    return (int32_t)ntohs(address.sin_port);
}

uint64_t saq_tcp_listener_try_accept(uint64_t handle) {
    saq_win_listener *listener = (saq_win_listener *)(uintptr_t)handle;
    if (!listener) {
        return 0;
    }
    SOCKET accepted = accept(listener->socket, NULL, NULL);
    if (accepted == INVALID_SOCKET) {
        return 0;
    }
    if (!set_nonblocking(accepted)) {
        closesocket(accepted);
        return 0;
    }
    saq_win_stream *stream = (saq_win_stream *)calloc(1, sizeof(*stream));
    if (!stream) {
        closesocket(accepted);
        return 0;
    }
    stream->socket = accepted;
    stream->state = 1;
    return (uint64_t)(uintptr_t)stream;
}

void saq_tcp_listener_free(uint64_t handle) {
    saq_win_listener *listener = (saq_win_listener *)(uintptr_t)handle;
    if (!listener) {
        return;
    }
    closesocket(listener->socket);
    free(listener);
}

uint64_t saq_tcp_connect_start(const char *host, int32_t port) {
    ensure_winsock();
    struct addrinfo hints;
    struct addrinfo *result = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    char port_text[16];
    snprintf(port_text, sizeof(port_text), "%d", port);
    if (getaddrinfo(host && *host ? host : "127.0.0.1", port_text, &hints, &result) != 0) {
        return 0;
    }
    SOCKET socket_handle = socket(result->ai_family, result->ai_socktype, result->ai_protocol);
    if (socket_handle == INVALID_SOCKET) {
        freeaddrinfo(result);
        return 0;
    }
    set_nonblocking(socket_handle);
    int state = 1;
    if (connect(socket_handle, result->ai_addr, (int)result->ai_addrlen) != 0) {
        if (WSAGetLastError() == WSAEWOULDBLOCK) {
            state = 0;
        } else {
            closesocket(socket_handle);
            freeaddrinfo(result);
            return 0;
        }
    }
    freeaddrinfo(result);
    saq_win_stream *stream = (saq_win_stream *)calloc(1, sizeof(*stream));
    if (!stream) {
        closesocket(socket_handle);
        return 0;
    }
    stream->socket = socket_handle;
    stream->state = state;
    return (uint64_t)(uintptr_t)stream;
}

int32_t saq_tcp_connect_status(uint64_t handle) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream) {
        return -1;
    }
    if (stream->state == 1) {
        return 1;
    }
    fd_set writable;
    fd_set failed;
    FD_ZERO(&writable);
    FD_ZERO(&failed);
    FD_SET(stream->socket, &writable);
    FD_SET(stream->socket, &failed);
    struct timeval timeout = {0, 0};
    int selected = select(0, NULL, &writable, &failed, &timeout);
    if (selected <= 0) {
        return 0;
    }
    if (FD_ISSET(stream->socket, &failed)) {
        return -1;
    }
    int error = 0;
    int length = sizeof(error);
    if (getsockopt(stream->socket, SOL_SOCKET, SO_ERROR, (char *)&error, &length) != 0 ||
        error != 0) {
        return -1;
    }
    stream->state = 1;
    return 1;
}

static int32_t stream_wait(uint64_t handle, int32_t millis, int writable) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream) {
        return 0;
    }
    fd_set set;
    FD_ZERO(&set);
    FD_SET(stream->socket, &set);
    struct timeval timeout;
    timeout.tv_sec = millis / 1000;
    timeout.tv_usec = (millis % 1000) * 1000;
    int selected = writable ? select(0, NULL, &set, NULL, &timeout)
                            : select(0, &set, NULL, NULL, &timeout);
    return selected > 0 ? 1 : 0;
}

int32_t saq_tcp_stream_wait_readable(uint64_t handle, int32_t millis) {
    return stream_wait(handle, millis, 0);
}

int32_t saq_tcp_stream_wait_writable(uint64_t handle, int32_t millis) {
    return stream_wait(handle, millis, 1);
}

int32_t saq_tcp_stream_try_read_line(uint64_t handle) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream) {
        return -1;
    }
    for (;;) {
        if (memchr(stream->line, '\n', stream->line_len)) {
            return 1;
        }
        if (stream->line_len >= sizeof(stream->line) - 1) {
            stream->line[sizeof(stream->line) - 1] = '\0';
            return 1;
        }
        int received = recv(stream->socket, stream->line + stream->line_len,
                            (int)(sizeof(stream->line) - 1 - stream->line_len), 0);
        if (received > 0) {
            stream->line_len += (size_t)received;
            stream->line[stream->line_len] = '\0';
            continue;
        }
        if (received == 0) {
            return -1;
        }
        if (WSAGetLastError() == WSAEWOULDBLOCK) {
            return 0;
        }
        return -1;
    }
}

const char *saq_tcp_stream_line(uint64_t handle) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream) {
        return NULL;
    }
    stream->line[stream->line_len] = '\0';
    char *newline = strchr(stream->line, '\n');
    if (newline) {
        *newline = '\0';
        if (newline > stream->line && newline[-1] == '\r') {
            newline[-1] = '\0';
        }
    }
    return stream->line;
}

int32_t saq_tcp_stream_write_line(uint64_t handle, const char *line) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream || !line) {
        return -1;
    }
    size_t length = strlen(line);
    size_t sent = 0;
    while (sent < length) {
        int result = send(stream->socket, line + sent, (int)(length - sent), 0);
        if (result <= 0) {
            if (WSAGetLastError() == WSAEWOULDBLOCK) {
                Sleep(1);
                continue;
            }
            return -1;
        }
        sent += (size_t)result;
    }
    char newline = '\n';
    if (send(stream->socket, &newline, 1, 0) != 1) {
        return -1;
    }
    return 0;
}

int32_t saq_tcp_stream_flush(uint64_t handle) { (void)handle; return 0; }

void saq_tcp_stream_free(uint64_t handle) {
    saq_win_stream *stream = (saq_win_stream *)(uintptr_t)handle;
    if (!stream) {
        return;
    }
    closesocket(stream->socket);
    free(stream);
}

int32_t saq_str_len(const char *value) { return value ? (int32_t)strlen(value) : 0; }
int32_t saq_str_eq(const char *left, const char *right) {
    return left && right && strcmp(left, right) == 0 ? 1 : 0;
}

/* ------------------------------------------------------------------------- */
/* Minimal Windows UDP runtime.                                              */
/* ------------------------------------------------------------------------- */

typedef struct {
    SOCKET socket;
    int port;
    int peer_port;
    char host[64];
    char line[8192];
} saq_win_udp;

uint64_t saq_udp_socket_new(const char *host, int32_t port) {
    ensure_winsock();
    struct addrinfo hints;
    struct addrinfo *result = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_flags = AI_PASSIVE;
    char port_text[16];
    snprintf(port_text, sizeof(port_text), "%d", port);
    if (getaddrinfo(host && *host ? host : "127.0.0.1", port_text, &hints, &result) != 0) {
        return 0;
    }
    SOCKET socket_handle = socket(result->ai_family, result->ai_socktype, result->ai_protocol);
    if (socket_handle == INVALID_SOCKET) {
        freeaddrinfo(result);
        return 0;
    }
    if (bind(socket_handle, result->ai_addr, (int)result->ai_addrlen) != 0 ||
        !set_nonblocking(socket_handle)) {
        closesocket(socket_handle);
        freeaddrinfo(result);
        return 0;
    }
    freeaddrinfo(result);
    saq_win_udp *udp = (saq_win_udp *)calloc(1, sizeof(*udp));
    if (!udp) {
        closesocket(socket_handle);
        return 0;
    }
    udp->socket = socket_handle;
    struct sockaddr_in local;
    int length = sizeof(local);
    if (getsockname(socket_handle, (struct sockaddr *)&local, &length) == 0) {
        udp->port = (int)ntohs(local.sin_port);
    }
    return (uint64_t)(uintptr_t)udp;
}

int32_t saq_udp_socket_port(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    return udp ? udp->port : 0;
}

int32_t saq_udp_socket_try_recv(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    if (!udp) {
        return -1;
    }
    struct sockaddr_in peer;
    int peer_length = sizeof(peer);
    int received = recvfrom(udp->socket, udp->line, sizeof(udp->line) - 1, 0,
                            (struct sockaddr *)&peer, &peer_length);
    if (received >= 0) {
        udp->line[received] = '\0';
        while (received > 0 &&
               (udp->line[received - 1] == '\n' || udp->line[received - 1] == '\r')) {
            udp->line[--received] = '\0';
        }
        udp->peer_port = (int)ntohs(peer.sin_port);
        inet_ntop(AF_INET, &peer.sin_addr, udp->host, sizeof(udp->host));
        return 1;
    }
    if (WSAGetLastError() == WSAEWOULDBLOCK) {
        return 0;
    }
    return -1;
}

const char *saq_udp_socket_line(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    return udp ? udp->line : "";
}

const char *saq_udp_socket_peer_host(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    return udp ? udp->host : "";
}

int32_t saq_udp_socket_peer_port(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    return udp ? udp->peer_port : 0;
}

int32_t saq_udp_socket_flush(uint64_t handle) { (void)handle; return 1; }

int32_t saq_udp_socket_send_to(uint64_t handle, const char *host, int32_t port,
                               const char *line) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    if (!udp || !line) {
        return -1;
    }
    struct sockaddr_in destination;
    memset(&destination, 0, sizeof(destination));
    destination.sin_family = AF_INET;
    destination.sin_port = htons((u_short)port);
    if (inet_pton(AF_INET, host && *host ? host : "127.0.0.1",
                  &destination.sin_addr) != 1) {
        return -1;
    }
    int sent = sendto(udp->socket, line, (int)strlen(line), 0,
                      (struct sockaddr *)&destination, sizeof(destination));
    return sent == (int)strlen(line) ? 1 : -1;
}

int32_t saq_udp_socket_try_recv_bytes(uint64_t handle, uint64_t buffer) {
    (void)handle;
    (void)buffer;
    return -1;
}
int32_t saq_udp_socket_flush_bytes(uint64_t handle) { (void)handle; return 1; }
int32_t saq_udp_socket_send_bytes_to(uint64_t handle, const char **host,
                                     int32_t port, uint64_t buffer) {
    (void)handle;
    (void)host;
    (void)port;
    (void)buffer;
    return -1;
}
void saq_udp_socket_free(uint64_t handle) {
    saq_win_udp *udp = (saq_win_udp *)(uintptr_t)handle;
    if (!udp) {
        return;
    }
    closesocket(udp->socket);
    free(udp);
}
