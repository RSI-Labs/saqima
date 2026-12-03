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
