/*
 * Standard-library runtime helpers for Saqima.
 *
 * This file is compiled next to `tasks.c` into every generated executable.
 * It only exposes small, layout-free primitives that the Saqima standard
 * library wraps: owned string construction, filesystem metadata, environment
 * and process information, terminal input and backtraces.
 *
 * All returned `const char *` values are allocated with `saq_alloc` and must
 * be released with the language `string_free` builtin (or `Text::free`).
 * Opaque byte buffers are the `saq_byte_buf_*` handles implemented by
 * `tasks.c`; no struct layout is shared here.
 */
#define _POSIX_C_SOURCE 200809L
#define _DARWIN_C_SOURCE
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <arpa/inet.h>
#include <curl/curl.h>
#include <dirent.h>
#include <errno.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <openssl/evp.h>
#include <openssl/rand.h>
#include <zlib.h>
#include <zstd.h>

#if defined(__APPLE__)
#include <crt_externs.h>
#include <mach-o/dyld.h>
#endif

#if defined(__APPLE__) || defined(__linux__)
#include <execinfo.h>
#endif

extern void *saq_alloc(int64_t size);
extern void saq_dealloc(void *pointer);
extern int32_t saq_byte_buf_len(uint64_t handle);
extern int32_t saq_byte_buf_get(uint64_t handle, int32_t index);
extern int32_t saq_byte_buf_set(uint64_t handle, int32_t index, int32_t value);
extern int32_t saq_byte_buf_resize(uint64_t handle, int32_t length);
extern void saq_byte_buf_free(uint64_t handle);
extern uint64_t saq_byte_buf_new(int32_t capacity);

static char *saq_std_dup(const char *value) {
    const char *source = value ? value : "";
    size_t length = strlen(source);
    char *copy = (char *)saq_alloc((int64_t)(length + 1));
    if (!copy) {
        abort();
    }
    memcpy(copy, source, length + 1);
    return copy;
}

static char *saq_std_dup_bytes(const char *value, size_t length) {
    char *copy = (char *)saq_alloc((int64_t)(length + 1));
    if (!copy) {
        abort();
    }
    if (length > 0 && value) {
        memcpy(copy, value, length);
    }
    copy[length] = '\0';
    return copy;
}

/* ------------------------------------------------------------------------- */
/* String primitives                                                          */
/* ------------------------------------------------------------------------- */

const char *saq_std_string_concat(const char *left, const char *right) {
    size_t left_len = left ? strlen(left) : 0;
    size_t right_len = right ? strlen(right) : 0;
    char *result = (char *)saq_alloc((int64_t)(left_len + right_len + 1));
    if (!result) {
        abort();
    }
    if (left_len) {
        memcpy(result, left, left_len);
    }
    if (right_len) {
        memcpy(result + left_len, right, right_len);
    }
    result[left_len + right_len] = '\0';
    return result;
}

const char *saq_std_string_slice(const char *value, int32_t start, int32_t end) {
    if (!value || start < 0 || end < start) {
        return saq_std_dup("");
    }
    size_t length = strlen(value);
    if ((size_t)start > length) {
        return saq_std_dup("");
    }
    if ((size_t)end > length) {
        end = (int32_t)length;
    }
    return saq_std_dup_bytes(value + start, (size_t)(end - start));
}

int32_t saq_std_string_byte_at(const char *value, int32_t index) {
    if (!value || index < 0) {
        return -1;
    }
    size_t length = strlen(value);
    if ((size_t)index >= length) {
        return -1;
    }
    return (unsigned char)value[index];
}

int32_t saq_std_string_char_count(const char *value) {
    if (!value) {
        return 0;
    }
    int32_t count = 0;
    for (const unsigned char *cursor = (const unsigned char *)value; *cursor; cursor++) {
        if ((*cursor & 0xC0) != 0x80) {
            count++;
        }
    }
    return count;
}

int32_t saq_std_string_is_utf8(const char *value) {
    if (!value) {
        return 1;
    }
    const unsigned char *cursor = (const unsigned char *)value;
    while (*cursor) {
        unsigned char lead = *cursor;
        int32_t extra = 0;
        if (lead < 0x80) {
            extra = 0;
        } else if ((lead & 0xE0) == 0xC0) {
            extra = 1;
        } else if ((lead & 0xF0) == 0xE0) {
            extra = 2;
        } else if ((lead & 0xF8) == 0xF0) {
            extra = 3;
        } else {
            return 0;
        }
        cursor++;
        for (int32_t i = 0; i < extra; i++) {
            if ((*cursor & 0xC0) != 0x80) {
                return 0;
            }
            cursor++;
        }
    }
    return 1;
}

int32_t saq_std_string_find(const char *haystack, const char *needle) {
    if (!haystack || !needle) {
        return -1;
    }
    const char *found = strstr(haystack, needle);
    if (!found) {
        return -1;
    }
    return (int32_t)(found - haystack);
}

int32_t saq_std_string_find_from(const char *haystack, int32_t start, const char *needle) {
    if (!haystack || !needle || start < 0) {
        return -1;
    }
    size_t length = strlen(haystack);
    if ((size_t)start > length) {
        return -1;
    }
    const char *found = strstr(haystack + start, needle);
    if (!found) {
        return -1;
    }
    return (int32_t)(found - haystack);
}

const char *saq_std_string_trim(const char *value) {
    if (!value) {
        return saq_std_dup("");
    }
    const char *start = value;
    while (*start == ' ' || *start == '\t' || *start == '\n' || *start == '\r') {
        start++;
    }
    const char *end = value + strlen(value);
    while (end > start &&
           (end[-1] == ' ' || end[-1] == '\t' || end[-1] == '\n' || end[-1] == '\r')) {
        end--;
    }
    return saq_std_dup_bytes(start, (size_t)(end - start));
}

const char *saq_std_string_upper(const char *value) {
    char *copy = saq_std_dup(value);
    for (char *cursor = copy; *cursor; cursor++) {
        if (*cursor >= 'a' && *cursor <= 'z') {
            *cursor = (char)(*cursor - 'a' + 'A');
        }
    }
    return copy;
}

const char *saq_std_string_lower(const char *value) {
    char *copy = saq_std_dup(value);
    for (char *cursor = copy; *cursor; cursor++) {
        if (*cursor >= 'A' && *cursor <= 'Z') {
            *cursor = (char)(*cursor - 'A' + 'a');
        }
    }
    return copy;
}

const char *saq_std_string_repeat(const char *value, int32_t count) {
    if (!value || count <= 0) {
        return saq_std_dup("");
    }
    size_t unit = strlen(value);
    if (unit == 0) {
        return saq_std_dup("");
    }
    size_t total = unit * (size_t)count;
    char *result = (char *)saq_alloc((int64_t)(total + 1));
    if (!result) {
        abort();
    }
    for (int32_t i = 0; i < count; i++) {
        memcpy(result + unit * (size_t)i, value, unit);
    }
    result[total] = '\0';
    return result;
}

const char *saq_std_string_replace(const char *value, const char *from, const char *to) {
    if (!value || !from || !from[0]) {
        return saq_std_dup(value ? value : "");
    }
    const char *replacement = to ? to : "";
    size_t from_len = strlen(from);
    size_t to_len = strlen(replacement);
    size_t value_len = strlen(value);
    size_t count = 0;
    const char *cursor = value;
    while ((cursor = strstr(cursor, from)) != NULL) {
        count++;
        cursor += from_len;
    }
    if (count == 0) {
        return saq_std_dup(value);
    }
    size_t result_len = value_len + count * to_len - count * from_len;
    char *result = (char *)saq_alloc((int64_t)(result_len + 1));
    if (!result) {
        abort();
    }
    char *out = result;
    cursor = value;
    const char *next;
    while ((next = strstr(cursor, from)) != NULL) {
        size_t chunk = (size_t)(next - cursor);
        memcpy(out, cursor, chunk);
        out += chunk;
        memcpy(out, replacement, to_len);
        out += to_len;
        cursor = next + from_len;
    }
    strcpy(out, cursor);
    return result;
}

const char *saq_std_string_from_i32(int32_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%d", (int)value);
    return saq_std_dup(buffer);
}

const char *saq_std_string_from_i64(int64_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%lld", (long long)value);
    return saq_std_dup(buffer);
}

const char *saq_std_string_from_f64(double value) {
    char buffer[64];
    snprintf(buffer, sizeof(buffer), "%.17g", value);
    return saq_std_dup(buffer);
}

const char *saq_std_string_from_codepoint(int32_t codepoint) {
    char buffer[4];
    size_t length = 0;
    uint32_t value = (uint32_t)codepoint;
    if (codepoint < 0 || codepoint > 0x10FFFF || (codepoint >= 0xD800 && codepoint <= 0xDFFF)) {
        return saq_std_dup("");
    }
    if (value <= 0x7F) {
        buffer[length++] = (char)value;
    } else if (value <= 0x7FF) {
        buffer[length++] = (char)(0xC0 | (value >> 6));
        buffer[length++] = (char)(0x80 | (value & 0x3F));
    } else if (value <= 0xFFFF) {
        buffer[length++] = (char)(0xE0 | (value >> 12));
        buffer[length++] = (char)(0x80 | ((value >> 6) & 0x3F));
        buffer[length++] = (char)(0x80 | (value & 0x3F));
    } else {
        buffer[length++] = (char)(0xF0 | (value >> 18));
        buffer[length++] = (char)(0x80 | ((value >> 12) & 0x3F));
        buffer[length++] = (char)(0x80 | ((value >> 6) & 0x3F));
        buffer[length++] = (char)(0x80 | (value & 0x3F));
    }
    return saq_std_dup_bytes(buffer, length);
}

int32_t saq_std_string_parse_i32(const char *value, int32_t *out) {
    if (!value || !value[0]) {
        return 0;
    }
    char *end = NULL;
    errno = 0;
    long parsed = strtol(value, &end, 10);
    if (errno != 0 || end == value || (end && *end != '\0')) {
        return 0;
    }
    if (parsed < INT32_MIN || parsed > INT32_MAX) {
        return 0;
    }
    if (out) {
        *out = (int32_t)parsed;
    }
    return 1;
}

int32_t saq_std_string_parse_f64(const char *value, double *out) {
    if (!value || !value[0]) {
        return 0;
    }
    char *end = NULL;
    errno = 0;
    double parsed = strtod(value, &end);
    if (errno != 0 || end == value || (end && *end != '\0')) {
        return 0;
    }
    if (out) {
        *out = parsed;
    }
    return 1;
}

int32_t saq_std_string_starts_with(const char *value, const char *prefix) {
    if (!value || !prefix) {
        return 0;
    }
    size_t prefix_len = strlen(prefix);
    return strncmp(value, prefix, prefix_len) == 0 ? 1 : 0;
}

int32_t saq_std_string_ends_with(const char *value, const char *suffix) {
    if (!value || !suffix) {
        return 0;
    }
    size_t value_len = strlen(value);
    size_t suffix_len = strlen(suffix);
    if (suffix_len > value_len) {
        return 0;
    }
    return strcmp(value + value_len - suffix_len, suffix) == 0 ? 1 : 0;
}

/* Borrowed (`&String`) variants. FFI passes `&String` as `const char **`. */
static const char *saq_std_ref(const char **value_ref) {
    return value_ref ? *value_ref : NULL;
}

const char *saq_std_string_concat_ref(const char **left_ref, const char **right_ref) {
    return saq_std_string_concat(saq_std_ref(left_ref), saq_std_ref(right_ref));
}

const char *saq_std_string_slice_ref(const char **value_ref, int32_t start, int32_t end) {
    return saq_std_string_slice(saq_std_ref(value_ref), start, end);
}

const char *saq_std_string_clone_ref(const char **value_ref) {
    return saq_std_dup(saq_std_ref(value_ref));
}

int32_t saq_std_string_len_ref(const char **value_ref) {
    const char *value = saq_std_ref(value_ref);
    return value ? (int32_t)strlen(value) : 0;
}

int32_t saq_std_string_byte_at_ref(const char **value_ref, int32_t index) {
    return saq_std_string_byte_at(saq_std_ref(value_ref), index);
}

int32_t saq_std_string_char_count_ref(const char **value_ref) {
    return saq_std_string_char_count(saq_std_ref(value_ref));
}

int32_t saq_std_string_is_utf8_ref(const char **value_ref) {
    return saq_std_string_is_utf8(saq_std_ref(value_ref));
}

int32_t saq_std_string_find_ref(const char **haystack_ref, const char **needle_ref) {
    return saq_std_string_find(saq_std_ref(haystack_ref), saq_std_ref(needle_ref));
}

int32_t saq_std_string_find_from_ref(const char **haystack_ref, int32_t start,
                                     const char **needle_ref) {
    return saq_std_string_find_from(saq_std_ref(haystack_ref), start, saq_std_ref(needle_ref));
}

int32_t saq_std_string_starts_with_ref(const char **value_ref, const char **prefix_ref) {
    return saq_std_string_starts_with(saq_std_ref(value_ref), saq_std_ref(prefix_ref));
}

int32_t saq_std_string_ends_with_ref(const char **value_ref, const char **suffix_ref) {
    return saq_std_string_ends_with(saq_std_ref(value_ref), saq_std_ref(suffix_ref));
}

const char *saq_std_string_trim_ref(const char **value_ref) {
    return saq_std_string_trim(saq_std_ref(value_ref));
}

const char *saq_std_string_upper_ref(const char **value_ref) {
    return saq_std_string_upper(saq_std_ref(value_ref));
}

const char *saq_std_string_lower_ref(const char **value_ref) {
    return saq_std_string_lower(saq_std_ref(value_ref));
}

const char *saq_std_string_repeat_ref(const char **value_ref, int32_t count) {
    return saq_std_string_repeat(saq_std_ref(value_ref), count);
}

const char *saq_std_string_replace_ref(const char **value_ref, const char **from_ref,
                                       const char **to_ref) {
    return saq_std_string_replace(saq_std_ref(value_ref), saq_std_ref(from_ref),
                                  saq_std_ref(to_ref));
}

int32_t saq_std_string_parse_i32_ref(const char **value_ref, int32_t *out) {
    return saq_std_string_parse_i32(saq_std_ref(value_ref), out);
}

int32_t saq_std_string_parse_f64_ref(const char **value_ref, double *out) {
    return saq_std_string_parse_f64(saq_std_ref(value_ref), out);
}

int32_t saq_std_string_write_stdout(const char *value) {
    if (value) {
        fputs(value, stdout);
    }
    return fflush(stdout) == 0 ? 1 : 0;
}

int32_t saq_std_string_write_stderr(const char *value) {
    if (value) {
        fputs(value, stderr);
    }
    return fflush(stderr) == 0 ? 1 : 0;
}

const char *saq_std_string_from_bytes(uint64_t handle) {
    int32_t length = saq_byte_buf_len(handle);
    if (length <= 0) {
        return saq_std_dup("");
    }
    char *result = (char *)saq_alloc((int64_t)(length + 1));
    if (!result) {
        abort();
    }
    for (int32_t i = 0; i < length; i++) {
        result[i] = (char)(saq_byte_buf_get(handle, i) & 0xFF);
    }
    result[length] = '\0';
    return result;
}

const char *saq_std_stdin_read_line(void) {
    char *line = NULL;
    size_t capacity = 0;
    ssize_t length = getline(&line, &capacity, stdin);
    if (length < 0) {
        free(line);
        return saq_std_dup("");
    }
    while (length > 0 && (line[length - 1] == '\n' || line[length - 1] == '\r')) {
        length--;
    }
    char *result = saq_std_dup_bytes(line, (size_t)length);
    free(line);
    return result;
}

const char *saq_std_stdin_read_all(void) {
    size_t capacity = 4096;
    size_t length = 0;
    char *buffer = malloc(capacity);
    if (!buffer) {
        return saq_std_dup("");
    }
    for (;;) {
        if (length + 1 >= capacity) {
            capacity *= 2;
            char *resized = realloc(buffer, capacity);
            if (!resized) {
                free(buffer);
                return saq_std_dup("");
            }
            buffer = resized;
        }
        size_t read = fread(buffer + length, 1, capacity - length - 1, stdin);
        length += read;
        if (read == 0) {
            break;
        }
    }
    char *result = saq_std_dup_bytes(buffer, length);
    free(buffer);
    return result;
}

int32_t saq_std_stdout_flush(void) {
    return fflush(stdout) == 0 ? 1 : 0;
}

/* ------------------------------------------------------------------------- */
/* Filesystem                                                                 */
/* ------------------------------------------------------------------------- */

static int32_t saq_std_mkdir_p(const char *path) {
    if (!path || !path[0]) {
        return 0;
    }
    char buffer[PATH_MAX];
    size_t length = strlen(path);
    if (length >= sizeof(buffer)) {
        return 0;
    }
    memcpy(buffer, path, length + 1);
    for (size_t i = 1; i < length; i++) {
        if (buffer[i] == '/') {
            buffer[i] = '\0';
            if (mkdir(buffer, 0755) != 0 && errno != EEXIST) {
                return 0;
            }
            buffer[i] = '/';
        }
    }
    if (mkdir(buffer, 0755) != 0 && errno != EEXIST) {
        return 0;
    }
    return 1;
}

int32_t saq_std_fs_mkdir(const char *path, int32_t recursive) {
    if (recursive) {
        return saq_std_mkdir_p(path);
    }
    return mkdir(path, 0755) == 0 ? 1 : 0;
}

static int32_t saq_std_remove_tree(const char *path) {
    DIR *directory = opendir(path);
    if (!directory) {
        return remove(path) == 0 ? 1 : 0;
    }
    struct dirent *entry;
    while ((entry = readdir(directory)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) {
            continue;
        }
        char child[PATH_MAX];
        snprintf(child, sizeof(child), "%s/%s", path, entry->d_name);
        struct stat status;
        if (lstat(child, &status) == 0 && S_ISDIR(status.st_mode)) {
            saq_std_remove_tree(child);
        } else {
            remove(child);
        }
    }
    closedir(directory);
    return rmdir(path) == 0 ? 1 : 0;
}

int32_t saq_std_fs_remove_dir(const char *path, int32_t recursive) {
    if (recursive) {
        return saq_std_remove_tree(path);
    }
    return rmdir(path) == 0 ? 1 : 0;
}

int32_t saq_std_fs_rename(const char *from, const char *to) {
    return rename(from, to) == 0 ? 1 : 0;
}

int32_t saq_std_fs_copy(const char *from, const char *to) {
    FILE *source = fopen(from, "rb");
    if (!source) {
        return 0;
    }
    FILE *target = fopen(to, "wb");
    if (!target) {
        fclose(source);
        return 0;
    }
    char buffer[8192];
    size_t read;
    int32_t ok = 1;
    while ((read = fread(buffer, 1, sizeof(buffer), source)) > 0) {
        if (fwrite(buffer, 1, read, target) != read) {
            ok = 0;
            break;
        }
    }
    fclose(source);
    if (fclose(target) != 0) {
        ok = 0;
    }
    return ok;
}

int32_t saq_std_fs_is_file(const char *path) {
    struct stat status;
    return stat(path, &status) == 0 && S_ISREG(status.st_mode) ? 1 : 0;
}

int32_t saq_std_fs_is_dir(const char *path) {
    struct stat status;
    return stat(path, &status) == 0 && S_ISDIR(status.st_mode) ? 1 : 0;
}

int64_t saq_std_fs_size(const char *path) {
    struct stat status;
    if (stat(path, &status) != 0) {
        return -1;
    }
    return (int64_t)status.st_size;
}

void saq_std_fs_metadata(const char *path, int64_t *size, int64_t *modified_ns,
                         int32_t *is_file, int32_t *is_dir) {
    struct stat status;
    if (stat(path, &status) != 0) {
        if (size) {
            *size = -1;
        }
        if (modified_ns) {
            *modified_ns = -1;
        }
        if (is_file) {
            *is_file = 0;
        }
        if (is_dir) {
            *is_dir = 0;
        }
        return;
    }
    if (size) {
        *size = (int64_t)status.st_size;
    }
    if (modified_ns) {
#if defined(__APPLE__)
        *modified_ns = (int64_t)status.st_mtimespec.tv_sec * 1000000000LL +
                       (int64_t)status.st_mtimespec.tv_nsec;
#else
        *modified_ns = (int64_t)status.st_mtim.tv_sec * 1000000000LL +
                       (int64_t)status.st_mtim.tv_nsec;
#endif
    }
    if (is_file) {
        *is_file = S_ISREG(status.st_mode) ? 1 : 0;
    }
    if (is_dir) {
        *is_dir = S_ISDIR(status.st_mode) ? 1 : 0;
    }
}

int64_t saq_std_fs_modified_ns(const char *path) {
    struct stat status;
    if (stat(path, &status) != 0) {
        return -1;
    }
#if defined(__APPLE__)
    return (int64_t)status.st_mtimespec.tv_sec * 1000000000LL +
           (int64_t)status.st_mtimespec.tv_nsec;
#else
    return (int64_t)status.st_mtim.tv_sec * 1000000000LL +
           (int64_t)status.st_mtim.tv_nsec;
#endif
}

const char *saq_std_fs_cwd(void) {
    char buffer[PATH_MAX];
    if (!getcwd(buffer, sizeof(buffer))) {
        return saq_std_dup("");
    }
    return saq_std_dup(buffer);
}

int32_t saq_std_fs_chdir(const char *path) {
    return chdir(path) == 0 ? 1 : 0;
}

const char *saq_std_fs_read_to_string(const char *path) {
    FILE *file = fopen(path, "rb");
    if (!file) {
        return saq_std_dup("");
    }
    if (fseek(file, 0, SEEK_END) != 0) {
        fclose(file);
        return saq_std_dup("");
    }
    long size = ftell(file);
    if (size < 0) {
        fclose(file);
        return saq_std_dup("");
    }
    rewind(file);
    char *buffer = (char *)saq_alloc((int64_t)size + 1);
    if (!buffer) {
        fclose(file);
        abort();
    }
    size_t read = fread(buffer, 1, (size_t)size, file);
    fclose(file);
    buffer[read] = '\0';
    return buffer;
}

int32_t saq_std_fs_write_string(const char *path, const char *contents) {
    FILE *file = fopen(path, "wb");
    if (!file) {
        return 0;
    }
    size_t length = contents ? strlen(contents) : 0;
    size_t written = length ? fwrite(contents, 1, length, file) : 0;
    int32_t ok = written == length && fclose(file) == 0;
    return ok;
}

const char *saq_std_fs_list_dir(const char *path) {
    DIR *directory = opendir(path);
    if (!directory) {
        return saq_std_dup("");
    }
    size_t capacity = 256;
    size_t length = 0;
    char *buffer = malloc(capacity);
    if (!buffer) {
        closedir(directory);
        return saq_std_dup("");
    }
    buffer[0] = '\0';
    struct dirent *entry;
    while ((entry = readdir(directory)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) {
            continue;
        }
        size_t name_len = strlen(entry->d_name);
        if (length + name_len + 2 >= capacity) {
            while (length + name_len + 2 >= capacity) {
                capacity *= 2;
            }
            char *resized = realloc(buffer, capacity);
            if (!resized) {
                free(buffer);
                closedir(directory);
                return saq_std_dup("");
            }
            buffer = resized;
        }
        memcpy(buffer + length, entry->d_name, name_len);
        length += name_len;
        buffer[length++] = '\n';
        buffer[length] = '\0';
    }
    closedir(directory);
    char *result = saq_std_dup_bytes(buffer, length);
    free(buffer);
    return result;
}

/* ------------------------------------------------------------------------- */
/* Environment, process and system information                                */
/* ------------------------------------------------------------------------- */

const char *saq_std_env_get(const char *name) {
    const char *value = getenv(name);
    return saq_std_dup(value ? value : "");
}

int32_t saq_std_env_set(const char *name, const char *value) {
    return setenv(name, value, 1) == 0 ? 1 : 0;
}

int32_t saq_std_env_unset(const char *name) {
    return unsetenv(name) == 0 ? 1 : 0;
}

int32_t saq_std_os_pid(void) {
    return (int32_t)getpid();
}

int32_t saq_std_os_ppid(void) {
    return (int32_t)getppid();
}

const char *saq_std_os_name(void) {
#if defined(__APPLE__)
    return saq_std_dup("macos");
#elif defined(__linux__)
    return saq_std_dup("linux");
#elif defined(__FreeBSD__)
    return saq_std_dup("freebsd");
#elif defined(_WIN32)
    return saq_std_dup("windows");
#else
    return saq_std_dup("unknown");
#endif
}

const char *saq_std_os_arch(void) {
#if defined(__aarch64__) || defined(__arm64__)
    return saq_std_dup("aarch64");
#elif defined(__x86_64__)
    return saq_std_dup("x86_64");
#elif defined(__i386__)
    return saq_std_dup("x86");
#else
    return saq_std_dup("unknown");
#endif
}

const char *saq_std_os_home(void) {
    const char *home = getenv("HOME");
    return saq_std_dup(home ? home : "");
}

const char *saq_std_os_tmpdir(void) {
    const char *tmp = getenv("TMPDIR");
    if (!tmp || !tmp[0]) {
        tmp = "/tmp";
    }
    return saq_std_dup(tmp);
}

int32_t saq_std_os_cpu_count(void) {
    long count = sysconf(_SC_NPROCESSORS_ONLN);
    return count > 0 ? (int32_t)count : 1;
}

int64_t saq_std_os_uptime_secs(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return 0;
    }
    return (int64_t)now.tv_sec;
}

const char *saq_std_dns_lookup(const char *host) {
    if (!host || !host[0]) {
        return saq_std_dup("");
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo *addresses = NULL;
    if (getaddrinfo(host, NULL, &hints, &addresses) != 0) {
        return saq_std_dup("");
    }
    size_t capacity = 256;
    size_t length = 0;
    char *buffer = malloc(capacity);
    if (!buffer) {
        freeaddrinfo(addresses);
        return saq_std_dup("");
    }
    buffer[0] = '\0';
    for (struct addrinfo *address = addresses; address; address = address->ai_next) {
        char text[INET6_ADDRSTRLEN];
        const void *source = NULL;
        if (address->ai_family == AF_INET) {
            source = &((struct sockaddr_in *)address->ai_addr)->sin_addr;
        } else if (address->ai_family == AF_INET6) {
            source = &((struct sockaddr_in6 *)address->ai_addr)->sin6_addr;
        }
        if (!source || !inet_ntop(address->ai_family, source, text, sizeof(text))) {
            continue;
        }
        size_t text_len = strlen(text);
        if (length + text_len + 2 >= capacity) {
            while (length + text_len + 2 >= capacity) {
                capacity *= 2;
            }
            char *resized = realloc(buffer, capacity);
            if (!resized) {
                free(buffer);
                freeaddrinfo(addresses);
                return saq_std_dup("");
            }
            buffer = resized;
        }
        memcpy(buffer + length, text, text_len);
        length += text_len;
        buffer[length++] = '\n';
        buffer[length] = '\0';
    }
    freeaddrinfo(addresses);
    char *result = saq_std_dup_bytes(buffer, length);
    free(buffer);
    return result;
}

const char *saq_std_os_hostname(void) {
    char buffer[256];
    if (gethostname(buffer, sizeof(buffer)) != 0) {
        return saq_std_dup("");
    }
    buffer[sizeof(buffer) - 1] = '\0';
    return saq_std_dup(buffer);
}

int32_t saq_std_os_kill(int32_t pid, int32_t sig) {
    return kill((pid_t)pid, sig) == 0 ? 1 : 0;
}

int32_t saq_std_os_signal_number(const char *name) {
    if (!name) {
        return 0;
    }
    if (strcmp(name, "HUP") == 0) return SIGHUP;
    if (strcmp(name, "INT") == 0) return SIGINT;
    if (strcmp(name, "QUIT") == 0) return SIGQUIT;
    if (strcmp(name, "KILL") == 0) return SIGKILL;
    if (strcmp(name, "TERM") == 0) return SIGTERM;
    if (strcmp(name, "USR1") == 0) return SIGUSR1;
    if (strcmp(name, "USR2") == 0) return SIGUSR2;
    if (strcmp(name, "PIPE") == 0) return SIGPIPE;
    if (strcmp(name, "CHLD") == 0) return SIGCHLD;
    if (strcmp(name, "STOP") == 0) return SIGSTOP;
    if (strcmp(name, "CONT") == 0) return SIGCONT;
    return 0;
}

/* ------------------------------------------------------------------------- */
/* Process arguments                                                          */
/* ------------------------------------------------------------------------- */

static int32_t g_saq_argc;
static char **g_saq_argv;
static pthread_once_t g_saq_args_once = PTHREAD_ONCE_INIT;

static void saq_std_init_args(void) {
#if defined(__APPLE__)
    g_saq_argc = *_NSGetArgc();
    g_saq_argv = *_NSGetArgv();
#elif defined(__linux__)
    FILE *file = fopen("/proc/self/cmdline", "rb");
    if (!file) {
        return;
    }
    char *buffer = NULL;
    size_t length = 0;
    size_t capacity = 0;
    int byte;
    while ((byte = fgetc(file)) != EOF) {
        if (length + 1 >= capacity) {
            capacity = capacity ? capacity * 2 : 256;
            char *resized = realloc(buffer, capacity);
            if (!resized) {
                free(buffer);
                fclose(file);
                return;
            }
            buffer = resized;
        }
        buffer[length++] = (char)byte;
    }
    fclose(file);
    if (length == 0) {
        free(buffer);
        return;
    }
    int32_t count = 0;
    for (size_t i = 0; i < length; i++) {
        if (buffer[i] == '\0') {
            count++;
        }
    }
    if (buffer[length - 1] != '\0') {
        if (length + 1 >= capacity) {
            char *resized = realloc(buffer, length + 1);
            if (!resized) {
                free(buffer);
                return;
            }
            buffer = resized;
        }
        buffer[length++] = '\0';
        count++;
    }
    char **argv = calloc((size_t)count + 1, sizeof(char *));
    if (!argv) {
        free(buffer);
        return;
    }
    int32_t index = 0;
    size_t offset = 0;
    while (offset < length) {
        argv[index++] = buffer + offset;
        offset += strlen(buffer + offset) + 1;
    }
    argv[index] = NULL;
    g_saq_argc = index;
    g_saq_argv = argv;
#else
    g_saq_argc = 0;
    g_saq_argv = NULL;
#endif
}

static void saq_std_ensure_args(void) {
    pthread_once(&g_saq_args_once, saq_std_init_args);
}

int32_t saq_std_arg_count(void) {
    saq_std_ensure_args();
    return g_saq_argc;
}

const char *saq_std_arg(int32_t index) {
    saq_std_ensure_args();
    if (index < 0 || index >= g_saq_argc || !g_saq_argv[index]) {
        return saq_std_dup("");
    }
    return saq_std_dup(g_saq_argv[index]);
}

const char *saq_std_program_name(void) {
    saq_std_ensure_args();
    if (g_saq_argc <= 0 || !g_saq_argv[0]) {
        return saq_std_dup("");
    }
    return saq_std_dup(g_saq_argv[0]);
}

/* ------------------------------------------------------------------------- */
/* Time helpers                                                               */
/* ------------------------------------------------------------------------- */

int64_t saq_std_epoch_secs(void) {
    return (int64_t)time(NULL);
}

int64_t saq_std_monotonic_ns(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return 0;
    }
    return (int64_t)now.tv_sec * 1000000000LL + now.tv_nsec;
}

int32_t saq_std_local_offset_secs(void) {
    time_t now = time(NULL);
    struct tm local;
    if (!localtime_r(&now, &local)) {
        return 0;
    }
#if defined(__APPLE__) || defined(__linux__) || defined(__FreeBSD__)
    return (int32_t)local.tm_gmtoff;
#else
    struct tm utc;
    if (!gmtime_r(&now, &utc)) {
        return 0;
    }
    int64_t local_secs = (int64_t)local.tm_hour * 3600 + local.tm_min * 60 + local.tm_sec;
    int64_t utc_secs = (int64_t)utc.tm_hour * 3600 + utc.tm_min * 60 + utc.tm_sec;
    int32_t diff = (int32_t)(local_secs - utc_secs);
    if (diff > 12 * 3600) {
        diff -= 24 * 3600;
    } else if (diff < -12 * 3600) {
        diff += 24 * 3600;
    }
    return diff;
#endif
}

const char *saq_std_format_time(int64_t epoch_secs, int32_t offset_secs, const char *format) {
    time_t stamp = (time_t)(epoch_secs + offset_secs);
    struct tm broken;
    if (!gmtime_r(&stamp, &broken)) {
        return saq_std_dup("");
    }
    const char *pattern = format && format[0] ? format : "%Y-%m-%dT%H:%M:%SZ";
    char buffer[256];
    size_t written = strftime(buffer, sizeof(buffer), pattern, &broken);
    if (written == 0) {
        return saq_std_dup("");
    }
    return saq_std_dup(buffer);
}

int64_t saq_std_days_from_civil(int32_t year, int32_t month, int32_t day) {
    int32_t y = year - (month <= 2 ? 1 : 0);
    int32_t era = (y >= 0 ? y : y - 399) / 400;
    int32_t yoe = y - era * 400;
    int32_t doy = (153 * (month + (month > 2 ? -3 : 9)) + 2) / 5 + day - 1;
    int32_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return (int64_t)era * 146097 + (int64_t)doe - 719468;
}

/* ------------------------------------------------------------------------- */
/* Zstandard (libzstd)                                                        */
/* ------------------------------------------------------------------------- */

static unsigned char *saq_std_copy_byte_buf(uint64_t handle, int32_t *length_out) {
    int32_t length = saq_byte_buf_len(handle);
    if (length < 0) {
        length = 0;
    }
    unsigned char *copy = (unsigned char *)malloc((size_t)length + 1);
    if (!copy) {
        return NULL;
    }
    for (int32_t index = 0; index < length; index++) {
        copy[index] = (unsigned char)(saq_byte_buf_get(handle, index) & 0xFF);
    }
    if (length_out) {
        *length_out = length;
    }
    return copy;
}

static uint64_t saq_std_copy_into_byte_buf(const unsigned char *data, size_t length) {
    if (length > (size_t)INT32_MAX) {
        return 0;
    }
    uint64_t handle = saq_byte_buf_new((int32_t)length);
    if (!handle) {
        return 0;
    }
    if (!saq_byte_buf_resize(handle, (int32_t)length)) {
        saq_byte_buf_free(handle);
        return 0;
    }
    for (size_t index = 0; index < length; index++) {
        saq_byte_buf_set(handle, (int32_t)index, data[index]);
    }
    return handle;
}

uint64_t saq_std_zstd_compress(uint64_t input_handle, int32_t level) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    size_t bound = ZSTD_compressBound((size_t)length);
    unsigned char *destination = (unsigned char *)malloc(bound ? bound : 1);
    if (!destination) {
        free(source);
        return 0;
    }
    size_t compressed = ZSTD_compress(destination, bound, source, (size_t)length, (int)level);
    free(source);
    if (ZSTD_isError(compressed)) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, compressed);
    free(destination);
    return output;
}

uint64_t saq_std_zstd_decompress(uint64_t input_handle) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    unsigned long long content = ZSTD_getFrameContentSize(source, (size_t)length);
    if (content == ZSTD_CONTENTSIZE_UNKNOWN || content == ZSTD_CONTENTSIZE_ERROR ||
        content > (unsigned long long)INT32_MAX) {
        content = (unsigned long long)length * 8 + 1024;
    }
    size_t capacity = content > 0 ? (size_t)content : (size_t)length + 1024;
    unsigned char *destination = (unsigned char *)malloc(capacity ? capacity : 1);
    if (!destination) {
        free(source);
        return 0;
    }
    size_t decompressed = ZSTD_decompress(destination, capacity, source, (size_t)length);
    free(source);
    if (ZSTD_isError(decompressed)) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, decompressed);
    free(destination);
    return output;
}

/* ------------------------------------------------------------------------- */
/* DEFLATE (zlib/gzip, system zlib)                                           */
/* ------------------------------------------------------------------------- */

uint64_t saq_std_zlib_compress(uint64_t input_handle, int32_t level, int32_t gzip) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    z_stream stream;
    memset(&stream, 0, sizeof(stream));
    int window_bits = gzip ? (15 + 16) : 15;
    if (deflateInit2(&stream, level, Z_DEFLATED, window_bits, 8, Z_DEFAULT_STRATEGY) != Z_OK) {
        free(source);
        return 0;
    }
    uLong bound = deflateBound(&stream, (uLong)length);
    if (bound == 0 || bound > (uLong)INT32_MAX) {
        deflateEnd(&stream);
        free(source);
        return 0;
    }
    unsigned char *destination = (unsigned char *)malloc((size_t)bound);
    if (!destination) {
        deflateEnd(&stream);
        free(source);
        return 0;
    }
    stream.next_in = source;
    stream.avail_in = (uInt)length;
    stream.next_out = destination;
    stream.avail_out = (uInt)bound;
    int result = deflate(&stream, Z_FINISH);
    size_t compressed = (size_t)stream.total_out;
    deflateEnd(&stream);
    free(source);
    if (result != Z_STREAM_END) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, compressed);
    free(destination);
    return output;
}

uint64_t saq_std_zlib_decompress(uint64_t input_handle) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    z_stream stream;
    memset(&stream, 0, sizeof(stream));
    /* 15 + 32 auto-detects zlib and gzip wrappers. */
    if (inflateInit2(&stream, 15 + 32) != Z_OK) {
        free(source);
        return 0;
    }
    size_t capacity = length > 0 ? (size_t)length * 4 + 1024 : 1024;
    if (capacity > (size_t)INT32_MAX) {
        capacity = (size_t)INT32_MAX;
    }
    unsigned char *destination = (unsigned char *)malloc(capacity);
    if (!destination) {
        inflateEnd(&stream);
        free(source);
        return 0;
    }
    stream.next_in = source;
    stream.avail_in = (uInt)length;
    size_t produced = 0;
    int finished = 0;
    while (!finished) {
        if (produced == capacity) {
            if (capacity >= (size_t)INT32_MAX) {
                break;
            }
            size_t next = capacity * 2;
            if (next > (size_t)INT32_MAX) {
                next = (size_t)INT32_MAX;
            }
            unsigned char *grown = (unsigned char *)realloc(destination, next);
            if (!grown) {
                break;
            }
            destination = grown;
            capacity = next;
        }
        stream.next_out = destination + produced;
        stream.avail_out = (uInt)(capacity - produced);
        int result = inflate(&stream, Z_NO_FLUSH);
        produced = capacity - (size_t)stream.avail_out;
        if (result == Z_STREAM_END) {
            finished = 1;
        } else if (result != Z_OK && result != Z_BUF_ERROR) {
            break;
        } else if (stream.avail_in == 0 && stream.avail_out != 0) {
            /* Truncated stream: no more input and no progress. */
            break;
        }
    }
    inflateEnd(&stream);
    free(source);
    if (!finished) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, produced);
    free(destination);
    return output;
}

uint64_t saq_std_deflate_raw(uint64_t input_handle, int32_t level) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    z_stream stream;
    memset(&stream, 0, sizeof(stream));
    if (deflateInit2(&stream, level, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY) != Z_OK) {
        free(source);
        return 0;
    }
    uLong bound = deflateBound(&stream, (uLong)length);
    if (bound == 0 || bound > (uLong)INT32_MAX) {
        deflateEnd(&stream);
        free(source);
        return 0;
    }
    unsigned char *destination = (unsigned char *)malloc((size_t)bound);
    if (!destination) {
        deflateEnd(&stream);
        free(source);
        return 0;
    }
    stream.next_in = source;
    stream.avail_in = (uInt)length;
    stream.next_out = destination;
    stream.avail_out = (uInt)bound;
    int result = deflate(&stream, Z_FINISH);
    size_t compressed = (size_t)stream.total_out;
    deflateEnd(&stream);
    free(source);
    if (result != Z_STREAM_END) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, compressed);
    free(destination);
    return output;
}

uint64_t saq_std_inflate_raw(uint64_t input_handle, int32_t expected_size) {
    int32_t length = 0;
    unsigned char *source = saq_std_copy_byte_buf(input_handle, &length);
    if (!source) {
        return 0;
    }
    z_stream stream;
    memset(&stream, 0, sizeof(stream));
    if (inflateInit2(&stream, -15) != Z_OK) {
        free(source);
        return 0;
    }
    size_t capacity = expected_size > 0 ? (size_t)expected_size : (size_t)length * 8 + 1024;
    if (capacity == 0) {
        capacity = 1;
    }
    if (capacity > (size_t)INT32_MAX) {
        capacity = (size_t)INT32_MAX;
    }
    unsigned char *destination = (unsigned char *)malloc(capacity);
    if (!destination) {
        inflateEnd(&stream);
        free(source);
        return 0;
    }
    stream.next_in = source;
    stream.avail_in = (uInt)length;
    stream.next_out = destination;
    stream.avail_out = (uInt)capacity;
    int result = inflate(&stream, Z_FINISH);
    size_t produced = capacity - (size_t)stream.avail_out;
    inflateEnd(&stream);
    free(source);
    if (result != Z_STREAM_END) {
        free(destination);
        return 0;
    }
    uint64_t output = saq_std_copy_into_byte_buf(destination, produced);
    free(destination);
    return output;
}

/* ------------------------------------------------------------------------- */
/* HTTPS through libcurl                                                      */
/* ------------------------------------------------------------------------- */

typedef struct {
    char *data;
    size_t length;
} saq_std_curl_buffer;

static size_t saq_std_curl_write(char *data, size_t size, size_t count, void *user) {
    saq_std_curl_buffer *buffer = (saq_std_curl_buffer *)user;
    size_t bytes = size * count;
    char *resized = (char *)realloc(buffer->data, buffer->length + bytes + 1);
    if (!resized) {
        return 0;
    }
    buffer->data = resized;
    memcpy(buffer->data + buffer->length, data, bytes);
    buffer->length += bytes;
    buffer->data[buffer->length] = '\0';
    return bytes;
}

const char *saq_std_https_request(const char *url, int32_t *status_out) {
    CURL *curl = curl_easy_init();
    if (!curl) {
        if (status_out) {
            *status_out = 0;
        }
        return saq_std_dup("");
    }
    saq_std_curl_buffer buffer;
    buffer.data = NULL;
    buffer.length = 0;
    curl_easy_setopt(curl, CURLOPT_URL, url);
    curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, saq_std_curl_write);
    curl_easy_setopt(curl, CURLOPT_WRITEDATA, &buffer);
    curl_easy_setopt(curl, CURLOPT_FOLLOWLOCATION, 1L);
    curl_easy_setopt(curl, CURLOPT_USERAGENT, "saqima-std/0.1");
    curl_easy_setopt(curl, CURLOPT_TIMEOUT, 30L);
    CURLcode result = curl_easy_perform(curl);
    long status = 0;
    curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &status);
    curl_easy_cleanup(curl);
    if (status_out) {
        *status_out = (int32_t)status;
    }
    if (result != CURLE_OK) {
        free(buffer.data);
        return saq_std_dup("");
    }
    char *copy = saq_std_dup_bytes(buffer.data ? buffer.data : "", buffer.length);
    free(buffer.data);
    return copy;
}

/* ------------------------------------------------------------------------- */
/* Ed25519 signatures (OpenSSL libcrypto)                                     */
/* ------------------------------------------------------------------------- */

uint64_t saq_std_ed25519_keypair(uint64_t *public_out) {
    unsigned char seed[32];
    if (RAND_bytes(seed, (int)sizeof(seed)) != 1) {
        return 0;
    }
    EVP_PKEY *key = EVP_PKEY_new_raw_private_key(EVP_PKEY_ED25519, NULL, seed, sizeof(seed));
    if (!key) {
        return 0;
    }
    unsigned char public_key[32];
    size_t public_length = sizeof(public_key);
    if (EVP_PKEY_get_raw_public_key(key, public_key, &public_length) != 1) {
        EVP_PKEY_free(key);
        return 0;
    }
    EVP_PKEY_free(key);
    uint64_t private_handle = saq_std_copy_into_byte_buf(seed, sizeof(seed));
    uint64_t public_handle = saq_std_copy_into_byte_buf(public_key, public_length);
    if (!private_handle || !public_handle) {
        if (private_handle) {
            saq_byte_buf_free(private_handle);
        }
        if (public_handle) {
            saq_byte_buf_free(public_handle);
        }
        return 0;
    }
    if (public_out) {
        *public_out = public_handle;
    }
    return private_handle;
}

uint64_t saq_std_ed25519_sign(uint64_t private_handle, uint64_t message_handle) {
    int32_t private_length = 0;
    int32_t message_length = 0;
    unsigned char *private_key = saq_std_copy_byte_buf(private_handle, &private_length);
    unsigned char *message = saq_std_copy_byte_buf(message_handle, &message_length);
    if (!private_key || !message) {
        free(private_key);
        free(message);
        return 0;
    }
    EVP_PKEY *key = EVP_PKEY_new_raw_private_key(EVP_PKEY_ED25519, NULL, private_key,
                                                 (size_t)private_length);
    if (!key) {
        free(private_key);
        free(message);
        return 0;
    }
    EVP_MD_CTX *context = EVP_MD_CTX_new();
    unsigned char signature[64];
    size_t signature_length = sizeof(signature);
    int32_t ok = 0;
    if (context && EVP_DigestSignInit(context, NULL, NULL, NULL, key) == 1) {
        if (EVP_DigestSign(context, signature, &signature_length, message,
                           (size_t)message_length) == 1) {
            ok = 1;
        }
    }
    if (context) {
        EVP_MD_CTX_free(context);
    }
    EVP_PKEY_free(key);
    free(private_key);
    free(message);
    if (!ok) {
        return 0;
    }
    return saq_std_copy_into_byte_buf(signature, signature_length);
}

int32_t saq_std_ed25519_verify(uint64_t public_handle, uint64_t message_handle,
                               uint64_t signature_handle) {
    int32_t public_length = 0;
    int32_t message_length = 0;
    int32_t signature_length = 0;
    unsigned char *public_key = saq_std_copy_byte_buf(public_handle, &public_length);
    unsigned char *message = saq_std_copy_byte_buf(message_handle, &message_length);
    unsigned char *signature = saq_std_copy_byte_buf(signature_handle, &signature_length);
    if (!public_key || !message || !signature) {
        free(public_key);
        free(message);
        free(signature);
        return 0;
    }
    EVP_PKEY *key = EVP_PKEY_new_raw_public_key(EVP_PKEY_ED25519, NULL, public_key,
                                                (size_t)public_length);
    if (!key) {
        free(public_key);
        free(message);
        free(signature);
        return 0;
    }
    EVP_MD_CTX *context = EVP_MD_CTX_new();
    int32_t ok = 0;
    if (context && EVP_DigestVerifyInit(context, NULL, NULL, NULL, key) == 1) {
        if (EVP_DigestVerify(context, signature, (size_t)signature_length, message,
                             (size_t)message_length) == 1) {
            ok = 1;
        }
    }
    if (context) {
        EVP_MD_CTX_free(context);
    }
    EVP_PKEY_free(key);
    free(public_key);
    free(message);
    free(signature);
    return ok;
}

/* ------------------------------------------------------------------------- */
/* Debug helpers                                                              */
/* ------------------------------------------------------------------------- */

const char *saq_std_backtrace(void) {
#if defined(__APPLE__) || defined(__linux__)
    void *frames[64];
    int count = backtrace(frames, 64);
    char **symbols = backtrace_symbols(frames, count);
    if (!symbols) {
        return saq_std_dup("");
    }
    size_t capacity = 256;
    size_t length = 0;
    char *buffer = malloc(capacity);
    if (!buffer) {
        free(symbols);
        return saq_std_dup("");
    }
    buffer[0] = '\0';
    for (int i = 0; i < count; i++) {
        size_t line_len = strlen(symbols[i]);
        if (length + line_len + 2 >= capacity) {
            while (length + line_len + 2 >= capacity) {
                capacity *= 2;
            }
            char *resized = realloc(buffer, capacity);
            if (!resized) {
                free(buffer);
                free(symbols);
                return saq_std_dup("");
            }
            buffer = resized;
        }
        memcpy(buffer + length, symbols[i], line_len);
        length += line_len;
        buffer[length++] = '\n';
        buffer[length] = '\0';
    }
    free(symbols);
    char *result = saq_std_dup_bytes(buffer, length);
    free(buffer);
    return result;
#else
    return saq_std_dup("");
#endif
}

void saq_std_debug_break(void) {
    raise(SIGTRAP);
}
