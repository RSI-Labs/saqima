//! Broad compiler/codegen stress coverage.
//!
//! The table is intentionally repetitive in style but diverse in constructs:
//! arithmetic, control flow, arrays, structs, enums, generics, traits, dyn
//! dispatch, closures, effects, async, scopes, contracts and drop glue.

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

fn run_source(name: &str, source: &str, expected: i32) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.sqi"), source).unwrap();
    let project = Project::load(dir.path()).unwrap();
    let binary = dir.path().join("stress-bin");
    let checked = project.build(&binary, &options()).unwrap();
    assert!(
        checked.is_ok(),
        "{name}: build diagnostics: {:?}",
        checked.diagnostics
    );
    let output = Command::new(&binary).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{name}: stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{name}: unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn async_drop_state_supports_more_than_32_locals() {
    let mut source = String::from("module demo;\nasync fn work() -> i32 {\n");
    for index in 0..33 {
        source.push_str(&format!("    let value{index} = box_new({index});\n"));
    }
    source.push_str(
        "    await yield_now();\n    let _ = box_get(&value0);\n    0\n}\n\
         fn main() -> i32 {\n\
             let task = spawn(work());\n\
             let value = await task;\n\
             println_i64(allocator_live_count());\n\
             value\n\
         }\n",
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.sqi"), source).unwrap();
    let project = Project::load(dir.path()).unwrap();
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let binary = dir.path().join("async-drop-multiword");
    let checked = project.build(&binary, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let output = Command::new(&binary).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn sync_drop_state_supports_more_than_32_locals() {
    let mut source = String::from("module demo;\nfn work() -> i32 {\n");
    for index in 0..33 {
        source.push_str(&format!("    let value{index} = box_new({index});\n"));
    }
    source.push_str(
        "    let _ = box_get(&value0);\n    0\n}\n\
         fn main() -> i32 {\n\
             let value = work();\n\
             println_i64(allocator_live_count());\n\
             value\n\
         }\n",
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.sqi"), source).unwrap();
    let project = Project::load(dir.path()).unwrap();
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let binary = dir.path().join("sync-drop-multiword");
    let checked = project.build(&binary, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let output = Command::new(&binary).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn generic_expression_calls_and_rvalue_field_access() {
    run_source(
        "generic-expression-fields",
        r#"
        module demo;
        fn id<T>(value: T) -> T { value }
        struct W<T> { value: T }
        fn main() -> i32 {
            let wrapped = W<i32> { value: 42 };
            id<W<i32>>(wrapped).value
        }
        "#,
        42,
    );
}

#[test]
fn range_values_iterate_exclusive_and_inclusive() {
    run_source(
        "range-values",
        r#"
        module demo;
        fn main() -> i32 {
            let exclusive = 1..4;
            let inclusive = 1..=3;
            var sum = 0;
            for value in exclusive { sum = sum + value; }
            for value in inclusive { sum = sum + value; }
            sum
        }
        "#,
        12,
    );
}

#[test]
fn slice_expressions_index_and_iterate() {
    run_source(
        "slice-expressions",
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 30, 40];
            let slice = &values[1..3];
            let indexed = slice[0] + slice[1];
            var sum = 0;
            for value in slice {
                sum = sum + value;
            }
            indexed + sum
        }
        "#,
        100,
    );
}

#[test]
fn tuple_expressions_types_and_field_access() {
    run_source(
        "tuple-expressions",
        r#"
        module demo;
        fn pair() -> (i32, i32) { (40, 2) }
        fn main() -> i32 {
            let local = (40, 2);
            let annotated: (i32, i32) = pair();
            let sum = match local { (a, b) => a + b };
            sum + annotated.0 - 40
        }
        "#,
        42,
    );
}

#[test]
fn place_assignments_cover_arrays_fields_and_mut_refs() {
    run_source(
        "place-assignments",
        r#"
        module demo;
        struct P { x: i32 }
        fn set(r: &mut P) {
            r.x = 42;
        }
        fn main() -> i32 {
            let mut values = [1, 2, 3];
            values[1] = 40;
            let view = &values[1];
            let mut p = P { x: 2 };
            set(&mut p);
            *view + p.x
        }
        "#,
        82,
    );
}

#[test]
fn expression_and_control_flow_matrix() {
    let cases: &[(&str, &str, i32)] = &[
        (
            "precedence",
            "module demo; fn main() -> i32 { 1 + 2 * 3 - 4 / 2 + 37 }",
            42,
        ),
        (
            "bit-operators",
            "module demo; fn main() -> i32 { ((5 & 3) | 8) ^ 1 }",
            8,
        ),
        (
            "shifts",
            "module demo; fn main() -> i32 { (1 << 5) + (64 >> 3) }",
            40,
        ),
        (
            "comparisons",
            "module demo; fn main() -> i32 { if 1 < 2 && 2 <= 2 && 3 != 4 { 42 } else { 0 } }",
            42,
        ),
        (
            "while-break-continue",
            r#"
            module demo;
            fn main() -> i32 {
                var i = 0;
                var sum = 0;
                while i < 10 {
                    i = i + 1;
                    if i == 3 { continue; }
                    if i == 8 { break; }
                    sum = sum + i;
                }
                sum
            }
            "#,
            25,
        ),
        (
            "nested-loops",
            r#"
            module demo;
            fn main() -> i32 {
                var i = 0;
                var sum = 0;
                while i < 5 {
                    var j = 0;
                    while j < 3 {
                        sum = sum + 1;
                        j = j + 1;
                    }
                    i = i + 1;
                }
                sum
            }
            "#,
            15,
        ),
        (
            "range-inclusive",
            r#"
            module demo;
            fn main() -> i32 {
                var sum = 0;
                for i in 0..=6 { sum = sum + i; }
                sum
            }
            "#,
            21,
        ),
        (
            "array-for-and-index",
            r#"
            module demo;
            fn main() -> i32 {
                let values = [10, 12, 20];
                var sum = 0;
                for value in values { sum = sum + value; }
                sum + values[0]
            }
            "#,
            52,
        ),
        (
            "recursion",
            r#"
            module demo;
            fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
            fn main() -> i32 { fib(9) }
            "#,
            34,
        ),
        (
            "struct-methods",
            r#"
            module demo;
            struct Counter { value: i32 }
            impl Counter {
                fn add(&mut self, delta: i32) -> i32 { self.value = self.value + delta; self.value }
            }
            fn main() -> i32 {
                var c = Counter { value: 40 };
                c.add(2)
            }
            "#,
            42,
        ),
        (
            "enum-match",
            r#"
            module demo;
            enum R { Ok(i32), Err(i32) }
            fn main() -> i32 {
                let r = R::Ok(42);
                match r { R::Ok(v) => v, R::Err(_) => 0 }
            }
            "#,
            42,
        ),
        (
            "generic-function",
            r#"
            module demo;
            fn id<T>(value: T) -> T { value }
            fn main() -> i32 { id::<i32>(42) }
            "#,
            42,
        ),
        (
            "generic-struct",
            r#"
            module demo;
            struct Boxed<T> { value: T }
            fn main() -> i32 { let b = Boxed { value: 42 }; b.value }
            "#,
            42,
        ),
        (
            "trait-static-dispatch",
            r#"
            module demo;
            trait Value { fn value(&self) -> i32; }
            struct Answer { value: i32 }
            impl Value for Answer { fn value(&self) -> i32 { self.value } }
            fn read<T: Value>(value: &T) -> i32 { value.value() }
            fn main() -> i32 { let a = Answer { value: 42 }; read(&a) }
            "#,
            42,
        ),
        (
            "trait-dyn-dispatch",
            r#"
            module demo;
            trait Value { fn value(&self) -> i32; }
            struct Answer { value: i32 }
            impl Value for Answer { fn value(&self) -> i32 { self.value } }
            fn main() -> i32 { let a = Answer { value: 42 }; let d: &dyn Value = &a; d.value() }
            "#,
            42,
        ),
        (
            "closure-call",
            r#"
            module demo;
            fn main() -> i32 {
                let add = |a: i32, b: i32| -> i32 { a + b };
                add(20, 22)
            }
            "#,
            42,
        ),
        (
            "effect-handler",
            r#"
            module demo;
            effect Net { fn get() -> i32; }
            struct Mock { value: i32 }
            impl Net for Mock { fn get(&self) -> i32 { self.value } }
            fn fetch() -> i32 !{Net} { Net.get() }
            fn main() -> i32 { handle Net with Mock { value: 42 } { fetch() } }
            "#,
            42,
        ),
        (
            "async-await",
            r#"
            module demo;
            async fn work() -> i32 { await yield_now(); 42 }
            fn main() -> i32 { let task = spawn(work()); await task }
            "#,
            42,
        ),
        (
            "structured-scope",
            r#"
            module demo;
            async fn work(value: i32) -> i32 { await yield_now(); value }
            fn main() -> i32 {
                scope {
                    let a = spawn(work(20));
                    let b = spawn(work(22));
                    await a + await b
                }
            }
            "#,
            42,
        ),
        (
            "contracts",
            r#"
            module demo;
            fn divide(a: i32, b: i32) -> i32 requires b != 0 ensures result * b == a { a / b }
            fn main() -> i32 { divide(84, 2) }
            "#,
            42,
        ),
        (
            "catch-panic",
            r#"
            module demo;
            fn main() -> i32 {
                catch { panic("boom"); 1 } with message { 42 }
            }
            "#,
            42,
        ),
        (
            "nested-blocks",
            r#"
            module demo;
            fn main() -> i32 {
                let a = { let b = { let c = 20; c }; b + 22 };
                a
            }
            "#,
            42,
        ),
        (
            "many-locals-and-drop-glue",
            r#"
            module demo;
            fn main() -> i32 {
                let a0 = box_new(1);
                let a1 = box_new(2);
                let a2 = box_new(3);
                let a3 = box_new(4);
                let a4 = box_new(5);
                let a5 = box_new(6);
                let a6 = box_new(7);
                let a7 = box_new(8);
                let a8 = box_new(9);
                let a9 = box_new(10);
                let a10 = box_new(11);
                let a11 = box_new(12);
                let a12 = box_new(13);
                let a13 = box_new(14);
                let a14 = box_new(15);
                let a15 = box_new(16);
                let a16 = box_new(17);
                let a17 = box_new(18);
                let a18 = box_new(19);
                let a19 = box_new(20);
                box_get(&a0) + box_get(&a19) + 21
            }
            "#,
            42,
        ),
    ];
    for (name, source, expected) in cases {
        run_source(name, source, *expected);
    }
    println!("stress cases: {}", cases.len());
}

#[test]
fn generated_arithmetic_expression_stress() {
    // Build a long expression without relying on the parser's recursion limit.
    let mut source = String::from("module demo; fn main() -> i32 { 0");
    for value in 1..=100 {
        source.push_str(&format!(" + {value}"));
    }
    source.push_str(" - 5050 + 42 }");
    // The debug compiler uses recursion proportional to the expression tree.
    // Run this intentionally large expression on a generous test stack so it
    // exercises the pipeline instead of the libtest default stack limit.
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || run_source("long-expression", &source, 42))
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn project_stress_across_modules() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("math.sqi"),
        r#"
        module math;
        pub struct Pair { pub left: i32, pub right: i32 }
        pub fn add(a: i32, b: i32) -> i32 { a + b }
        pub fn make(a: i32, b: i32) -> Pair { Pair { left: a, right: b } }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("app.sqi"),
        r#"
        module app.main;
        import math;
        fn main() -> i32 {
            let pair = make(20, 22);
            add(pair.left, pair.right)
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let binary = dir.path().join("project-bin");
    let checked = project.build(&binary, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let output = Command::new(&binary).output().unwrap();
    assert_eq!(output.status.code(), Some(42));
}

#[test]
fn repeated_incremental_builds_keep_running() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let binary = dir.path().join("binary");
    for value in 0..5 {
        let source = format!("module demo; fn main() -> i32 {{ let x = {value}; x + 42 }}");
        std::fs::write(dir.path().join("main.sqi"), source).unwrap();
        let project = Project::load(dir.path()).unwrap();
        let checked = project.build(&binary, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let output = Command::new(&binary).output().unwrap();
        assert_eq!(output.status.code(), Some(42 + value));
    }
    let _ = root;
}

#[test]
fn allocator_tracking_exposes_balanced_drop_glue() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module demo;
        struct Resource { value: i32 }
        fn main() -> i32 {
            let a = box_new(1);
            let b = box_new(2);
            let value = box_get(&a) + box_get(&b);
            println_i64(allocator_live_count());
            value
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let binary = dir.path().join("allocator-bin");
    let checked = project.build(&binary, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let output = Command::new(&binary).output().unwrap();
    // The print happens while both boxes are still live.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2\n");
    assert_eq!(output.status.code(), Some(3));
}
