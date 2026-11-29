use saqima_parser::parse_module;

use crate::{check_module, CheckOutput, Ty};

fn check(source: &str) -> CheckOutput {
    let parsed = parse_module(source);
    assert!(
        parsed.errors.is_empty(),
        "parse errors: {:?}",
        parsed.errors
    );
    check_module(&parsed.module.expect("module"))
}

fn assert_ok(source: &str) -> crate::TypedProgram {
    let output = check(source);
    assert!(
        output.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        output.diagnostics
    );
    output.program.expect("typed program")
}

fn assert_error(source: &str, code: &str) {
    let output = check(source);
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == code),
        "expected {code}, got {:?}",
        output.diagnostics
    );
}

#[test]
fn checks_a_simple_function() {
    let program = assert_ok(
        r#"
        module demo;
        fn add(a: i32, b: i32) -> i32 { a + b }
        "#,
    );
    let add = program.functions.get("add").unwrap();
    assert_eq!(add.ret, Ty::I32);
    assert_eq!(add.params.len(), 2);
    assert_eq!(add.body.ty, Ty::I32);
}

#[test]
fn rejects_type_mismatches() {
    assert_error("module demo; fn f() -> i32 { true }", "SAQ1011");
    assert_error("module demo; fn f() { let x: i32 = true; }", "SAQ1004");
}

#[test]
fn rejects_unknown_names_and_types() {
    assert_error("module demo; fn f() -> Nope { 1 }", "SAQ1001");
    assert_error("module demo; fn f() -> i32 { missing() }", "SAQ1002");
}

#[test]
fn checks_let_mutation_and_while() {
    let program = assert_ok(
        r#"
        module demo;
        fn count() -> i32 {
            var i = 0;
            while i < 10 {
                i = i + 1;
            }
            i
        }
        "#,
    );
    assert_eq!(program.functions["count"].body.ty, Ty::I32);
}

#[test]
fn rejects_assignment_to_immutable_local() {
    assert_error(
        "module demo; fn f() -> i32 { let x = 1; x = 2; x }",
        "SAQ1009",
    );
}

#[test]
fn checks_structs_and_fields() {
    let program = assert_ok(
        r#"
        module demo;
        struct Point {
            pub x: i32,
            pub y: i32,
        }
        fn get() -> i32 {
            let p = Point { x: 1, y: 2 };
            p.x
        }
        "#,
    );
    assert_eq!(program.structs["Point"].fields.len(), 2);
    assert_eq!(program.functions["get"].body.ty, Ty::I32);
}

#[test]
fn rejects_missing_and_unknown_struct_fields() {
    assert_error(
        "module demo; struct P { x: i32 } fn f() -> P { P { x: 1, y: 2 } }",
        "SAQ1007",
    );
    assert_error(
        "module demo; struct P { x: i32 } fn f() -> P { P {} }",
        "SAQ1008",
    );
}

#[test]
fn checks_enums_and_match() {
    let program = assert_ok(
        r#"
        module demo;
        enum Status {
            Pending,
            Failed(i32),
        }
        fn code(s: Status) -> i32 {
            match s {
                Status::Pending => 0,
                Status::Failed(value) => value,
            }
        }
        "#,
    );
    assert_eq!(program.enums["Status"].variants.len(), 2);
    assert_eq!(program.functions["code"].body.ty, Ty::I32);
}

#[test]
fn checks_generic_function_inference() {
    let program = assert_ok(
        r#"
        module demo;
        fn identity<T>(value: T) -> T { value }
        fn main() -> i32 { identity(42) }
        "#,
    );
    let main = &program.functions["main"];
    match &main.body.tail.as_ref().unwrap().kind {
        crate::TypedExprKind::Call {
            function,
            type_args,
            ..
        } => {
            assert_eq!(function, "identity");
            assert_eq!(type_args, &vec![Ty::I32]);
        }
        other => panic!("expected generic call, got {other:?}"),
    }
}

#[test]
fn checks_effects_for_public_functions() {
    let output = check(
        r#"
        module demo;
        effect Network {
            fn get() -> i32;
        }
        pub fn fetch() -> i32 !{Network} { 1 }
        pub fn main() -> i32 { fetch() }
        "#,
    );
    assert!(output
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "SAQ1012"));
}

#[test]
fn private_functions_infer_effects() {
    let program = assert_ok(
        r#"
        module demo;
        effect Network {
            fn get() -> i32;
        }
        fn fetch() -> i32 !{Network} { 1 }
        fn main() -> i32 { fetch() }
        "#,
    );
    assert!(program.functions["main"].effects.contains("Network"));
}

#[test]
fn rejects_use_after_move() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let a = "hello";
            let b = a;
            let c = a;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn rejects_borrowing_an_immutable_local_mutably() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let x = 1;
            let r = &mut x;
            0
        }
        "#,
        "SAQ1009",
    );
}

#[test]
fn rejects_moving_a_borrowed_value() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let x = "hello";
            let r = &x;
            let y = x;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn rejects_mutable_borrow_while_shared_borrow_is_live() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let a = &x;
            let b = &mut x;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn allows_shared_borrows() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            let x = 1;
            let a = &x;
            let b = &x;
            0
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn borrows_expire_at_the_end_of_a_block() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            let x = "hello";
            {
                let r = &x;
            }
            let y = x;
            0
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn checks_mutable_borrows() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &mut x;
            0
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn checks_if_else_branch_types() {
    let program = assert_ok(
        r#"
        module demo;
        fn choose(x: i32) -> i32 {
            if x > 0 { 1 } else { 2 }
        }
        "#,
    );
    assert_eq!(program.functions["choose"].body.ty, Ty::I32);
}

#[test]
fn checks_inherent_methods() {
    let program = assert_ok(
        r#"
        module demo;
        struct Counter {
            value: i32,
        }
        impl Counter {
            fn get(&self) -> i32 { self.value }
            fn add(&mut self, delta: i32) -> i32 {
                self.value = self.value + delta;
                self.value
            }
        }
        fn main() -> i32 {
            var counter = Counter { value: 40 };
            counter.add(2)
        }
        "#,
    );
    assert!(program.methods.contains_key("Counter::get"));
    assert!(program.methods.contains_key("Counter::add"));
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_static_trait_dispatch() {
    let program = assert_ok(
        r#"
        module demo;
        trait Display {
            fn value(&self) -> i32;
        }
        struct User { value: i32 }
        impl Display for User {
            fn value(&self) -> i32 { self.value }
        }
        fn main() -> i32 {
            let user = User { value: 42 };
            user.value()
        }
        "#,
    );
    assert!(program.methods.contains_key("User::value"));
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_unknown_methods() {
    assert_error(
        r#"
        module demo;
        struct Counter { value: i32 }
        impl Counter { fn get(&self) -> i32 { self.value } }
        fn main() -> i32 {
            let counter = Counter { value: 1 };
            counter.missing()
        }
        "#,
        "SAQ1002",
    );
}

#[test]
fn checks_for_loops_over_arrays() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var sum = 0;
            for value in [10, 20, 12] {
                sum = sum + value;
            }
            sum
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_arrays_and_indexing() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            let values = [10, 20, 12];
            values[0] + values[1] + values[2]
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_generic_structs_and_methods() {
    let program = assert_ok(
        r#"
        module demo;
        struct Pair<T> {
            first: T,
            second: T,
        }
        impl<T> Pair<T> {
            fn first(&self) -> T { self.first }
        }
        fn main() -> i32 {
            let pair: Pair<i32> = Pair { first: 40, second: 2 };
            pair.first()
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
    assert!(program.methods.contains_key("Pair::first"));
}

#[test]
fn checks_generic_enums_and_patterns() {
    let program = assert_ok(
        r#"
        module demo;
        enum Maybe<T> {
            None,
            Some(T),
        }
        fn main() -> i32 {
            let value: Maybe<i32> = Maybe::Some(42);
            match value {
                Maybe::Some(inner) => inner,
                Maybe::None => 0,
            }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_result_try_operator() {
    let program = assert_ok(
        r#"
        module demo;
        enum Res { Ok(i32), Err(i32) }
        fn pass() -> Res { Res::Ok(42) }
        fn run() -> Res {
            let value = pass()?;
            Res::Ok(value)
        }
        fn main() -> i32 {
            match run() {
                Res::Ok(value) => value,
                Res::Err(error) => error,
            }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_try_in_a_non_result_function() {
    assert_error(
        r#"
        module demo;
        enum Res { Ok(i32), Err(i32) }
        fn pass() -> Res { Res::Ok(42) }
        fn bad() -> i32 {
            let value = pass()?;
            value
        }
        "#,
        "SAQ1017",
    );
}

#[test]
fn rejects_missing_return() {
    assert_error("module demo; fn f() -> i32 { let x = 1; }", "SAQ1011");
}

#[test]
fn checks_trait_bounds_for_concrete_types() {
    let program = assert_ok(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct User { id: i32 }
        impl Display for User {
            fn show(&self) -> i32 { self.id }
        }
        fn show_it<T: Display>(value: T) -> i32 { value.show() }
        fn main() -> i32 {
            let user = User { id: 42 };
            show_it(user)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_missing_trait_impl() {
    assert_error(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct Plain { id: i32 }
        fn show_it<T: Display>(value: T) -> i32 { value.show() }
        fn main() -> i32 {
            let plain = Plain { id: 1 };
            show_it(plain)
        }
        "#,
        "SAQ1018",
    );
}

#[test]
fn propagates_bounds_through_generic_functions() {
    let program = assert_ok(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct User { id: i32 }
        impl Display for User {
            fn show(&self) -> i32 { self.id }
        }
        fn show_it<T: Display>(value: T) -> i32 { value.show() }
        fn relay<T: Display>(value: T) -> i32 { show_it(value) }
        fn main() -> i32 { relay(User { id: 42 }) }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_bounds_that_are_not_available_in_the_caller() {
    assert_error(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        fn show_it<T: Display>(value: T) -> i32 { value.show() }
        fn relay<T>(value: T) -> i32 { show_it(value) }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1018",
    );
}

#[test]
fn checks_bounds_on_generic_structs() {
    let program = assert_ok(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct User { id: i32 }
        impl Display for User {
            fn show(&self) -> i32 { self.id }
        }
        struct Wrapper<T: Display> { value: T }
        fn main() -> i32 {
            let wrapper: Wrapper<User> = Wrapper { value: User { id: 42 } };
            wrapper.value.show()
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_generic_structs_with_unsatisfied_bounds() {
    assert_error(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct Plain { id: i32 }
        struct Wrapper<T: Display> { value: T }
        fn main() -> i32 {
            let wrapper: Wrapper<Plain> = Wrapper { value: Plain { id: 1 } };
            0
        }
        "#,
        "SAQ1018",
    );
}

#[test]
fn generic_impls_cover_concrete_instantiations() {
    let program = assert_ok(
        r#"
        module demo;
        trait Display { fn show(&self) -> i32; }
        struct Wrapper<T> { value: T }
        impl<T> Display for Wrapper<T> {
            fn show(&self) -> i32 { 7 }
        }
        fn show_it<T: Display>(value: T) -> i32 { value.show() }
        fn main() -> i32 {
            show_it(Wrapper { value: 1 })
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}
