//! Cross-module struct-variant enum tests.
//!
//! Struct variants carry field names through the `.smi` interface and the
//! importing module must be able to construct and pattern-match them.

use std::process::Command;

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

#[test]
fn builds_and_runs_cross_module_struct_variants() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("shape.sqi"),
        r#"
        module shape;

        pub enum Shape {
            Circle { radius: i32 },
            Rect { width: i32, height: i32 },
            Empty,
        }

        pub fn area(shape: Shape) -> i32 {
            match shape {
                Shape::Circle { radius } => radius * radius * 3,
                Shape::Rect { width, height } => width * height,
                Shape::Empty => 0,
            }
        }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import shape;

        fn classify(shape: Shape) -> i32 {
            match shape {
                Shape::Circle { radius } => radius,
                Shape::Rect { width, .. } => width,
                Shape::Empty => 0,
            }
        }

        fn main() -> i32 {
            let circle = Shape::Circle { radius: 2 };
            let rect = Shape::Rect { width: 6, height: 7 };
            let a = area(circle);
            let b = area(rect);
            let c = area(Shape::Empty);
            let d = classify(Shape::Rect { width: 9, height: 1 });
            if a == 12 && b == 42 && c == 0 && d == 9 { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let first = Command::new(&output).output().unwrap();
    assert_eq!(first.status.code(), Some(42));
    assert!(first.stderr.is_empty(), "{:?}", first.stderr);

    let cached = project.build(&output, &options()).unwrap();
    assert!(cached.is_ok(), "{:?}", cached.diagnostics);
    let second = Command::new(&output).output().unwrap();
    assert_eq!(second.status.code(), Some(42));
}
