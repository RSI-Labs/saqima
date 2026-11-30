//! Integration tests for the compiled `std` modules.

use std::process::Command;

use saqima_codegen_llvm::{AllocatorMode, CodegenOptions, OptLevel};
use saqima_driver::Project;

fn options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

#[test]
fn builds_and_runs_std_time_module() {
    let dir = tempfile::tempdir().unwrap();
    let library =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/time.sqi");
    std::fs::copy(library, dir.path().join("time.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import time;

        async fn main() -> i32 {
            let start = now_ns();
            let deadline = deadline_after_ms(30);
            sleep_ms(30).await;
            let elapsed = elapsed_ms(start);
            let ok = elapsed >= 10
                && is_past(deadline)
                && now_ms() > 0
                && now_ns() > start;
            if ok { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
}

#[test]
fn builds_and_runs_std_core_module() {
    let dir = tempfile::tempdir().unwrap();
    let library =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(library, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;

        fn main() -> i32 {
            let some_a: Option<i32> = Option::Some(42);
            let none_b: Option<i32> = Option::None;
            let some_c: Option<i32> = Option::Some(42);
            let none_d: Option<i32> = Option::None;
            let some_e: Option<i32> = Option::Some(42);

            let ok_a: Result<i32, i32> = Result::Ok(42);
            let err_b: Result<i32, i32> = Result::Err(9);
            let ok_c: Result<i32, i32> = Result::Ok(42);
            let err_d: Result<i32, i32> = Result::Err(9);
            let ok_e: Result<i32, i32> = Result::Ok(42);
            let err_f: Result<i32, i32> = Result::Err(9);
            let a = some_a.is_some();
            let b = none_b.is_none();
            let value = some_c.unwrap_or(0);
            let fallback = none_d.unwrap_or(7);
            let unwrapped = some_e.unwrap();

            let c = ok_a.is_ok();
            let d = err_b.is_err();
            let ok_value = ok_c.unwrap_or(0);
            let err_value = err_d.unwrap_or(7);
            let unwrapped_result = ok_e.unwrap();
            if a && b && value == 42 && fallback == 7 && unwrapped == 42
                && c && d && ok_value == 42 && err_value == 7 && unwrapped_result == 42
            {
                42
            } else {
                1
            }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
}

#[test]
fn builds_and_runs_std_collections_module() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut vec = i32_vec_new();
            var ok = true;
            var i = 0;
            while i < 40 {
                if !vec.push(i * 3) { ok = false; }
                i = i + 1;
            }
            let len_ok = vec.len() == 40 && vec.capacity() >= 40;
            let get_ok = vec.get(0) == 0 && vec.get(20) == 60 && vec.get(39) == 117;
            let set_done = vec.set(20, 777);
            let set_ok = set_done && vec.get(20) == 777;
            let popped = vec.pop();
            let pop_ok = popped == 117 && vec.len() == 39;
            vec.clear();
            let clear_ok = vec.is_empty();
            vec.free();

            let mut queue = i32_queue_new();
            var qok = true;
            var j = 0;
            while j < 10 {
                if !queue.push(j) { qok = false; }
                j = j + 1;
            }
            let q1 = queue.pop();
            let q2 = queue.pop();
            let q3 = queue.pop();
            let qlen = queue.len();
            queue.push(10);
            let q4 = queue.pop();
            let q_ok = q1 == 0 && q2 == 1 && q3 == 2
                && qlen == 7 && q4 == 3 && queue.len() == 7;
            queue.free();

            let live_free = allocator_live_count() == 0;
            if ok && len_ok && get_ok && set_ok && pop_ok && clear_ok && qok && q_ok && live_free {
                42
            } else {
                1
            }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_io_module() {
    let dir = tempfile::tempdir().unwrap();
    let library =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/io.sqi");
    std::fs::copy(library, dir.path().join("io.sqi")).unwrap();
    let file = dir.path().join("lines.txt");
    std::fs::write(
        dir.path().join("main.sqi"),
        format!(
            r#"
        module app.main;
        import io;

        async fn main() -> i32 {{
            let writer = open("{}", "w");
            let writer_ok = writer.is_valid();
            var wrote_first = false;
            var wrote_second = false;
            if writer_ok {{
                wrote_first = writer.write_line("alpha").await;
                wrote_second = writer.write_line("beta").await;
                writer.close();
            }}

            let appender = open("{}", "a");
            let appender_ok = appender.is_valid();
            var appended = false;
            if appender_ok {{
                appended = appender.write_line("gamma").await;
                appender.close();
            }}

            let reader = open("{}", "r");
            let reader_ok = reader.is_valid();
            var first_ok = false;
            var second_ok = false;
            var third_ok = false;
            var eof_ok = false;
            var text_ok = false;
            if reader_ok {{
                let first = reader.read_line().await;
                let second = reader.read_line().await;
                let third = reader.read_line().await;
                let eof = reader.read_line().await;
                first_ok = first.is_line();
                second_ok = second.is_line();
                third_ok = third.is_line();
                eof_ok = eof.is_eof();
                let first_text = first.text;
                let second_text = second.text;
                let third_text = third.text;
                text_ok = str_eq(first_text, "alpha")
                    && str_eq(second_text, "beta")
                    && str_eq(third_text, "gamma");
                reader.close();
            }}

            let result = if !writer_ok {{
                1
            }} else if !appender_ok {{
                2
            }} else if !reader_ok {{
                3
            }} else if wrote_first && wrote_second && appended
                && first_ok && second_ok && third_ok && eof_ok && text_ok
            {{
                42
            }} else {{
                4
            }};
            result
        }}
        "#,
            file.display(),
            file.display(),
            file.display()
        ),
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
}
