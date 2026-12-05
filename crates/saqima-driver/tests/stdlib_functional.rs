//! Compiled Saqima functional tests for the standard-library families.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use saqima_codegen_llvm::{CodegenOptions, OptLevel};
use saqima_driver::Project;

fn options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn copy_modules(directory: &Path, modules: &[&str]) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src");
    for module in modules {
        std::fs::copy(
            source.join(format!("{module}.sqi")),
            directory.join(format!("{module}.sqi")),
        )
        .unwrap();
    }
}

fn build_program(directory: &Path, modules: &[&str], source: &str) -> PathBuf {
    copy_modules(directory, modules);
    std::fs::write(directory.join("main.sqi"), source).unwrap();
    let project = Project::load(directory).unwrap();
    let output = directory.join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    output
}

fn run_program(app: &Path, directory: &Path, expected: i32) -> Output {
    let output = Command::new(app).current_dir(directory).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn compiled_core_string_math_encoding_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "collections", "string", "encoding", "math"],
        r#"
module app.main;

import core;
import string;
import encoding;
import math;

fn main() -> i32 {
    let text = text_concat("saq", "ima");
    let text_ok = str_eq(text, "saqima");
    let utf_ok = text_len("héllo") == 6 && text_char_count("héllo") == 5;
    var parsed = 0;
    let parse_ok = text_parse_i32("42", &mut parsed) && parsed == 42;
    let bad_parse = !text_parse_i32("nope", &mut parsed);
    let trim_ok = str_eq(text_trim("  x  "), "x");
    let raw = bytes_from_string("abc");
    let hex_ok = str_eq(hex_encode(&raw), "616263");
    let base64_ok = str_eq(base64_encode(&raw), "YWJj");
    let json_ok = json_is_valid("{\"ok\":true}") && !json_is_valid("{bad}");
    let csv_ok = str_eq(csv_escape("a,b"), "\"a,b\"");
    let math_ok = gcd(54, 24) == 6
        && pow_i32(2, 10) == 1024
        && is_prime(97)
        && !is_prime(91);
    let number_ok = sqrt_i32(144) == 12
        && factorial_i32(5) == 120
        && fibonacci_i32(10) == 55;
    var parsed_f = 0.0;
    let float_ok = text_parse_f64("3.5", &mut parsed_f) && parsed_f == 3.5;
    var bool_parsed = 0;
    match text_parse_bool("TRUE") {
        Option::Some(value) => {
            if value { bool_parsed = 1; }
        },
        Option::None => {},
    }
    let bool_ok = bool_parsed == 1;
    let pad_ok = str_eq(text_pad_start("7", 3, "0"), "007")
        && str_eq(text_pad_end("7", 3, "0"), "700");
    let repeated_text = "abcabc";
    let needle = "abc";
    let last_ok = text_last_find_ref(&repeated_text, &needle) == 3
        && text_count_ref(&repeated_text, &needle) == 2;
    let spaced_text = "  x ";
    let mixed_case = "HeLLo";
    let lower_case = "hello";
    let trim_start_ok = str_eq(text_trim_start_ref(&spaced_text), "x ");
    let trim_end_ok = str_eq(text_trim_end_ref(&spaced_text), "  x");
    let ci_ok = text_equals_ci_ref(&mixed_case, &lower_case);
    let unicode_text = "é";
    let codepoint_ok = text_codepoint_at_ref(&unicode_text, 0) == 233
        && text_next_char_index_ref(&unicode_text, 0) == 2
        && str_eq(text_from_codepoint(233), "é");
    raw.free();
    if text_ok && utf_ok && parse_ok && bad_parse && trim_ok
        && hex_ok && base64_ok && json_ok && csv_ok
        && math_ok && number_ok && float_ok && bool_ok && pad_ok
        && last_ok && trim_start_ok && trim_end_ok && ci_ok && codepoint_ok {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_collections_iter_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "collections", "iter"],
        r#"
module app.main;

import core;
import collections;
import iter;

fn main() -> i32 {
    let mut vector = i32_vec_new();
    var index = 0;
    while index < 32 {
        if !vector.push(index) { return 1; }
        index = index + 1;
    }
    let vector_len = vector.len();
    let vector_first = vector.get(0);
    let vector_last = vector.get(31);
    let vector_set = vector.set(5, 99);
    let vector_five = vector.get(5);
    let vector_popped = vector.pop();
    let vector_ok = vector_len == 32
        && vector_first == 0
        && vector_last == 31
        && vector_set
        && vector_five == 99
        && vector_popped == 31;
    vector.free();

    let mut queue = i32_queue_new();
    var qindex = 0;
    while qindex < 16 {
        if !queue.push(qindex) { return 1; }
        qindex = qindex + 1;
    }
    let queue_first = queue.pop();
    let queue_second = queue.pop();
    let queue_len = queue.len();
    let queue_ok = queue_first == 0 && queue_second == 1 && queue_len == 14;
    queue.free();

    let mut stack = i32_stack_new();
    let stack_push4 = stack.push(4);
    let stack_push5 = stack.push(5);
    let stack_peek = stack.peek();
    let stack_pop5 = stack.pop();
    let stack_pop4 = stack.pop();
    let stack_ok = stack_push4
        && stack_push5
        && stack_peek == 5
        && stack_pop5 == 5
        && stack_pop4 == 4;
    stack.free();

    let mut array = i32_array_with_capacity(2);
    let array_push1 = array.push(1);
    let array_push2 = array.push(2);
    let array_push3 = array.push(3);
    let array_full = array.is_full();
    let array_set = array.set(1, 9);
    let array_one = array.get(1);
    let array_ok = array_push1
        && array_push2
        && !array_push3
        && array_full
        && array_set
        && array_one == 9;
    array.free();

    let mut deque = i32_deque_new();
    deque.push_back(2);
    deque.push_front(1);
    deque.push_back(3);
    let deque_front = deque.front();
    let deque_back = deque.back();
    let deque_pop_front = deque.pop_front();
    let deque_pop_back = deque.pop_back();
    let deque_ok = deque_front == 1
        && deque_back == 3
        && deque_pop_front == 1
        && deque_pop_back == 3;
    deque.free();

    let mut heap = i32_heap_new();
    let heap_push3 = heap.push(3);
    let heap_push9 = heap.push(9);
    let heap_push1 = heap.push(1);
    let heap_peek = heap.peek();
    let heap_pop = heap.pop();
    let heap_ok = heap_push3
        && heap_push9
        && heap_push1
        && heap_peek == 9
        && heap_pop == 9;
    heap.free();

    let mut set = hash_set_i32_new();
    let set_insert = set.insert(7);
    let set_duplicate = set.insert(7);
    let set_contains = set.contains(7);
    let set_remove = set.remove(7);
    let set_contains_after = set.contains(7);
    let set_ok = set_insert
        && !set_duplicate
        && set_contains
        && set_remove
        && !set_contains_after;
    set.free();

    var sum = 0;
    for value in range(0, 5) {
        sum = sum + value;
    }
    let iter_ok = sum == 10;

    let mut bits = bitset_new();
    let bit3 = bits.insert(3);
    let bit70 = bits.insert(70);
    let bit3_again = bits.insert(3);
    let bits_has3 = bits.contains(3);
    let bits_has70 = bits.contains(70);
    let bits_has4 = bits.contains(4);
    let bits_count = bits.count();
    let bits_remove = bits.remove(3);
    let bits_after = !bits.contains(3);
    let bits_ok = bit3
        && bit70
        && !bit3_again
        && bits_has3
        && bits_has70
        && !bits_has4
        && bits_count == 2
        && bits_remove
        && bits_after;
    bits.free();

    let mut ring = ring_buffer_i32_new(3);
    let ring_push1 = ring.push(1);
    let ring_push2 = ring.push(2);
    let ring_push3 = ring.push(3);
    let ring_full = ring.is_full();
    let ring_push4 = ring.push(4);
    let ring_pop1 = ring.pop();
    let ring_pop2 = ring.pop();
    let ring_repush = ring.push(4);
    let ring_pop3 = ring.pop();
    let ring_pop4 = ring.pop();
    let ring_ok = ring_push1
        && ring_push2
        && ring_push3
        && ring_full
        && !ring_push4
        && ring_pop1 == 1
        && ring_pop2 == 2
        && ring_repush
        && ring_pop3 == 3
        && ring_pop4 == 4;
    ring.free();

    let mut lru = lru_cache_i32_new(2);
    lru.put(1, 10);
    lru.put(2, 20);
    let lru_one = match lru.get(1) {
        Option::Some(value) => value == 10,
        Option::None => false,
    };
    lru.put(3, 30);
    let lru_three = match lru.get(3) {
        Option::Some(value) => value == 30,
        Option::None => false,
    };
    let lru_ok = lru_one
        && lru_three
        && lru.contains(1)
        && !lru.contains(2)
        && lru.len() == 2;
    lru.free();

    let mut tree = btree_map_i32_new();
    let tree_insert5 = tree.insert(5, 50);
    let tree_insert1 = tree.insert(1, 10);
    let tree_insert3 = tree.insert(3, 30);
    let tree_replace = tree.insert(3, 33);
    let tree_get = match tree.get(3) {
        Option::Some(value) => value == 33,
        Option::None => false,
    };
    let tree_remove = match tree.remove(3) {
        Option::Some(value) => value == 33,
        Option::None => false,
    };
    let tree_first = match tree.key_at(0) {
        Option::Some(value) => value == 1,
        Option::None => false,
    };
    let tree_last = match tree.last_key() {
        Option::Some(value) => value == 5,
        Option::None => false,
    };
    let tree_ok = tree_insert5
        && tree_insert1
        && tree_insert3
        && !tree_replace
        && tree_get
        && tree_remove
        && tree.len() == 2
        && tree_first
        && tree_last;
    tree.free();

    let mut sorted = btree_set_i32_new();
    let sorted5 = sorted.insert(5);
    let sorted1 = sorted.insert(1);
    let sorted3 = sorted.insert(3);
    let sorted_first = match sorted.first() {
        Option::Some(value) => value == 1,
        Option::None => false,
    };
    let sorted_last = match sorted.last() {
        Option::Some(value) => value == 5,
        Option::None => false,
    };
    let sorted_contains = sorted.contains(3);
    let sorted_remove = sorted.remove(3);
    let sorted_ok = sorted5
        && sorted1
        && sorted3
        && sorted_first
        && sorted_last
        && sorted_contains
        && sorted_remove
        && sorted.len() == 2;
    sorted.free();

    if vector_ok && queue_ok && stack_ok && array_ok
        && deque_ok && heap_ok && set_ok && iter_ok
        && bits_ok && ring_ok && lru_ok && tree_ok && sorted_ok {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_compress_crypto_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &[
            "core",
            "collections",
            "string",
            "encoding",
            "crypto",
            "compress",
            "time",
        ],
        r#"
module app.main;

import core;
import string;
import encoding;
import crypto;
import compress;

fn main() -> i32 {
    let raw = bytes_from_string("abc");
    let sha_ok = str_eq(
        sha256_hex(&raw),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let sha1_ok = str_eq(
        sha1_hex(&raw),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    let crc_ok = crc32(&raw) == (0x352441c2 as u32);

    let key = bytes_from_string("key");
    let message = bytes_from_string("The quick brown fox jumps over the lazy dog");
    let tag = hmac_sha256(&key, &message);
    let hmac_ok = verify_hmac(&key, &message, &tag);

    let random = random_bytes(16);
    let random_ok = random.len() == 16;
    random.free();

    let gzip = gzip_compress(&raw);
    let unzipped = gzip_decompress(&gzip).unwrap();
    let unzipped_text = unzipped.to_string();
    let gzip_ok = gzip_is_gzip(&gzip) && str_eq(unzipped_text, "abc");

    let zlib = zlib_compress(&raw);
    let inflated = zlib_decompress(&zlib).unwrap();
    let inflated_text = inflated.to_string();
    let zlib_ok = str_eq(inflated_text, "abc");

    let external_gzip =
        hex_decode("1f8b0800000000000003cb48cdc9c9070086a6103605000000").unwrap();
    let external_gzip_out = gzip_decompress(&external_gzip).unwrap();
    let external_gzip_text = external_gzip_out.to_string();
    let external_zlib = hex_decode("789ccb48cdc9c90700062c0215").unwrap();
    let external_zlib_out = zlib_decompress(&external_zlib).unwrap();
    let external_zlib_text = external_zlib_out.to_string();
    let external_ok = str_eq(external_gzip_text, "hello")
        && str_eq(external_zlib_text, "hello");

    let zip = zip_archive_single("x.txt", &raw);
    let compressed_zip = zip_archive_single_compressed("x.txt", &raw);
    let tar = tar_archive_single("x.txt", &raw);
    let zip_archive = zip_open(&zip).unwrap();
    let compressed_archive = zip_open(&compressed_zip).unwrap();
    let zip_name = zip_archive.entry_name(0).unwrap();
    let zip_data = zip_archive.entry_data(0).unwrap();
    let zip_text = zip_data.to_string();
    let compressed_name = compressed_archive.entry_name(0).unwrap();
    let compressed_data = compressed_archive.entry_data(0).unwrap();
    let compressed_text = compressed_data.to_string();
    let tar_archive = tar_open(&tar).unwrap();
    let tar_name = tar_archive.entry_name(0).unwrap();
    let tar_data = tar_archive.entry_data(0).unwrap();
    let tar_text = tar_data.to_string();
    let expected_name = "x.txt";
    let expected_data = "abc";
    let archive_read_ok = zip_archive.entry_count() == 1
        && compressed_archive.entry_count() == 1
        && tar_archive.entry_count() == 1
        && text_equals_ref(&zip_name, &expected_name)
        && text_equals_ref(&compressed_name, &expected_name)
        && text_equals_ref(&tar_name, &expected_name)
        && text_equals_ref(&zip_text, &expected_data)
        && text_equals_ref(&compressed_text, &expected_data)
        && text_equals_ref(&tar_text, &expected_data)
        && compressed_archive.entry_is_deflated(0);
    let zstd = zstd_compress(&raw).unwrap();
    let zstd_roundtrip = zstd_decompress(&zstd).unwrap();
    let zstd_text = zstd_roundtrip.to_string();
    let archive_ok = zip_supported()
        && zip_is_zip(&zip)
        && tar_is_tar(&tar)
        && zstd_supported()
        && zstd_is_zstd(&zstd)
        && str_eq(zstd_text, "abc");
    let crypto_flags = aes_supported() && signature_supported();

    raw.free();
    key.free();
    message.free();
    tag.free();
    gzip.free();
    unzipped.free();
    zlib.free();
    inflated.free();
    external_gzip.free();
    external_gzip_out.free();
    external_zlib.free();
    external_zlib_out.free();
    zstd.free();
    zstd_roundtrip.free();
    zip.free();
    compressed_zip.free();
    tar.free();
    zip_archive.free();
    compressed_archive.free();
    tar_archive.free();
    zip_data.free();
    compressed_data.free();
    tar_data.free();
    unsafe { string_free(zip_name) };
    unsafe { string_free(compressed_name) };
    unsafe { string_free(tar_name) };
    unsafe { string_free(zip_text) };
    unsafe { string_free(compressed_text) };
    unsafe { string_free(tar_text) };

    if sha_ok && sha1_ok && crc_ok && hmac_ok && random_ok
        && gzip_ok && zlib_ok && external_ok && archive_ok
        && archive_read_ok && crypto_flags {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_io_fs_os_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "string", "time", "io", "fs", "os"],
        r#"
module app.main;

import core;
import string;
import io;
import fs;
import os;

async fn main() -> i32 {
    let writer = open("functional-io.txt", "w");
    let writer_ok = writer.is_valid();
    let wrote = writer.write_line("alpha").await;
    writer.close();
    let reader = open("functional-io.txt", "r");
    let line = reader.read_line().await;
    let line_status = line.is_line();
    let line_text = line.text;
    let line_ok = str_eq(line_text, "alpha");
    let io_ok = writer_ok && wrote && line_status && line_ok;
    reader.close();

    let buffer = Buffer::new();
    let buffer = buffer.append_line("io");
    let buffer_text = buffer.into_string();
    let buffer_ok = str_eq(buffer_text, "io\n");

    let fs_wrote = fs_write_string("functional-fs.txt", "fs");
    let fs_read = fs_read_to_string("functional-fs.txt");
    let metadata = fs_metadata("functional-fs.txt");
    let fs_ok = fs_wrote
        && str_eq(fs_read, "fs")
        && metadata.is_file
        && metadata.size == 2;
    let _ = fs_remove_path("functional-fs.txt");
    let _ = fs_remove_path("functional-io.txt");

    let env_wrote = env_set("SAQIMA_FUNCTIONAL_COMPILED", "yes");
    let env_value = env_get("SAQIMA_FUNCTIONAL_COMPILED");
    let env_ok = env_wrote
        && str_eq(env_value, "yes")
        && env_unset("SAQIMA_FUNCTIONAL_COMPILED")
        && !env_has("SAQIMA_FUNCTIONAL_COMPILED");

    if io_ok && buffer_ok && fs_ok && env_ok { 42 } else { 1 }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_sync_thread_async_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "time", "sync", "thread", "async"],
        r#"
module app.main;

import core;
import sync;
import thread;
import async;

async fn main() -> i32 {
    let executor = Executor::new(2);
    let executor_ok = executor.workers() >= 1 && async_supported();

    let mutex = mutex_new(1);
    mutex.lock().await;
    mutex.set(mutex.get() + 1);
    mutex.unlock();
    let mutex_ok = mutex.get() == 2;

    let atomic = atomic_i32_new(10);
    let previous = atomic.fetch_add(5);
    let atomic_ok = previous == 10
        && atomic.load() == 15
        && atomic.compare_exchange(15, 20)
        && atomic.load() == 20;

    let token = Cancellation::new();
    token.cancel();
    let cancel_ok = token.is_cancelled();
    token.reset();
    let reset_ok = !token.is_cancelled();

    let channel = channel_new();
    let sender = channel.sender();
    let receiver = channel.receiver();
    let sent = sender.send(41);
    let received = receiver.recv().await;
    let channel_ok = sent == 0 && received == 41;

    let parallel_ok = parallel_sum(1, 2, 3, 4).await == 10;
    let thread = Thread::current();
    let thread_ok = thread.is_current();
    task_sleep_ms(1).await;

    if executor_ok && mutex_ok && atomic_ok && cancel_ok
        && reset_ok && channel_ok && parallel_ok && thread_ok {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_math_extended_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "math"],
        r#"
module app.main;

import core;
import math;

fn main() -> i32 {
    let gcd_ok = gcd_i64(24 as i64, 18 as i64) == (6 as i64);
    let lcm_ok = lcm_i64(4 as i64, 6 as i64) == (12 as i64);
    let mod_pow_ok = mod_pow_i32(2, 10, 1000) == 24;
    let sqrt_ok = integer_sqrt_i64(80 as i64) == (8 as i64);
    let prime_ok = is_prime_i64(97 as i64) && !is_prime_i64(91 as i64);
    let phi_ok = euler_phi(36) == 12;
    let binom_ok = binomial_i32(5, 2) == 10;
    let round_ok = round_f64(2.6) == 3.0 && trunc_f64(-2.6) == -2.0;
    let float_ok = min_f64(1.0, 2.0) == 1.0 && max_f64(1.0, 2.0) == 2.0
        && hypot_f64(3.0, 4.0) == 5.0 && exp_f64(0.0) == 1.0;

    var stats = stats_new();
    stats.add(1.0);
    stats.add(2.0);
    stats.add(3.0);
    stats.add(4.0);
    let stats_ok = stats.count() == 4 && stats.mean() == 2.5
        && stats.min() == 1.0 && stats.max() == 4.0;

    let a = rational(1 as i64, 2 as i64);
    let b = rational(1 as i64, 3 as i64);
    let sum = a.add(&b);
    let product = a.mul(&b);
    let rational_ok = sum.numerator == (5 as i64) && sum.denominator == (6 as i64)
        && product.numerator == (1 as i64) && product.denominator == (6 as i64);

    let m = matrix2(1.0, 2.0, 3.0, 4.0);
    let det_ok = m.determinant() == -2.0;
    var inverse_ok = false;
    match m.inverse() {
        Option::Some(inv) => {
            let id = m.mul(&inv);
            inverse_ok = id.a > 0.999 && id.a < 1.001 && id.d > 0.999 && id.d < 1.001;
        },
        Option::None => {},
    }

    if gcd_ok && lcm_ok && mod_pow_ok && sqrt_ok && prime_ok && phi_ok
        && binom_ok && round_ok && float_ok && stats_ok && rational_ok
        && det_ok && inverse_ok {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_http_request_response_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &[
            "core",
            "collections",
            "string",
            "encoding",
            "crypto",
            "time",
            "net",
            "http",
        ],
        r#"
module app.main;

import core;
import string;
import http;

async fn client(port: i32) -> i32 {
    let url = url_build("127.0.0.1", port, "/submit");
    let response = http_post(url, "text/plain", "hello body").await;
    let expected = " padded ";
    let ok = response.status == 201 && text_equals_ref(&response.body, &expected);
    response.free();
    if ok { 1 } else { 0 }
}

async fn main() -> i32 {
    let server = server_bind("127.0.0.1", 0);
    let port = server.port();
    let task = spawn(client(port));
    let connection = server.accept().await;
    let method_ok = text_equals(&connection.request.method, "POST");
    let body_ok = text_equals(&connection.request.body, "hello body");
    let content_type = connection.request.header("Content-Type");
    var header_ok = false;
    match content_type {
        Option::Some(value) => {
            header_ok = text_equals(&value, "text/plain");
            unsafe { string_free(value) };
        },
        Option::None => {},
    }
    let responded = connection.respond(201, "text/plain", " padded ").await;
    server.free();
    let client_ok = await task;
    if method_ok && body_ok && header_ok && responded && client_ok == 1 {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_capability_and_error_paths_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &[
            "core",
            "collections",
            "string",
            "encoding",
            "crypto",
            "compress",
            "time",
            "net",
            "http",
        ],
        r#"
module app.main;

import core;
import string;
import encoding;
import crypto;
import compress;
import net;
import http;

fn main() -> i32 {
    let invalid_url = match url_parse("http://:8080/") {
        Option::Some(url) => {
            url.free();
            false
        },
        Option::None => true,
    };
    let bad_port = match url_parse("http://example.com:notaport/") {
        Option::Some(url) => {
            url.free();
            false
        },
        Option::None => true,
    };
    let valid_url = match url_parse("http://example.com:8080/a?q=1") {
        Option::Some(url) => {
            let ok = text_equals(&url.host, "example.com")
                && url.port == 8080
                && text_equals(&url.path, "/a")
                && text_equals(&url.query, "q=1");
            url.free();
            ok
        },
        Option::None => false,
    };

    let tls_ok = tls_supported();

    let capabilities = http_supported()
        && websocket_supported()
        && zstd_supported()
        && aes_supported()
        && signature_supported();

    let bad_base64 = match base64_decode("***") {
        Option::Some(bytes) => {
            bytes.free();
            false
        },
        Option::None => true,
    };
    let bad_hex = match hex_decode("zz") {
        Option::Some(bytes) => {
            bytes.free();
            false
        },
        Option::None => true,
    };
    let bad_json = !json_is_valid("{bad}");
    let bad_ip = match ip_parse("999.1.2.3") {
        Option::Some(_) => false,
        Option::None => true,
    };
    let good_ip = match ip_parse("127.0.0.1") {
        Option::Some(address) => {
            ip_is_private(&address) && str_eq(ip_to_string(&address), "127.0.0.1")
        },
        Option::None => false,
    };

    if invalid_url && bad_port && valid_url && tls_ok && capabilities
        && bad_base64 && bad_hex && bad_json && bad_ip && good_ip {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}

#[test]
fn compiled_test_log_debug_tools_functional() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_program(
        directory.path(),
        &["core", "string", "time", "test", "log", "debug"],
        r#"
module app.main;

import core;
import string;
import test;
import log;
import debug;

fn always_true() -> bool {
    true
}

fn non_negative(value: i32) -> bool {
    value >= 0
}

fn forty_two() -> i32 {
    42
}

fn main() -> i32 {
    let mut suite = TestSuite::new();
    let ran = suite.run("always", always_true);
    let suite_ok = ran
        && suite.is_success()
        && suite.total() == 1;
    let summary = suite.summary();
    let summary_ok = text_contains_ref(&summary, "1 passed");
    unsafe { string_free(summary) };

    let mut fuzz = Fuzz::new(42);
    let fuzz_ran = fuzz.run(25, non_negative);
    let fuzz_next = fuzz.next_below(10);
    let fuzz_ok = fuzz_ran && fuzz_next >= 0;

    let mut clock = MockClock::new();
    clock.advance_ms(25);
    clock.advance_ns(5);
    let clock_ok = clock.now_ns() == 25000005;

    let mut counter = MockCounter::new(10);
    let counter_value = counter.call(5);
    let counter_calls = counter.calls();
    let counter_ok = counter_value == 15 && counter_calls == 1;
    counter.reset();
    let reset_ok = counter.value() == 0;

    let mut benchmark = Benchmark::start();
    benchmark.record(10);
    let benchmark_ok = benchmark.iterations == 10
        && benchmark.nanos_per_iteration() >= 0;

    let level_ok = level_rank(Level::Error) > level_rank(Level::Info)
        && str_eq(level_name(Level::Info), "INFO");
    let logger = Logger::new(Level::Info);
    logger.info("compiled functional");

    let span = Span::start("compiled");
    let report = span.finish();
    let span_ok = text_len_ref(&report) > 0;
    unsafe { string_free(report) };
    let profile_ok = profile("profile", forty_two) == 42;
    let mut stopwatch = Stopwatch::start();
    stopwatch.reset();
    let debug_ok = stopwatch.elapsed_ns() >= 0;

    if suite_ok && summary_ok && fuzz_ok && clock_ok && counter_ok
        && reset_ok && benchmark_ok && level_ok && span_ok
        && profile_ok && debug_ok {
        42
    } else {
        1
    }
}
"#,
    );
    run_program(&app, directory.path(), 42);
}
