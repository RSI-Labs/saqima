//! Safety and check/build consistency regressions for the audit findings.
//!
//! These tests deliberately exercise the boundary between safe source code
//! and the runtime: bounds checks, arithmetic traps, ownership cleanup,
//! effect/scope unwinding, match exhaustiveness and codegen-only failures.

use std::process::Command;

use saqima_codegen_llvm::{AllocatorMode, CodegenOptions, OptLevel};
use saqima_driver::{Compiler, Project};

fn codegen_options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn check(source: &str) -> saqima_driver::CheckOutput {
    Compiler::new().check_source(source, "safety")
}

fn assert_check_error(name: &str, source: &str, code: &str) {
    let output = check(source);
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error() && diagnostic.code == code),
        "{name}: expected {code}, got {:?}",
        output
            .diagnostics
            .iter()
            .map(|diagnostic| (&diagnostic.code, &diagnostic.message))
            .collect::<Vec<_>>()
    );
}

fn build_and_run(name: &str, source: &str, options: CodegenOptions) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.sqi"), source).unwrap();
    let project = Project::load(dir.path()).unwrap();
    let binary = dir.path().join("safety-bin");
    let checked = project.build(&binary, &options).unwrap();
    assert!(
        checked.is_ok(),
        "{name}: build diagnostics: {:?}",
        checked.diagnostics
    );
    Command::new(&binary).output().unwrap()
}

fn run_ok(name: &str, source: &str, expected_exit: i32) -> std::process::Output {
    let output = build_and_run(name, source, codegen_options());
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "{name}: stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{name}: unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn short_circuit_does_not_evaluate_rhs() {
    let output = run_ok(
        "short-circuit",
        r#"
        module demo;
        fn side() -> bool { println_i32(99); true }
        fn main() -> i32 {
            if false && side() { println_i32(1); }
            if true || side() { println_i32(2); }
            0
        }
        "#,
        0,
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2\n");
}

#[test]
fn short_circuit_guard_prevents_division_by_zero() {
    let output = run_ok(
        "short-circuit-div",
        r#"
        module demo;
        fn main() -> i32 {
            let zero = 0;
            let guarded = false && (1 / zero == 0);
            if guarded { 1 } else { 0 }
        }
        "#,
        0,
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn non_exhaustive_integer_match_is_rejected() {
    assert_check_error(
        "integer-match",
        "module demo; fn main() -> i32 { let x = 1; match x { 0 => 42 } }",
        "SAQ1037",
    );
}

#[test]
fn non_exhaustive_payload_match_is_rejected() {
    assert_check_error(
        "payload-match",
        r#"
        module demo;
        enum E { Only(i32) }
        fn main() -> i32 { match E::Only(5) { E::Only(0) => 42 } }
        "#,
        "SAQ1037",
    );
}

#[test]
fn user_struct_with_slice_shaped_fields_is_not_indexable() {
    assert_check_error(
        "not-a-slice",
        r#"
        module demo;
        struct NotSlice { base: &[i32; 3], start: i64, end: i64 }
        fn main() -> i32 {
            let values = [1, 2, 3];
            let fake = NotSlice { base: &values, start: 0, end: 3 };
            fake[0]
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn out_of_bounds_index_traps() {
    let output = build_and_run(
        "bounds",
        r#"
        module demo;
        fn main() -> i32 {
            let a = [10, 20, 30];
            println_i32(a[5]);
            0
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("out of bounds"));
}

#[test]
fn slice_out_of_bounds_index_traps() {
    let output = build_and_run(
        "slice-oob",
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 30, 40];
            let slice = &values[1..3];
            slice[2]
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
}

#[test]
fn slice_range_beyond_the_backing_array_traps() {
    let output = build_and_run(
        "slice-range-oob",
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 30, 40];
            let slice = &values[1..9];
            slice[0]
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("out of bounds"));
}

#[test]
fn slice_range_with_start_after_end_traps() {
    let output = build_and_run(
        "slice-range-reversed",
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 30, 40];
            let slice = &values[3..1];
            slice[0]
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("out of bounds"));
}

#[test]
fn empty_slice_iterates_zero_times() {
    run_ok(
        "slice-empty",
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 30, 40];
            let slice = &values[2..2];
            var sum = 0;
            for value in slice { sum = sum + value; }
            sum
        }
        "#,
        0,
    );
}

#[test]
fn negative_index_traps() {
    let output = build_and_run(
        "negative-bounds",
        r#"
        module demo;
        fn main() -> i32 {
            let a = [10, 20, 30];
            let i = -1;
            println_i32(a[i]);
            0
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
}

#[test]
fn division_by_zero_traps() {
    let output = build_and_run(
        "divzero",
        r#"
        module demo;
        fn main() -> i32 {
            let zero = 0;
            1 / zero
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("division"));
}

#[test]
fn oversized_shift_traps() {
    let output = build_and_run(
        "shift",
        r#"
        module demo;
        fn main() -> i32 {
            let shift = 40;
            1 << shift
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
}

#[test]
fn float_to_int_overflow_traps() {
    let output = build_and_run(
        "float-cast-overflow",
        r#"
        module demo;
        fn main() -> i32 {
            let value: f64 = 1e300;
            value as i32
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("float-to-integer conversion"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn negative_float_to_unsigned_traps() {
    let output = build_and_run(
        "float-cast-negative",
        r#"
        module demo;
        fn main() -> i32 {
            let value: f64 = -1.0;
            (value as u32) as i32
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
}

#[test]
fn nan_float_to_int_traps() {
    let output = build_and_run(
        "float-cast-nan",
        r#"
        module demo;
        fn main() -> i32 {
            let value = 0.0 / 0.0;
            value as i32
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
}

#[test]
fn float_to_int_boundary_values_are_defined() {
    run_ok(
        "float-cast-boundaries",
        r#"
        module demo;
        fn main() -> i32 {
            let max = 2147483647.0;
            let min = -2147483648.0;
            let unsigned_max = 4294967295.0;
            if (max as i32) != 2147483647 { return 1; }
            if (min as i32) != -2147483648 { return 2; }
            if (unsigned_max as u32) != 4294967295 { return 3; }
            0
        }
        "#,
        0,
    );
}

#[test]
fn f32_to_u128_uses_a_valid_upper_bound_constant() {
    run_ok(
        "float-cast-u128",
        r#"
        module demo;
        fn main() -> i32 {
            let value: f32 = 3.0e38;
            if (value as u128) == 0 { return 1; }
            0
        }
        "#,
        0,
    );
}

#[test]
fn drop_types_are_not_copy() {
    assert_check_error(
        "copy-drop",
        r#"
        module demo;
        struct R { x: i32 }
        impl Drop for R { fn drop(&mut self) { println_i32(self.x); } }
        fn main() -> i32 {
            let a = R { x: 1 };
            let b = a;
            let c = a;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn consuming_resource_methods_make_handles_non_copy() {
    assert_check_error(
        "handle-copy",
        r#"
        module demo;
        #[non_copy]
        struct Handle { ptr: u64 }
        impl Handle {
            fn free(self) { }
        }
        fn main() -> i32 {
            let h = Handle { ptr: 1 };
            let copy = h;
            h.free();
            copy.free();
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn raw_pointer_builtins_require_unsafe() {
    assert_check_error(
        "raw-ptr",
        r#"
        module demo;
        fn main() -> i32 {
            let p: u64 = 1;
            ptr_load_i32(p)
        }
        "#,
        "SAQ1036",
    );
}

#[test]
fn string_free_builtins_require_unsafe() {
    assert_check_error(
        "safe-string-free",
        r#"
        module demo;
        fn main() -> i32 {
            let text = "owned";
            string_free(text);
            0
        }
        "#,
        "SAQ1036",
    );
}

#[test]
fn question_mark_runs_drop_glue() {
    let output = build_and_run(
        "try-drop",
        r#"
        module demo;
        enum R { Ok(i32), Err(i32) }
        struct D { x: i32 }
        impl Drop for D { fn drop(&mut self) { println_i32(self.x); } }
        fn fail() -> R { R::Err(1) }
        fn work() -> R {
            let d = D { x: 9 };
            let _ = fail()?;
            R::Ok(0)
        }
        fn main() -> i32 { let _ = work(); 0 }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "9\n");
}

#[test]
fn array_and_tuple_of_boxes_release_elements() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "array-tuple-drop",
        r#"
        module demo;
        fn main() -> i32 {
            {
                let values = [box_new(1), box_new(2)];
                let _ = values;
            }
            {
                let pair = (box_new(3), box_new(4));
                let _ = pair;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn array_of_drop_structs_runs_element_drop_in_order() {
    let output = build_and_run(
        "array-drop-order",
        r#"
        module demo;
        struct D { x: i32 }
        impl Drop for D { fn drop(&mut self) { println_i32(self.x); } }
        fn main() -> i32 {
            {
                let values = [D { x: 1 }, D { x: 2 }, D { x: 3 }];
                let _ = values;
            }
            0
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n2\n3\n");
}

#[test]
fn array_fields_and_enum_payloads_release_boxes() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "array-nested-drop",
        r#"
        module demo;
        struct Holder { values: [Box<i32>; 2] }
        enum Payload { Values([Box<i32>; 2]) }
        fn main() -> i32 {
            {
                let holder = Holder { values: [box_new(1), box_new(2)] };
                let _ = holder;
            }
            {
                let payload = Payload::Values([box_new(3), box_new(4)]);
                let _ = payload;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn async_array_of_boxes_releases_elements() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-array-drop",
        r#"
        module demo;
        async fn main() -> i32 {
            {
                let values = [box_new(1), box_new(2)];
                let _ = values;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn async_blocks_and_loop_exits_drop_boxes() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-scope-drop",
        r#"
        module demo;
        async fn main() -> i32 {
            var index = 0;
            while index < 6 {
                let b = box_new(index);
                let _ = b;
                index = index + 1;
                if index < 3 { continue; }
                if index == 4 { break; }
            }
            for value in [1, 2, 3, 4] {
                let b = box_new(value);
                let _ = b;
                if value == 2 { continue; }
                if value == 4 { break; }
            }
            if true {
                let b = box_new(9);
                let _ = b;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn match_pattern_bindings_release_boxes() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "pattern-drop",
        r#"
        module demo;
        struct S { b: Box<i32> }
        enum E { V(Box<i32>) }
        fn main() -> i32 {
            let s = S { b: box_new(7) };
            match s {
                S { b } => { println_i32(box_get(&b)); },
            }
            let e = E::V(box_new(9));
            match e {
                E::V(b) => { println_i32(box_get(&b)); },
            }
            let moved = match E::V(box_new(11)) {
                E::V(value) => value,
            };
            println_i32(box_get(&moved));
            box_free(moved);
            let pair = (box_new(3), box_new(4));
            match pair {
                (a, b) => { println_i32(box_get(&a) + box_get(&b)); },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "7\n9\n11\n7\n0\n");
}

#[test]
fn async_match_pattern_bindings_release_boxes() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-pattern-drop",
        r#"
        module demo;
        struct S { b: Box<i32> }
        enum E { V(Box<i32>) }
        async fn main() -> i32 {
            let s = S { b: box_new(7) };
            match s {
                S { b } => { println_i32(box_get(&b)); },
            }
            let e = E::V(box_new(9));
            match e {
                E::V(b) => { println_i32(box_get(&b)); },
            }
            let moved = match E::V(box_new(11)) {
                E::V(value) => value,
            };
            println_i32(box_get(&moved));
            box_free(moved);
            let pair = (box_new(3), box_new(4));
            match pair {
                (a, b) => { println_i32(box_get(&a) + box_get(&b)); },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "7\n9\n11\n7\n0\n");
}

#[test]
fn failed_match_guard_does_not_drop_the_bound_box_early() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "guard-drop",
        r#"
        module demo;
        enum E { V(Box<i32>) }
        fn main() -> i32 {
            let e = E::V(box_new(7));
            match e {
                E::V(b) if box_get(&b) == 1 => { println_i32(1); },
                E::V(b) => { println_i32(box_get(&b)); },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "7\n0\n");
}

#[test]
fn async_failed_match_guard_does_not_drop_the_bound_box_early() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-guard-drop",
        r#"
        module demo;
        enum E { V(Box<i32>) }
        async fn main() -> i32 {
            let e = E::V(box_new(7));
            match e {
                E::V(b) if box_get(&b) == 1 => { println_i32(1); },
                E::V(b) => { println_i32(box_get(&b)); },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "7\n0\n");
}

#[test]
fn borrowed_match_bindings_do_not_take_ownership() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "borrowed-pattern",
        r#"
        module demo;
        enum List { Cons(i32, Box<List>), Nil }
        fn build_list(n: i32) -> List {
            if n == 0 { return List::Nil; }
            List::Cons(n, box_new(build_list(n - 1)))
        }
        fn length(list: &List) -> i32 {
            match list {
                List::Cons(_, tail) => {
                    let inner = box_get(&tail);
                    1 + length(&inner)
                },
                List::Nil => 0,
            }
        }
        fn sum_list(list: List) -> i32 {
            match list {
                List::Cons(head, tail) => head + sum_list(box_take(tail)),
                List::Nil => 0,
            }
        }
        fn main() -> i32 {
            let list = build_list(4);
            let len = length(&list);
            let sum = sum_list(list);
            println_i32(len);
            println_i32(sum);
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "4\n10\n0\n");
}

#[test]
fn async_borrowed_match_bindings_do_not_take_ownership() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-borrowed-pattern",
        r#"
        module demo;
        enum List { Cons(i32, Box<List>), Nil }
        fn build_list(n: i32) -> List {
            if n == 0 { return List::Nil; }
            List::Cons(n, box_new(build_list(n - 1)))
        }
        fn length(list: &List) -> i32 {
            match list {
                List::Cons(_, tail) => {
                    let inner = box_get(&tail);
                    1 + length(&inner)
                },
                List::Nil => 0,
            }
        }
        fn sum_list(list: List) -> i32 {
            match list {
                List::Cons(head, tail) => head + sum_list(box_take(tail)),
                List::Nil => 0,
            }
        }
        async fn main() -> i32 {
            let list = build_list(4);
            let len = length(&list);
            let sum = sum_list(list);
            println_i32(len);
            println_i32(sum);
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "4\n10\n0\n");
}

#[test]
fn moving_a_droppable_field_clears_parent_ownership() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "partial-move",
        r#"
        module demo;
        struct P { a: Box<i32>, b: Box<i32> }
        fn take_a() -> Box<i32> {
            let p = P { a: box_new(1), b: box_new(2) };
            p.a
        }
        fn main() -> i32 {
            let value = take_a();
            println_i32(box_get(&value));
            box_free(value);
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n0\n");
}

#[test]
fn async_moving_a_droppable_field_clears_parent_ownership() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-partial-move",
        r#"
        module demo;
        struct P { a: Box<i32>, b: Box<i32> }
        fn take_a() -> Box<i32> {
            let p = P { a: box_new(1), b: box_new(2) };
            p.a
        }
        async fn main() -> i32 {
            let value = take_a();
            println_i32(box_get(&value));
            box_free(value);
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n0\n");
}

#[test]
fn moving_a_custom_drop_field_drops_siblings() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "custom-drop-field",
        r#"
        module demo;
        struct D { x: i32 }
        impl Drop for D { fn drop(&mut self) { println_i32(self.x); } }
        struct S { d: D, b: Box<i32> }
        fn take_d() -> D {
            let s = S { d: D { x: 1 }, b: box_new(2) };
            s.d
        }
        fn main() -> i32 {
            {
                let d = take_d();
                let _ = d;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n0\n");
}

#[test]
fn async_moving_a_custom_drop_field_drops_siblings() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-custom-drop-field",
        r#"
        module demo;
        struct D { x: i32 }
        impl Drop for D { fn drop(&mut self) { println_i32(self.x); } }
        struct Inner { d: D, b: Box<i32> }
        struct Outer { inner: Inner, c: Box<i32> }
        fn take_d() -> D {
            let o = Outer {
                inner: Inner { d: D { x: 1 }, b: box_new(2) },
                c: box_new(3),
            };
            o.inner.d
        }
        async fn main() -> i32 {
            {
                let d = take_d();
                let _ = d;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n0\n");
}

#[test]
fn partial_patterns_drop_unbound_payload_fields() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "partial-pattern-drop",
        r#"
        module demo;
        enum E { V(Box<i32>, Box<i32>) }
        struct S { a: Box<i32>, b: Box<i32>, c: Box<i32> }
        fn main() -> i32 {
            let e = E::V(box_new(1), box_new(2));
            let first = match e {
                E::V(value, _) => value,
            };
            box_free(first);
            let s = S { a: box_new(3), b: box_new(4), c: box_new(5) };
            let a = match s {
                S { a, .. } => a,
            };
            box_free(a);
            match E::V(box_new(6), box_new(7)) {
                _ => { },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn async_partial_patterns_drop_unbound_payload_fields() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "async-partial-pattern-drop",
        r#"
        module demo;
        enum E { V(Box<i32>, Box<i32>) }
        async fn main() -> i32 {
            let e = E::V(box_new(1), box_new(2));
            let first = match e {
                E::V(value, _) => value,
            };
            box_free(first);
            match E::V(box_new(3), box_new(4)) {
                _ => { },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn partial_pattern_break_drops_unbound_fields() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "partial-pattern-break",
        r#"
        module demo;
        enum E { V(Box<i32>, Box<i32>) }
        fn main() -> i32 {
            var index = 0;
            while index < 1 {
                match E::V(box_new(1), box_new(2)) {
                    E::V(value, _) => {
                        box_free(value);
                        break;
                    },
                }
                index = index + 1;
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn failed_partial_pattern_guard_keeps_unbound_fields_for_next_arm() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "partial-pattern-guard",
        r#"
        module demo;
        struct D { x: i32 }
        impl Drop for D { fn drop(&mut self) { println_i32(self.x); } }
        enum E { V(Box<i32>, D) }
        fn main() -> i32 {
            let e = E::V(box_new(1), D { x: 2 });
            match e {
                E::V(_, d) if d.x == 9 => { let _ = d; },
                E::V(b, d) => {
                    println_i32(box_get(&b));
                    let _ = d;
                },
            }
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n2\n0\n");
}

#[test]
fn or_pattern_alternatives_drop_their_unbound_fields() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "or-pattern-drop",
        r#"
        module demo;
        enum E { A(Box<i32>, Box<i32>), B(Box<i32>, Box<i32>) }
        fn main() -> i32 {
            let a = E::A(box_new(1), box_new(2));
            let first = match a {
                E::A(value, _) | E::B(value, _) => value,
            };
            box_free(first);
            let b = E::B(box_new(3), box_new(4));
            let second = match b {
                E::A(value, _) | E::B(value, _) => value,
            };
            box_free(second);
            println_i64(allocator_live_count());
            0
        }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn question_mark_from_handle_releases_box() {
    let mut options = codegen_options();
    options.allocator.mode = AllocatorMode::Tracking;
    let output = build_and_run(
        "try-box",
        r#"
        module demo;
        enum R { Ok(i32), Err(i32) }
        fn fail() -> R { R::Err(1) }
        fn work() -> R {
            let b = box_new(7);
            let _ = fail()?;
            R::Ok(0)
        }
        fn main() -> i32 { let _ = work(); println_i64(allocator_live_count()); 0 }
        "#,
        options,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn effect_handler_is_popped_on_question_mark_return() {
    let output = build_and_run(
        "effect-try",
        r#"
        module demo;
        effect Tick { fn tick() -> i32; }
        struct H { v: i32 }
        impl Tick for H { fn tick(&self) -> i32 { self.v } }
        enum R { Ok(i32), Err(i32) }
        fn fail() -> R { R::Err(1) }
        fn run() -> R {
            handle Tick with H { v: 7 } {
                let _ = fail()?;
                R::Ok(0)
            }
        }
        fn main() -> i32 !{Tick} {
            let r = run();
            match r { R::Ok(v) => v, R::Err(_) => Tick.tick() }
        }
        "#,
        codegen_options(),
    );
    assert_eq!(output.status.code(), Some(101));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("missing effect handler")
            || String::from_utf8_lossy(&output.stderr).contains("missing effect handler")
    );
}

#[test]
fn scope_break_releases_spawned_tasks() {
    let output = run_ok(
        "scope-break",
        r#"
        module demo;
        async fn work() -> i32 { await yield_now(); 1 }
        fn main() -> i32 {
            var i = 0;
            while i < 3 {
                scope {
                    let task = spawn(work());
                    let _ = task;
                    i = i + 1;
                    break;
                }
            }
            println_i32(executor_pending());
            0
        }
        "#,
        0,
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n");
}

#[test]
fn trait_impl_signature_mismatch_is_rejected() {
    assert_check_error(
        "trait-signature",
        r#"
        module demo;
        trait T { fn f(&self) -> i32; }
        struct S {}
        impl T for S { fn f(&self) -> String { "wrong" } }
        fn use_it<X: T>(x: &X) -> i32 { x.f() }
        fn main() -> i32 { let s = S {}; use_it(&s) }
        "#,
        "SAQ1038",
    );
}

#[test]
fn nominal_match_mismatch_is_rejected() {
    assert_check_error(
        "nominal-match",
        r#"
        module demo;
        enum A { Ok(i32) }
        enum B { Ok(String) }
        fn main() -> i32 {
            let b = B::Ok("x");
            match b { A::Ok(n) => n, _ => 0 }
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn aggregate_equality_is_rejected_instead_of_emitting_invalid_ir() {
    assert_check_error(
        "aggregate-eq",
        r#"
        module demo;
        struct S { x: i32 }
        fn main() -> i32 {
            let a = S { x: 1 };
            let b = S { x: 1 };
            if a == b { 1 } else { 0 }
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn same_width_cast_builds_and_runs() {
    let output = run_ok(
        "same-cast",
        r#"
        module demo;
        fn main() -> i32 {
            let x: i32 = 41;
            let y = x as u32;
            (y as i32) + 1
        }
        "#,
        42,
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn unit_return_builds() {
    run_ok(
        "unit-return",
        r#"
        module demo;
        fn g() { }
        fn f() { return g(); }
        fn main() -> i32 { f(); 0 }
        "#,
        0,
    );
}

#[test]
fn unicode_identifiers_do_not_collide() {
    run_ok(
        "unicode-symbols",
        r#"
        module demo;
        fn 甲() -> i32 { 1 }
        fn 乙() -> i32 { 2 }
        fn main() -> i32 { 甲() + 乙() }
        "#,
        3,
    );
}

#[test]
fn i128_array_index_works() {
    run_ok(
        "i128-index",
        r#"
        module demo;
        fn main() -> i32 {
            let a = [10, 20, 30];
            let i: i128 = 1;
            a[i]
        }
        "#,
        20,
    );
}

#[test]
fn float_literals_keep_f64_precision() {
    run_ok(
        "float-precision",
        r#"
        module demo;
        fn main() -> i32 {
            let x: f64 = 1.23456789;
            if x > 1.2345678 { 1 } else { 0 }
        }
        "#,
        1,
    );
}

#[test]
fn malformed_numeric_literals_are_rejected() {
    for (name, source) in [
        (
            "binary",
            "module demo; fn main() -> i32 { let x = 0b102; x }",
        ),
        (
            "suffix",
            "module demo; fn main() -> i32 { let x = 123abc; x }",
        ),
        (
            "float",
            "module demo; fn main() -> i32 { let x = 1e9e9; 0 }",
        ),
    ] {
        assert_check_error(name, source, "SAQ1004");
    }
}

#[test]
fn private_fields_are_not_visible_cross_module() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        "module lib; pub struct Secret { hidden: i32 }",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;
        fn main() -> i32 { let s = Secret { hidden: 1 }; s.hidden }
        "#,
    )
    .unwrap();
    let checked = Project::load(dir.path()).unwrap().check();
    assert!(!checked.is_ok());
    assert!(checked
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "SAQ1007"));
}

#[test]
fn interface_hash_covers_public_constant_values() {
    let one = check("module demo; pub const N: i32 = 1; pub fn value() -> i32 { N }");
    let two = check("module demo; pub const N: i32 = 2; pub fn value() -> i32 { N }");
    assert!(one.is_ok() && two.is_ok());
    assert_ne!(one.interface_hash(), two.interface_hash());
}

#[test]
fn string_equality_compares_contents() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data.txt"), "same\nsame\n").unwrap();
    let source = format!(
        r#"
        module demo;
        fn main() -> i32 {{
            let f = file_open("{}", "r");
            let _ = file_try_read_line(f);
            let a = file_line(f);
            let _ = file_try_read_line(f);
            let b = file_line(f);
            let equal = a == b;
            println_bool(equal);
            file_free(f);
            0
        }}
        "#,
        dir.path().join("data.txt").display()
    );
    let output = build_and_run("string-eq", &source, codegen_options());
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n");
}

#[test]
fn string_equality_does_not_move_its_operands() {
    let output = run_ok(
        "string-eq-reuse",
        r#"
        module demo;
        fn main() -> i32 {
            let a = "same";
            let b = "same";
            if a == b {
                println_str(a);
                println_str(b);
                0
            } else {
                1
            }
        }
        "#,
        0,
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "same\nsame\n");
}
