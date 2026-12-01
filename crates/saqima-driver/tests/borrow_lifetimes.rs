//! Iterator and borrowing-view lifetimes through project builds.
//!
//! `VecIter`/`QueueIter`/`Pipeline` carry a `&Vec<T>`/`&Queue<T>` view, so the
//! NLL checker must keep the owner borrowed until the iterator's last use and
//! reject use-after-free.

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

fn std_project(source: &str) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.keep();
    for file in ["collections.sqi", "core.sqi"] {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src")
            .join(file);
        std::fs::copy(library, path.join(file)).unwrap();
    }
    std::fs::write(path.join("main.sqi"), source).unwrap();
    Project::load(&path).unwrap()
}

#[test]
fn builds_and_runs_iterator_borrow_lifetimes() {
    let project = std_project(
        r#"
        module app.main;
        import core;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(1);
            let _ = values.push(2);
            let _ = values.push(3);
            let mut iter = values.iter();
            let a = iter.next().unwrap_or(-1);
            let b = iter.next().unwrap_or(-1);
            values.free();

            let mut queue = queue_of(4);
            let _ = queue.push(5);
            let mut queue_iter = queue.iter();
            let c = queue_iter.next().unwrap_or(-1);
            queue.free();

            let mut mapped: Vec<i32> = vec_new();
            let _ = mapped.push(1);
            let _ = mapped.push(2);
            var total = 0;
            for value in mapped.iter().map(|x| *x * 2) {
                total = total + value;
            }
            mapped.free();

            let live = allocator_live_count();
            if a == 1 && b == 2 && c == 4 && total == 6 && live == 0 {
                42
            } else {
                1
            }
        }
        "#,
    );
    let output = project.root.join("app");
    let mut options = options();
    options.allocator.mode = AllocatorMode::Tracking;
    let checked = project.build(&output, &options).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn rejects_freeing_a_vec_while_an_iterator_is_live() {
    let project = std_project(
        r#"
        module app.main;
        import core;
        import collections;

        fn main() -> i32 {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(1);
            let mut iter = values.iter();
            values.free();
            iter.next().unwrap_or(-1)
        }
        "#,
    );
    let checked = project.check();
    assert!(!checked.is_ok(), "check unexpectedly succeeded");
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1013"
                && diagnostic.message.contains("while it is borrowed")),
        "{:?}",
        checked.diagnostics
    );
}

#[test]
fn rejects_returning_an_iterator_over_a_local_vec() {
    let project = std_project(
        r#"
        module app.main;
        import core;
        import collections;

        fn make() -> VecIter<i32> {
            let mut values: Vec<i32> = vec_new();
            let _ = values.push(1);
            values.iter()
        }

        fn main() -> i32 {
            let mut iter = make();
            iter.next().unwrap_or(-1)
        }
        "#,
    );
    let checked = project.check();
    assert!(!checked.is_ok(), "check unexpectedly succeeded");
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1020"
                && diagnostic.message.contains("cannot return a reference")),
        "{:?}",
        checked.diagnostics
    );
}
