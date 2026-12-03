//! Deterministic fuzz-style parser robustness checks.
//!
//! The generator is intentionally local and deterministic: CI does not need a
//! fuzzing toolchain, but parser recovery must still never panic, hang or
//! return a module with errors attached.

use saqima_parser::parse_module;

fn next(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed
}

#[test]
fn parser_survives_generated_token_soup() {
    let fragments = [
        "module demo;",
        "fn f(a: i32) -> i32 {",
        "let x = ",
        "if x > 0 {",
        "} else {",
        "match x { 0 => 1, _ => 2 }",
        "struct S { x: i32 }",
        "import a.b;",
        "async fn g() -> i32 { await ",
        "return ",
        "#[repr(C)]",
        "impl S { fn m(&self) -> i32 { 1 } }",
        "}",
        ";",
        "()",
        "{",
        "}",
    ];
    let mut seed = 0x5a71_6d61_0000_0001u64;
    for case in 0..256 {
        let mut source = String::new();
        let count = 1 + (next(&mut seed) % 24) as usize;
        for _ in 0..count {
            let index = (next(&mut seed) as usize) % fragments.len();
            source.push_str(fragments[index]);
            source.push(' ');
        }
        let output = parse_module(&source);
        if output.module.is_some() {
            assert!(
                output.errors.is_empty(),
                "case {case} returned a module and errors: {:?}",
                output.errors
            );
        }
    }
}
