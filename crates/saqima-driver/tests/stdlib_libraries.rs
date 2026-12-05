//! End-to-end tests for the complete Saqima standard library and the three
//! official toolchain modules.

use std::path::Path;

use saqima_codegen_llvm::{CodegenOptions, OptLevel};
use saqima_driver::Project;

const MODULES: &[&str] = &[
    "core",
    "collections",
    "iter",
    "string",
    "math",
    "io",
    "fs",
    "os",
    "sync",
    "thread",
    "async",
    "net",
    "http",
    "encoding",
    "compress",
    "crypto",
    "time",
    "test",
    "log",
    "debug",
    "cli",
];

fn options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn copy_standard_library(directory: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src");
    for module in MODULES {
        let file = format!("{module}.sqi");
        std::fs::copy(source.join(&file), directory.join(&file)).unwrap();
    }
}

#[test]
fn every_standard_library_and_tool_module_is_present() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src");
    for module in MODULES {
        let path = source.join(format!("{module}.sqi"));
        assert!(path.is_file(), "missing standard-library module: {path:?}");
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(
            contents.contains(&format!("module {module};")),
            "module declaration missing in {path:?}"
        );
    }
    assert_eq!(MODULES.len(), 21, "18 libraries + 3 toolchain tools");
}

#[test]
fn the_whole_standard_library_checks_without_diagnostics() {
    let directory = tempfile::tempdir().unwrap();
    copy_standard_library(directory.path());
    std::fs::write(
        directory.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;
        import iter;
        import string;
        import math;
        import io;
        import fs;
        import os;
        import sync;
        import thread;
        import async;
        import net;
        import http;
        import encoding;
        import compress;
        import crypto;
        import time;
        import test;
        import log;
        import debug;
        import cli;

        fn main() -> i32 {
            42
        }
        "#,
    )
    .unwrap();
    let project = Project::load(directory.path()).unwrap();
    let checked = project.check();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    assert!(
        checked.codegen_preflight().is_empty(),
        "{:?}",
        checked.codegen_preflight()
    );
    assert_eq!(checked.modules.len(), MODULES.len() + 1);
}

#[test]
fn the_whole_standard_library_builds_and_runs() {
    let directory = tempfile::tempdir().unwrap();
    copy_standard_library(directory.path());
    std::fs::write(
        directory.path().join("main.sqi"),
        r#"
module app.main;
import core;
import collections;
import iter;
import string;
import math;
import io;
import fs;
import os;
import sync;
import thread;
import async;
import net;
import http;
import encoding;
import compress;
import crypto;
import time;
import test;
import log;
import debug;
import cli;

fn always_true() -> bool { true }
fn non_negative(value: i32) -> bool { value >= 0 }

async fn tcp_echo_client(port: i32) -> i32 {
    let stream = tcp_connect("127.0.0.1", port).await;
    if !stream.is_valid() { return 0; }
    let sent = stream.write_line("ping").await;
    let line = stream.read_line().await;
    let is_line = line.is_line();
    let ok = sent && is_line && str_eq(line.line, "pong");
    stream.free();
    if ok { 1 } else { 0 }
}

async fn http_client(port: i32) -> i32 {
    let url = url_build("127.0.0.1", port, "/health");
    let response = http_get(url).await;
    let success = response.is_success();
    let body_ok = text_equals(&response.body, "ok");
    response.free();
    if success && body_ok { 1 } else { 0 }
}

async fn websocket_client(port: i32) -> i32 {
    let socket = websocket_connect("127.0.0.1", port, "/chat").await;
    if socket.is_none() {
        return 0;
    }
    let ws = socket.unwrap();
    let sent = ws.send_text("ping").await;
    let reply = ws.read_text().await;
    let reply_ok = match reply {
        Option::Some(text) => str_eq(text, "pong"),
        Option::None => false,
    };
    let _ = ws.close().await;
    ws.free();
    if sent && reply_ok { 1 } else { 0 }
}

async fn main() -> i32 {
    let mut stack = i32_stack_new();
    let s1 = stack.push(1);
    let s2 = stack.push(2);
    let stack_pop1 = stack.pop();
    let stack_pop2 = stack.pop();
    let stack_ok = s1 && s2 && stack_pop1 == 2 && stack_pop2 == 1;
    stack.free();

    let mut heap = i32_heap_new();
    let h1 = heap.push(3);
    let h2 = heap.push(9);
    let h3 = heap.push(1);
    let heap_peek = heap.peek();
    let heap_pop = heap.pop();
    let heap_ok = h1 && h2 && h3 && heap_peek == 9 && heap_pop == 9;
    heap.free();

    let mut set = hash_set_i32_new();
    let set_new = set.insert(7);
    let set_again = set.insert(7);
    let set_ok = set_new && !set_again && set.contains(7);
    set.free();

    var range_sum = 0;
    for value in range(0, 5) { range_sum = range_sum + value; }
    let iter_ok = range_sum == 10;

    let joined = text_concat("std", "lib");
    let upper = text_upper("saqima");
    let string_ok = str_eq(joined, "stdlib") && str_eq(upper, "SAQIMA");

    let math_ok = gcd(54, 24) == 6 && pow_i32(2, 10) == 1024 && sqrt_i32(144) == 12;

    let writer = open("stdlib-io-test.txt", "w");
    let writer_ok = writer.is_valid();
    let wrote = writer.write_line("io").await;
    writer.close();
    let reader = open("stdlib-io-test.txt", "r");
    let line = reader.read_line().await;
    let is_line = line.is_line();
    let buffer = Buffer::new();
    let appended = buffer.append("io");
    let buffer_text = appended.into_string();
    let io_ok = writer_ok && wrote && is_line && str_eq(line.text, "io")
        && str_eq(buffer_text, "io");
    reader.close();

    let _ = fs_remove_path("stdlib-fs-test.txt");
    let fs_wrote = fs_write_string("stdlib-fs-test.txt", "fs");
    let fs_read = fs_read_to_string("stdlib-fs-test.txt");
    let fs_meta = fs_metadata("stdlib-fs-test.txt");
    let fs_ok = fs_wrote && str_eq(fs_read, "fs") && fs_meta.is_file && fs_meta.size == 2;
    let _ = fs_remove_path("stdlib-fs-test.txt");

    let env_set_ok = env_set("SAQIMA_STDLIB_TEST", "yes");
    let env_value = env_get("SAQIMA_STDLIB_TEST");
    let env_ok = env_set_ok && str_eq(env_value, "yes") && env_unset("SAQIMA_STDLIB_TEST");

    let mutex = mutex_new(1);
    mutex.lock().await;
    mutex.set(mutex.get() + 1);
    mutex.unlock();
    let sync_ok = mutex.get() == 2;
    mutex.free();

    let channel = channel_new();
    let sender = channel.sender();
    let receiver = channel.receiver();
    let sent = sender.send(41);
    let received = receiver.recv().await;
    channel.free();
    let thread_ok = sent == 0 && received == 41 && parallel_sum(1, 2, 3, 4).await == 10;

    let token = Cancellation::new();
    token.cancel();
    let async_ok = token.is_cancelled();
    token.free();

    let listener = tcp_bind("127.0.0.1", 0);
    let tcp_port = listener.port();
    let tcp_task = spawn(tcp_echo_client(tcp_port));
    let server = listener.accept().await;
    let request = server.read_line().await;
    let request_is_line = request.is_line();
    let tcp_read_ok = request_is_line && str_eq(request.line, "ping");
    let replied = server.write_line("pong").await;
    server.free();
    listener.free();
    let tcp_client_ok = await tcp_task;
    let net_ok = tcp_port > 0 && tcp_read_ok && replied && tcp_client_ok == 1;

    let http_server = server_bind("127.0.0.1", 0);
    let http_port = http_server.port();
    let http_task = spawn(http_client(http_port));
    let connection = http_server.accept().await;
    let method_ok = text_equals(&connection.request.method, "GET");
    let path_ok = text_equals(&connection.request.path, "/health");
    let responded = connection.respond(200, "text/plain", "ok").await;
    http_server.free();
    let http_client_ok = await http_task;
    let http_ok = http_port > 0 && method_ok && path_ok && responded && http_client_ok == 1;

    let ws_server = server_bind("127.0.0.1", 0);
    let ws_port = ws_server.port();
    let ws_task = spawn(websocket_client(ws_port));
    let ws_connection = ws_server.accept().await;
    let upgraded = ws_connection.upgrade_websocket().await;
    var ws_ok = false;
    match upgraded {
        Option::Some(ws) => {
            let message = ws.read_text().await;
            let message_ok = match message {
                Option::Some(text) => str_eq(text, "ping"),
                Option::None => false,
            };
            let replied = ws.send_text("pong").await;
            let _ = ws.close().await;
            ws.free();
            ws_ok = message_ok && replied;
        },
        Option::None => {},
    }
    ws_server.free();
    let ws_client_ok = await ws_task;
    let websocket_ok = websocket_supported() && ws_ok && ws_client_ok == 1;
    let tls_ok = tls_supported();

    let raw = bytes_from_string("hello");
    let b64 = base64_encode(&raw);
    let hex = hex_encode(&raw);
    let encoding_ok = str_eq(b64, "aGVsbG8=")
        && str_eq(hex, "68656c6c6f")
        && json_is_valid("{\"ok\":true}");
    raw.free();

    let compressed = bytes_from_string("compress me");
    let gz = gzip_compress(&compressed);
    let ungz = gzip_decompress(&gz);
    let ungz_bytes = ungz.unwrap();
    let ungz_text = ungz_bytes.to_string();
    let zipped = zip_archive_single("x.txt", &compressed);
    let zstd = zstd_compress(&compressed).unwrap();
    let unzstd = zstd_decompress(&zstd).unwrap();
    let unzstd_text = unzstd.to_string();
    let compress_ok = gzip_is_gzip(&gz)
        && str_eq(ungz_text, "compress me")
        && zip_supported()
        && zip_is_zip(&zipped)
        && zstd_supported()
        && zstd_is_zstd(&zstd)
        && str_eq(unzstd_text, "compress me");
    compressed.free();
    gz.free();
    ungz_bytes.free();
    zipped.free();
    zstd.free();
    unzstd.free();

    let digest_input = bytes_from_string("abc");
    let digest = sha256_hex(&digest_input);
    let aes_key = hex_decode("000102030405060708090a0b0c0d0e0f").unwrap();
    let aes_block = hex_decode("00112233445566778899aabbccddeeff").unwrap();
    let aes_encrypted = aes_encrypt_block(&aes_key, &aes_block).unwrap();
    let aes_hex = hex_encode(&aes_encrypted);
    let aes_nonce = hex_decode("000102030405060708090a0b0c0d0e0f").unwrap();
    let aes_plaintext = bytes_from_string("hello aes");
    let aes_ciphertext = aes_encrypt(&aes_key, &aes_nonce, &aes_plaintext).unwrap();
    let aes_decrypted = aes_decrypt(&aes_key, &aes_nonce, &aes_ciphertext).unwrap();
    let aes_text = aes_decrypted.to_string();
    let signing_pair = signature_keypair().unwrap();
    let signed_message = bytes_from_string("sign me");
    let signature = sign(&signing_pair.private, &signed_message).unwrap();
    let tampered_message = bytes_from_string("other");
    let signature_ok = signature_supported()
        && verify(&signing_pair.public, &signed_message, &signature)
        && !verify(&signing_pair.public, &tampered_message, &signature);
    let crypto_ok = str_eq(digest, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        && aes_supported()
        && str_eq(aes_hex, "69c4e0d86a7b0430d8cdb78070b4c55a")
        && str_eq(aes_text, "hello aes")
        && signature_ok;
    aes_key.free();
    aes_block.free();
    aes_encrypted.free();
    aes_nonce.free();
    aes_plaintext.free();
    aes_ciphertext.free();
    aes_decrypted.free();
    signing_pair.free();
    signed_message.free();
    signature.free();
    tampered_message.free();

    let date = date_from_days(0);
    let duration = Duration::from_secs(2);
    let time_ok = date.year == 1970 && date.day == 1 && duration.as_ms() == 2000
        && str_eq(format_epoch(0, 0, "%Y-%m-%d"), "1970-01-01");

    let mut suite = TestSuite::new();
    let ran = suite.run("always", always_true);
    let suite_ok = ran && suite.is_success();
    let mut fuzz = Fuzz::new(42);
    let fuzz_ok = fuzz.run(20, non_negative);

    let logger = Logger::new(Level::Info);
    logger.info("stdlib smoke");
    let span = Span::start("smoke");
    let report = span.finish();
    let report_len = text_len_ref(&report);
    let args = Args::new();
    let tools_ok = suite_ok && fuzz_ok && report_len > 0 && args.len() >= 1;

    unsafe { string_free(report) };
    if stack_ok && heap_ok && set_ok && iter_ok && string_ok && math_ok
        && io_ok && fs_ok && env_ok && sync_ok && thread_ok && async_ok
        && net_ok && http_ok && websocket_ok && tls_ok && encoding_ok
        && compress_ok && crypto_ok && time_ok && tools_ok
    {
        42
    } else {
        1
    }
}
        "#,
    )
    .unwrap();
    let project = Project::load(directory.path()).unwrap();
    let output = directory.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = std::process::Command::new(&output)
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
