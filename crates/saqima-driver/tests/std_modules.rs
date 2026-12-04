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

        fn parse(value: i32) -> Result<i32, i32> {
            if value < 0 {
                return Result::Err(7);
            }
            Result::Ok(value + 1)
        }

        fn double_parsed(value: i32) -> Result<i32, i32> {
            let parsed = parse(value)?;
            Result::Ok(parsed * 2)
        }

        fn maybe(value: i32) -> Option<i32> {
            if value < 0 {
                return Option::None;
            }
            Option::Some(value)
        }

        fn maybe_double(value: i32) -> Option<i32> {
            let inner = maybe(value)?;
            Option::Some(inner * 2)
        }

        fn main() -> i32 {
            let some: Option<i32> = Option::Some(42);
            let none: Option<i32> = Option::None;
            let a = some.is_some();
            let b = none.is_none();

            let good: Result<i32, i32> = Result::Ok(9);
            let bad: Result<i32, i32> = Result::Err(5);
            let good_ok: Option<i32> = good.ok();
            let bad_err: Option<i32> = bad.err();
            let c = good_ok.is_some();
            let d = bad_err.is_some();
            let good_value = good_ok.unwrap_or(0);
            let bad_value = bad_err.unwrap_or(0);

            let r1: Result<i32, i32> = double_parsed(20);
            let r2: Result<i32, i32> = double_parsed(-1);
            let r1v = match r1 { Result::Ok(v) => v, Result::Err(e) => e };
            let r2v = match r2 { Result::Ok(v) => v, Result::Err(e) => e };

            let o1: Option<i32> = maybe_double(21);
            let o2: Option<i32> = maybe_double(-1);
            let o1v = match o1 { Option::Some(v) => v, Option::None => -1 };
            let o2v = match o2 { Option::Some(v) => v, Option::None => -1 };

            if a && b && c && d && good_value == 9 && bad_value == 5
                && r1v == 42 && r2v == 7 && o1v == 42 && o2v == -1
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
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_collections_module() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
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
fn builds_and_runs_std_vec_slice() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(10);
            let _ = values.push(20);
            let _ = values.push(30);
            let _ = values.push(40);
            let slice = &values[1..3];
            let indexed = slice[0] + slice[1];
            var sum = 0;
            for value in slice { sum = sum + value; }
            values.free();
            indexed + sum
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(100),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn vec_slice_range_beyond_len_traps() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(10);
            let _ = values.push(20);
            let _ = values.push(30);
            let _ = values.push(40);
            let slice = &values[1..9];
            slice[0]
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(101),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("out of bounds"));
}

#[test]
fn builds_and_runs_std_vec_empty_slice() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(10);
            let _ = values.push(20);
            let _ = values.push(30);
            let _ = values.push(40);
            let slice = &values[2..2];
            var sum = 0;
            for value in slice { sum = sum + value; }
            values.free();
            sum
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn builds_and_runs_std_generic_hash_map() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn hash_key(value: &i32) -> i64 {
            let raw = *value;
            (raw as i64) * 2654435761
        }

        fn eq_key(left: &i32, right: &i32) -> bool {
            *left == *right
        }

        fn main() -> i32 {
            let mut map: HashMap<i32, i32> = hash_map_new_i32();
            let _ = map.insert(1, 10, hash_key, eq_key);
            let _ = map.insert(2, 20, hash_key, eq_key);
            let _ = map.insert(1, 11, hash_key, eq_key);
            let one = 1;
            let two = 2;
            let a = match map.get(&one, hash_key, eq_key) {
                Option::Some(value) => value,
                Option::None => 0,
            };
            let b = match map.get(&two, hash_key, eq_key) {
                Option::Some(value) => value,
                Option::None => 0,
            };
            let removed = match map.remove(&two, hash_key, eq_key) {
                Option::Some(value) => value,
                Option::None => 0,
            };
            let missing = match map.get(&two, hash_key, eq_key) {
                Option::Some(_) => false,
                Option::None => true,
            };
            let ok = a == 11 && b == 20 && removed == 20 && missing && map.len() == 1;
            map.free();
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
    assert_eq!(
        result.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn builds_and_runs_std_hash_map_i32() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut map = hash_map_i32_new();
            let _ = map.insert(1, 10);
            let _ = map.insert(2, 20);
            let _ = map.insert(1, 11);
            let a = match map.get(1) { Option::Some(value) => value, Option::None => 0 };
            let b = match map.get(2) { Option::Some(value) => value, Option::None => 0 };
            let replaced = a == 11 && b == 20;
            let removed = match map.remove(2) {
                Option::Some(value) => value,
                Option::None => 0,
            };
            let missing = match map.get(2) { Option::Some(_) => false, Option::None => true };
            let flags = replaced && removed == 20 && missing
                && !map.contains_key(2)
                && map.len() == 1;
            map.clear();
            let cleared = map.is_empty();
            map.free();
            if flags && cleared { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn builds_and_runs_a_user_defined_iterator() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        struct Countdown { next_value: i32 }

        impl Iterator for Countdown {
            type Item = i32;
            fn next(&mut self) -> Option<i32> {
                if self.next_value <= 0 {
                    return Option::None;
                }
                let value = self.next_value;
                self.next_value = self.next_value - 1;
                Option::Some(value)
            }
        }

        fn main() -> i32 {
            let countdown = Countdown { next_value: 3 };
            var sum = 0;
            for value in countdown {
                sum = sum + value;
            }
            sum
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(6));
}

#[test]
fn builds_and_runs_std_generic_vec_module() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            var i = 0;
            while i < 20 {
                if !values.push(i * 2) { return 1; }
                i = i + 1;
            }
            let len_ok = values.len() == 20;
            let get_ok = values.get(0) == 0 && values.get(19) == 38;
            let set_ok = values.set(5, 99);
            let set_read = values.get(5) == 99;
            let popped = values.pop();
            let pop_ok = popped == 38 && values.len() == 19;

            var sum = 0;
            for value in &values {
                sum = sum + value;
            }
            let iter_ok = sum == 431;

            values.clear();
            let clear_ok = values.is_empty();
            values.free();
            let live_free = allocator_live_count() == 0;

            if len_ok && get_ok && set_ok && set_read && pop_ok
                && iter_ok && clear_ok && live_free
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
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_generic_vec_async_iteration() {
    let dir = tempfile::tempdir().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../libs/saqima-std/src/collections.sqi");
    std::fs::copy(library, dir.path().join("collections.sqi")).unwrap();
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/core.sqi");
    std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import collections;

        async fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            var i = 0;
            var pushed = true;
            while i < 20 {
                if !values.push(i * 2) { pushed = false; }
                i = i + 1;
            }
            var sum = 0;
            for value in &values {
                await yield_now();
                sum = sum + value;
            }
            var filtered = 0;
            for value in &values {
                await yield_now();
                if value == 10 { continue; }
                if value == 20 { break; }
                filtered = filtered + value;
            }
            values.free();

            let mut owned: Vec<i32> = vec_new();
            let _ = owned.push(4);
            let _ = owned.push(5);
            var owned_sum = 0;
            for value in owned {
                await yield_now();
                owned_sum = owned_sum + value;
            }
            if pushed && sum == 380 && filtered == 80 && owned_sum == 9 {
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
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_queue_iterator_module() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, dir.path().join(file)).unwrap();
    }
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;

        fn main() -> i32 {
            let mut queue = queue_of(1);
            let _ = queue.push(2);
            let _ = queue.push(3);
            let mut iter = queue.iter();
            let a = iter.next();
            let b = iter.next();
            let c = iter.next();
            let d = iter.next();
            let a_ok = a.unwrap_or(-1) == 1;
            let b_ok = b.unwrap_or(-1) == 2;
            let c_ok = c.unwrap_or(-1) == 3;
            let d_ok = d.is_none();
            queue.free();

            let mut drained = queue_of(10);
            let _ = drained.push(11);
            let x = drained.next();
            let y = drained.next();
            let z = drained.next();
            let x_ok = x.unwrap_or(-1) == 10;
            let y_ok = y.unwrap_or(-1) == 11;
            let z_ok = z.is_none();
            drained.free();

            let mut values: Vec<i32> = vec_new();
            let _ = values.push(7);
            let _ = values.push(8);
            let mut viter = values.iter();
            let v1 = viter.next();
            let v2 = viter.next();
            let v3 = viter.next();
            let v_ok = v1.unwrap_or(-1) == 7
                && v2.unwrap_or(-1) == 8
                && v3.is_none();
            values.free();

            if a_ok && b_ok && c_ok && d_ok
                && x_ok && y_ok && z_ok && v_ok
                && allocator_live_count() == 0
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
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_queue_compaction_module() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, dir.path().join(file)).unwrap();
    }
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;

        fn main() -> i32 {
            let mut queue = queue_of(0);
            var i = 1;
            while i < 64 {
                let _ = queue.push(i);
                i = i + 1;
            }
            let initial_backing = queue.backing_len();
            let initial_capacity = queue.capacity();

            var order_ok = true;
            var expected = 0;
            var popped = 0;
            while popped < 48 {
                let value = queue.try_pop();
                if value.unwrap_or(-1) != expected { order_ok = false; }
                expected = expected + 1;
                popped = popped + 1;
            }
            let compacted_backing = queue.backing_len();
            let remaining = queue.len();
            let bounded = compacted_backing <= 32
                && compacted_backing < initial_backing
                && initial_capacity >= initial_backing;
            let remaining_ok = remaining == 16;

            var tail_ok = true;
            let mut index = 0;
            while index < remaining {
                let value = queue.try_pop();
                if value.unwrap_or(-1) != expected { tail_ok = false; }
                expected = expected + 1;
                index = index + 1;
            }
            let empty_ok = queue.is_empty() && queue.backing_len() == 0;
            queue.free();

            if order_ok && bounded && remaining_ok && tail_ok && empty_ok
                && allocator_live_count() == 0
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
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_iterator_for_loop() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, dir.path().join(file)).unwrap();
    }
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;

        async fn drain(queue: Queue<i32>) -> i32 {
            scope {
                var total = 0;
                for value in queue {
                    await yield_now();
                    total = total + value;
                }
                total
            }
        }

        async fn main() -> i32 {
            let mut queue = queue_of(1);
            let _ = queue.push(2);
            let _ = queue.push(3);
            var iter_sum = 0;
            for value in queue.iter() {
                await yield_now();
                iter_sum = iter_sum + value;
            }

            var drained = 0;
            for value in queue {
                await yield_now();
                drained = drained + value;
            }

            let mut values: Vec<i32> = vec_new();
            let _ = values.push(4);
            let _ = values.push(5);
            let _ = values.push(6);
            var filtered = 0;
            for value in values.iter() {
                await yield_now();
                if value == 5 { continue; }
                if value == 6 { break; }
                filtered = filtered + value;
            }
            values.free();

            var ignored = 0;
            let mut empty = queue_of(9);
            let _ = empty.try_pop();
            for _ in empty.iter() {
                await yield_now();
                ignored = ignored + 1;
            }

            let mut scoped = queue_of(8);
            let _ = scoped.push(9);
            let scoped_sum = drain(scoped).await;

            if iter_sum == 6 && drained == 6 && filtered == 4
                && ignored == 0 && scoped_sum == 17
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
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_map_filter_adapters() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, dir.path().join(file)).unwrap();
    }
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;

        fn double(value: &i32) -> i32 { *value * 2 }
        fn increment(value: &i32) -> i32 { *value + 1 }
        fn is_even(value: &i32) -> bool { *value % 2 == 0 }
        fn is_odd(value: &i32) -> bool { *value % 2 == 1 }
        fn is_small(value: &i32) -> bool { *value < 10 }

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(1);
            let _ = values.push(2);
            let _ = values.push(3);
            let _ = values.push(4);
            let _ = values.push(5);

            var mapped_sum = 0;
            for value in values.iter().map(double) {
                mapped_sum = mapped_sum + value;
            }

            var filtered_sum = 0;
            for value in values.iter().filter(is_even) {
                filtered_sum = filtered_sum + value;
            }

            var chained = 0;
            for value in values.iter().filter(is_odd).map(double) {
                chained = chained + value;
            }

            var four_stage = 0;
            for value in values.iter().filter(is_even).map(double).filter(is_small).map(increment) {
                four_stage = four_stage + value;
            }

            let direct = values.iter().map(double);
            let first = direct.next();
            let second = direct.next();
            let direct_ok = first.unwrap_or(-1) == 2 && second.unwrap_or(-1) == 4;

            values.free();

            let mut queue = queue_of(1);
            let _ = queue.push(2);
            let _ = queue.push(3);
            let _ = queue.push(4);
            var queue_mapped = 0;
            for value in queue.iter().map(double) {
                queue_mapped = queue_mapped + value;
            }
            var queue_filtered = 0;
            for value in queue.iter().filter(is_even) {
                queue_filtered = queue_filtered + value;
            }
            queue.free();

            let live = allocator_live_count();
            if mapped_sum == 30 && filtered_sum == 6 && chained == 18
                && four_stage == 14 && direct_ok
                && queue_mapped == 20 && queue_filtered == 6 && live == 0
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
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_std_closure_adapters() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, dir.path().join(file)).unwrap();
    }
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import core;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(1);
            let _ = values.push(2);
            let _ = values.push(3);
            let _ = values.push(4);
            var mapped = 0;
            for value in values.iter().map(|x| *x * 2) {
                mapped = mapped + value;
            }
            var filtered = 0;
            for value in values.iter().filter(|x| *x % 2 == 0) {
                filtered = filtered + value;
            }
            values.free();
            if mapped == 20 && filtered == 6 { 42 } else { 1 }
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

#[test]
fn compiled_file_line_owns_and_releases_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let library =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/io.sqi");
    std::fs::copy(library, dir.path().join("io.sqi")).unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import io;

        async fn main() -> i32 {
            let writer = open("owned-lines.txt", "w");
            let _ = writer.write_line("owned").await;
            writer.close();

            let reader = open("owned-lines.txt", "r");
            let line = reader.read_line().await;
            let content_ok = line.is_line() && str_eq_ref(&line.text, "owned");
            let before = allocator_live_count();
            line.free();
            let after = allocator_live_count();
            reader.close();
            println_i64(before);
            println_i64(after);
            if content_ok && before == 1 && after == 0 { 42 } else { 2 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = dir.path().join("owned-line");
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stdout), "1\n0\n");
}

#[test]
fn compiled_file_lines_survive_ring_reuse_and_close() {
    let dir = tempfile::tempdir().unwrap();
    let library =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src/io.sqi");
    std::fs::copy(library, dir.path().join("io.sqi")).unwrap();
    std::fs::write(
        dir.path().join("stable-lines.txt"),
        "line-1\nline-2\nline-3\nline-4\nline-5\nline-6\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import io;

        async fn main() -> i32 {
            let reader = open("stable-lines.txt", "r");
            if !reader.is_valid() {
                return 1;
            }
            // More reads than the runtime line-ring has slots.
            let first = reader.read_line().await;
            let first_ok = first.is_line();
            let first_text = first.text;
            let second = reader.read_line().await;
            let second_ok = second.is_line();
            let second_text = second.text;
            let third = reader.read_line().await;
            let third_text = third.text;
            let fourth = reader.read_line().await;
            let fourth_text = fourth.text;
            let fifth = reader.read_line().await;
            let fifth_text = fifth.text;
            let sixth = reader.read_line().await;
            let sixth_ok = sixth.is_line();
            let sixth_text = sixth.text;
            reader.close();

            // Churn the allocator so a freed handle buffer is likely reused.
            var i = 0;
            while i < 8 {
                let churn = open("stable-lines.txt", "r");
                if churn.is_valid() {
                    let _ = churn.read_line().await;
                    churn.close();
                }
                i = i + 1;
            }

            let ok = first_ok
                && second_ok
                && sixth_ok
                && str_eq(first_text, "line-1")
                && str_eq(second_text, "line-2")
                && str_eq(third_text, "line-3")
                && str_eq(fourth_text, "line-4")
                && str_eq(fifth_text, "line-5")
                && str_eq(sixth_text, "line-6");
            if ok { 42 } else { 2 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
