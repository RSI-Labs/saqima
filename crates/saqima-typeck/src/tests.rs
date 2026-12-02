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
fn checks_methods_on_generic_enums() {
    let program = assert_ok(
        r#"
        module demo;
        enum Maybe<T> { None, Some(T) }
        impl<T> Maybe<T> {
            fn is_some(self) -> bool {
                match self {
                    Maybe::Some(_) => true,
                    Maybe::None => false,
                }
            }
        }
        fn main() -> i32 {
            let some: Maybe<i32> = Maybe::Some(42);
            let none: Maybe<i32> = Maybe::None;
            if some.is_some() && !none.is_some() { 42 } else { 1 }
        }
        "#,
    );
    assert!(program.methods.keys().any(|key| key.ends_with("::is_some")));
}

#[test]
fn checks_expected_type_propagation_into_enum_variants() {
    assert_ok(
        r#"
        module demo;
        enum PairResult<T, E> { Ok(T), Err(E) }
        fn main() -> i32 {
            let good: PairResult<i32, i32> = PairResult::Ok(42);
            match good {
                PairResult::Ok(inner) => inner,
                PairResult::Err(error) => error,
            }
        }
        "#,
    );
}

#[test]
fn checks_try_propagation_conversions_and_reference_enum_methods() {
    assert_ok(
        r#"
        module demo;
        enum Option<T> { None, Some(T) }
        impl<T> Option<T> {
            fn is_some(&self) -> bool {
                match self {
                    Option::Some(_) => true,
                    Option::None => false,
                }
            }
            fn is_none(&self) -> bool {
                match self {
                    Option::Some(_) => false,
                    Option::None => true,
                }
            }
        }
        enum Result<T, E> { Ok(T), Err(E) }
        impl<T, E> Result<T, E> {
            fn ok(self) -> Option<T> {
                match self {
                    Result::Ok(inner) => Option::Some(inner),
                    Result::Err(_) => Option::None,
                }
            }
            fn err(self) -> Option<E> {
                match self {
                    Result::Ok(_) => Option::None,
                    Result::Err(error) => Option::Some(error),
                }
            }
        }
        fn parse(value: i32) -> Result<i32, i32> {
            if value < 0 { return Result::Err(1); }
            Result::Ok(value + 1)
        }
        fn double(value: i32) -> Result<i32, i32> {
            let parsed = parse(value)?;
            Result::Ok(parsed * 2)
        }
        fn maybe(value: i32) -> Option<i32> {
            if value < 0 { return Option::None; }
            Option::Some(value)
        }
        fn maybe_double(value: i32) -> Option<i32> {
            let inner = maybe(value)?;
            Option::Some(inner * 2)
        }
        fn convert(value: i32) -> Option<i32> {
            let good: Result<i32, i32> = Result::Ok(value);
            good.ok()
        }
        fn main() -> i32 {
            let some: Option<i32> = Option::Some(1);
            let none: Option<i32> = Option::None;
            let converted = convert(3);
            if some.is_some() && none.is_none() && converted.is_some() {
                0
            } else {
                1
            }
        }
        "#,
    );
}

#[test]
fn rejects_catch_handler_type_mismatch() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let value = catch { 1 } with message { "no" };
            0
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_resumable_catch() {
    assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var total = 0;
            let _ = catch {
                total = total + 1;
                panic("boom");
                total = total + 2;
            } with message {
                total = total + 10;
                resume();
            };
            total
        }
        "#,
    );
}

#[test]
fn rejects_bad_resumable_catch() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var total = 0;
            let _ = catch {
                let local = 1;
                total = total + local;
                panic("boom");
            } with message {
                resume();
            };
            total
        }
        "#,
        "SAQ1028",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let _ = catch {
                panic("boom");
            } with message {
                resume(1);
            };
            0
        }
        "#,
        "SAQ1005",
    );
    assert_error(
        r#"
        module demo;
        async fn main() -> i32 {
            var total = 0;
            let _ = catch {
                let local = 1;
                total = total + local;
                panic("boom");
            } with message {
                resume();
            };
            total
        }
        "#,
        "SAQ1028",
    );
}

#[test]
fn checks_resumable_async_catch() {
    assert_ok(
        r#"
        module demo;
        async fn recover() -> i32 {
            var total = 0;
            let _ = catch {
                total = total + 1;
                await yield_now();
                panic("boom");
                total = total + 2;
                await yield_now();
                total = total + 4;
            } with message {
                await yield_now();
                total = total + 10;
                resume();
            };
            total
        }
        async fn main() -> i32 {
            recover().await
        }
        "#,
    );
}

#[test]
fn checks_catch_early_exits() {
    assert_ok(
        r#"
        module demo;
        enum Result<T, E> { Ok(T), Err(E) }
        fn fail() -> Result<i32, i32> { Result::Err(5) }
        fn early() -> i32 {
            let value = catch { return 1; } with message { 2 };
            value
        }
        fn break_loop() -> i32 {
            var i = 0;
            while i < 3 {
                let _ = catch { if i == 1 { break; } 0 } with message { 0 };
                i = i + 1;
            }
            i
        }
        fn continue_loop() -> i32 {
            var i = 0;
            while i < 3 {
                i = i + 1;
                let _ = catch { if i == 1 { continue; } 0 } with message { 0 };
            }
            i
        }
        fn try_inside() -> Result<i32, i32> {
            let value: i32 = catch { let inner = fail()?; inner } with message { 2 };
            Result::Ok(value)
        }
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn rejects_timer_sleep_ms_in_sync_functions() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            timer_sleep_ms(1);
            0
        }
        "#,
        "SAQ1033",
    );
}

#[test]
fn checks_async_catch_try_early_exit() {
    assert_ok(
        r#"
        module demo;
        enum Result<T, E> { Ok(T), Err(E) }
        async fn fail() -> Result<i32, i32> { Result::Err(5) }
        async fn main() -> Result<i32, i32> {
            let value: i32 = catch {
                let x = fail().await?;
                x
            } with message { 9 };
            Result::Ok(value)
        }
        "#,
    );
}

#[test]
fn checks_async_catch_with_await() {
    assert_ok(
        r#"
        module demo;
        async fn main() -> i32 {
            let value = catch {
                await yield_now();
                1
            } with message {
                await yield_now();
                2
            };
            value
        }
        "#,
    );
}

#[test]
fn checks_try_error_type_conversion() {
    assert_ok(
        r#"
        module demo;
        enum Result<T, E> { Ok(T), Err(E) }
        struct InnerError { code: i32 }
        struct OuterError { code: i32 }
        impl InnerError {
            fn into_error(self) -> OuterError {
                OuterError { code: self.code }
            }
        }
        fn inner() -> Result<i32, InnerError> {
            Result::Err(InnerError { code: 1 })
        }
        fn outer() -> Result<i32, OuterError> {
            let value = inner()?;
            Result::Ok(value)
        }
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn rejects_try_without_an_error_conversion() {
    assert_error(
        r#"
        module demo;
        enum Result<T, E> { Ok(T), Err(E) }
        struct InnerError { code: i32 }
        struct OuterError { code: i32 }
        fn inner() -> Result<i32, InnerError> {
            Result::Err(InnerError { code: 1 })
        }
        fn outer() -> Result<i32, OuterError> {
            let value = inner()?;
            Result::Ok(value)
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1017",
    );
}

#[test]
fn rejects_try_with_a_wrong_error_conversion() {
    assert_error(
        r#"
        module demo;
        enum Result<T, E> { Ok(T), Err(E) }
        struct InnerError { code: i32 }
        struct OuterError { code: i32 }
        impl InnerError {
            fn into_error(self) -> i32 { self.code }
        }
        fn inner() -> Result<i32, InnerError> {
            Result::Err(InnerError { code: 1 })
        }
        fn outer() -> Result<i32, OuterError> {
            let value = inner()?;
            Result::Ok(value)
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1017",
    );
}

#[test]
fn checks_closures() {
    assert_ok(
        r#"
        module demo;
        struct Point { x: i32, y: i32 }
        fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
        fn main() -> i32 {
            let base = 10;
            let add_base = |x: i32| -> i32 { x + base };
            let twice = |x: i32| -> i32 { add_base(x) * 2 };
            let answer = || -> i32 { twice(16) };
            let point = Point { x: 3, y: 7 };
            let sum_point = |p: Point| -> i32 { p.x + p.y };
            let direct = apply(|x| x + 1, 41);
            add_base(32) + twice(11) + answer() + sum_point(point) + direct
        }
        "#,
    );
}

#[test]
fn rejects_bad_closures() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let f = |x| x + 1;
            0
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let f = |x: i32| x + 1;
            0
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
        fn main() -> i32 {
            let base = 1;
            apply(|x| x + base, 1)
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let f = |x: i32| -> i32 { x };
            f("no")
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_or_patterns() {
    assert_ok(
        r#"
        module demo;
        enum Number { Value(i32) }
        enum Inner { A(i32), B(i32) }
        enum Outer { Wrap(Inner), Empty }
        struct Point { x: i32, y: i32 }
        fn classify(number: Number) -> i32 {
            match number {
                Number::Value(0) | Number::Value(1) => 10,
                Number::Value(value) if value > 10 => 20,
                Number::Value(_) => 30,
            }
        }
        fn unwrap(outer: Outer) -> i32 {
            match outer {
                Outer::Wrap(Inner::A(value) | Inner::B(value)) => value,
                Outer::Empty => -1,
            }
        }
        fn point(point: Point) -> i32 {
            match point {
                Point { x: 0 | 1, y } => y,
                Point { x, y } => x + y,
            }
        }
        fn main() -> i32 {
            classify(Number::Value(1)) + unwrap(Outer::Empty) + point(Point { x: 1, y: 2 })
        }
        "#,
    );
}

#[test]
fn rejects_bad_or_patterns() {
    assert_error(
        r#"
        module demo;
        enum Inner { A(i32), B(i32) }
        fn main() -> i32 {
            match Inner::A(1) {
                Inner::A(x) | Inner::B(y) => x + y,
            }
        }
        "#,
        "SAQ1007",
    );
    assert_error(
        r#"
        module demo;
        enum Mixed { A(i32), B(i64) }
        fn main() -> i32 {
            match Mixed::A(1) {
                Mixed::A(x) | Mixed::B(x) => x as i32,
            }
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        enum Pair { P(i32, i32) }
        fn main() -> i32 {
            match Pair::P(1, 2) {
                Pair::P(x, x) => x,
            }
        }
        "#,
        "SAQ1007",
    );
}

#[test]
fn checks_match_guards() {
    assert_ok(
        r#"
        module demo;
        struct Point { x: i32, y: i32 }
        enum Inner { A(i32), B }
        enum Outer { Wrap(Inner), Pair(Point), Empty }
        fn classify(outer: Outer) -> i32 {
            match outer {
                Outer::Wrap(Inner::A(value)) if value > 10 => 1,
                Outer::Wrap(Inner::A(value)) if value > 0 => 2,
                Outer::Wrap(Inner::A(_)) => 3,
                Outer::Wrap(Inner::B) => 4,
                Outer::Pair(Point { x, y }) if x > y => 5,
                Outer::Pair(_) => 6,
                Outer::Empty => 7,
            }
        }
        fn pick(value: i32) -> i32 {
            match value {
                n if n > 10 => 10,
                n if n > 0 => 20,
                _ => 30,
            }
        }
        fn main() -> i32 {
            classify(Outer::Empty) + pick(1)
        }
        "#,
    );
}

#[test]
fn rejects_non_bool_match_guard() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            match 1 {
                value if value => 1,
                _ => 0,
            }
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_nested_payload_patterns() {
    assert_ok(
        r#"
        module demo;
        struct Point { x: i32, y: i32 }
        enum Inner { A(i32), B }
        enum Outer { Wrap(Inner), Pair(Point), Empty }
        fn check(outer: Outer) -> i32 {
            match outer {
                Outer::Wrap(Inner::A(value)) => value,
                Outer::Wrap(Inner::B) => 1,
                Outer::Pair(Point { x, y }) => x + y,
                Outer::Empty => 0,
            }
        }
        fn point_sum(point: &Point) -> i32 {
            match point {
                Point { x, .. } => x,
            }
        }
        fn main() -> i32 {
            let point = Point { x: 1, y: 2 };
            check(Outer::Pair(point)) + point_sum(&point)
        }
        "#,
    );
}

#[test]
fn rejects_bad_nested_payload_patterns() {
    assert_error(
        r#"
        module demo;
        struct Point { x: i32, y: i32 }
        enum Outer { Pair(Point), Empty }
        fn main() -> i32 {
            let point = Point { x: 1, y: 2 };
            match Outer::Pair(point) {
                Outer::Pair(Point { z }) => z,
                Outer::Empty => 0,
            }
        }
        "#,
        "SAQ1007",
    );
    assert_error(
        r#"
        module demo;
        enum Inner { A(i32), B }
        enum Outer { Wrap(Inner), Empty }
        fn main() -> i32 {
            match Outer::Wrap(Inner::A(1)) {
                Outer::Wrap(Inner::A(value, extra)) => value + extra,
                Outer::Empty => 0,
            }
        }
        "#,
        "SAQ1005",
    );
}

#[test]
fn rejects_using_a_box_after_a_branch_moves_it() {
    assert_error(
        r#"
        module demo;
        fn main(flag: bool) -> i32 {
            let boxed = box_new(1);
            if flag {
                let _ = box_take(boxed);
            }
            box_get(&boxed)
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn rejects_using_a_box_after_it_is_consumed() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let boxed = box_new(1);
            let taken = box_take(boxed);
            let read = box_get(&boxed);
            taken + read
        }
        "#,
        "SAQ1013",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let boxed = box_new(1);
            box_free(boxed);
            box_get(&boxed)
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn checks_boxed_recursive_enums() {
    assert_ok(
        r#"
        module demo;
        enum List { Cons(i32, Box<List>), Nil }
        fn build(n: i32) -> List {
            if n == 0 { return List::Nil; }
            List::Cons(n, box_new(build(n - 1)))
        }
        fn sum(list: List) -> i32 {
            match list {
                List::Cons(head, tail) => head + sum(box_take(tail)),
                List::Nil => 0,
            }
        }
        fn main() -> i32 {
            let list = build(4);
            sum(list)
        }
        "#,
    );
}

#[test]
fn rejects_bad_box_usage() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let boxed: Box = box_new(1);
            0
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let value = box_get(1);
            0
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let boxed: Box<i32> = box_new(1);
            let value: i32 = box_take(&boxed);
            0
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_128_bit_integer_literals() {
    assert_ok(
        r#"
        module demo;
        enum Big { V(u128), Empty }
        fn pick(big: Big) -> i32 {
            match big {
                Big::V(340282366920938463463374607431768211455) => 1,
                Big::V(_) => 2,
                Big::Empty => 3,
            }
        }
        fn max_i() -> i128 { 170141183460469231731687303715884105727 }
        fn min_i() -> i128 { -170141183460469231731687303715884105728 }
        fn main() -> i32 {
            let max_u: u128 = 340282366920938463463374607431768211455;
            let hex_u: u128 = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;
            let max_s: i128 = 170141183460469231731687303715884105727;
            let min_s: i128 = -170141183460469231731687303715884105728;
            let u64_max: u64 = 18446744073709551615;
            let inferred = 170141183460469231731687303715884105727;
            if hex_u == max_u
                && max_s == max_i()
                && min_s == min_i()
                && u64_max > 0 as u64
                && inferred == max_s
                && pick(Big::V(max_u)) == 1
            {
                0
            } else {
                1
            }
        }
        "#,
    );
}

#[test]
fn rejects_integer_literals_out_of_range() {
    assert_error(
        "module demo; fn main() -> i32 { let x: u128 = 340282366920938463463374607431768211456; 0 }",
        "SAQ1004",
    );
    assert_error(
        "module demo; fn main() -> i32 { let x: i128 = 170141183460469231731687303715884105728; 0 }",
        "SAQ1004",
    );
    assert_error(
        "module demo; fn main() -> i32 { let x: u64 = 18446744073709551616; 0 }",
        "SAQ1004",
    );
    assert_error(
        "module demo; fn main() -> i32 { let x: u8 = 256; 0 }",
        "SAQ1004",
    );
    assert_error(
        "module demo; fn main() -> i32 { let x: u128 = -1; 0 }",
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        enum Big { V(u128) }
        fn main() -> i32 {
            match Big::V(0) {
                Big::V(340282366920938463463374607431768211456) => 1,
                Big::V(_) => 0,
            }
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_128_bit_enum_payloads() {
    assert_ok(
        r#"
        module demo;
        enum Big { Value(i128), Empty }
        fn extract(big: Big) -> i128 {
            match big {
                Big::Value(value) => value,
                Big::Empty => 0 as i128,
            }
        }
        fn main() -> i32 {
            let one: i128 = 1 as i128;
            let shift: i128 = 100 as i128;
            let value: i128 = one << shift;
            let big = Big::Value(value);
            let out = extract(big);
            if out == value { 0 } else { 1 }
        }
        "#,
    );
}

#[test]
fn rejects_128_bit_enum_payload_type_mismatch() {
    assert_error(
        r#"
        module demo;
        enum Big { Value(i128), Empty }
        fn main() -> i32 {
            let big = Big::Value("not a number");
            0
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_struct_variant_enums() {
    let program = assert_ok(
        r#"
        module demo;
        enum Shape {
            Circle { radius: i32 },
            Rect { width: i32, height: i32 },
            Empty,
        }
        enum Wrapper<T> {
            Value { inner: T, tag: i32 },
            Empty,
        }
        fn area(shape: Shape) -> i32 {
            match shape {
                Shape::Circle { radius } => radius,
                Shape::Rect { width, .. } => width,
                Shape::Empty => 0,
            }
        }
        fn unwrap(wrapper: Wrapper<i32>) -> i32 {
            match wrapper {
                Wrapper::Value { inner, .. } => inner,
                Wrapper::Empty => -1,
            }
        }
        fn main() -> i32 {
            let a = area(Shape::Rect { width: 42, height: 1 });
            let b = unwrap(Wrapper::Value { inner: 42, tag: 0 });
            let c = unwrap(Wrapper::Empty);
            if a == 42 && b == 42 && c == -1 { 0 } else { 1 }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_bad_struct_variant_fields() {
    assert_error(
        r#"
        module demo;
        enum Shape { Circle { radius: i32 }, Empty }
        fn main() -> i32 {
            let shape = Shape::Circle { diameter: 2 };
            0
        }
        "#,
        "SAQ1007",
    );
    assert_error(
        r#"
        module demo;
        enum Shape { Circle { radius: i32 }, Empty }
        fn main() -> i32 {
            let shape = Shape::Circle { };
            0
        }
        "#,
        "SAQ1008",
    );
    assert_error(
        r#"
        module demo;
        enum Shape { Circle { radius: i32 }, Empty }
        fn main() -> i32 {
            let shape = Shape::Circle { radius: "two" };
            0
        }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        enum Shape { Circle { radius: i32 }, Empty }
        fn main() -> i32 {
            let shape = Shape::Circle { radius: 2 };
            match shape {
                Shape::Circle { diameter } => diameter,
                Shape::Empty => 0,
            }
        }
        "#,
        "SAQ1007",
    );
}

#[test]
fn checks_async_contracts() {
    let program = assert_ok(
        r#"
        module demo;
        async fn divide(a: i32, b: i32) -> i32
            requires b != 0
            ensures result * b == a
        {
            await yield_now();
            a / b
        }
        fn main() -> i32 { divide(42, 1) }
        "#,
    );
    assert_eq!(program.functions["divide"].requires.len(), 1);
    assert_eq!(program.functions["divide"].ensures.len(), 1);
    assert!(program.functions["divide"].contract_result.is_some());
}

#[test]
fn rejects_await_in_contracts() {
    assert_error(
        r#"
        module demo;
        async fn bad(value: i32) -> i32
            requires { await yield_now(); true }
        {
            value
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn checks_struct_invariants() {
    let program = assert_ok(
        r#"
        module demo;
        struct Range {
            start: i32,
            end: i32,
            invariant { self.start <= self.end }
        }
        fn main() -> i32 {
            var range = Range { start: 1, end: 2 };
            range.end = 3;
            range.end
        }
        "#,
    );
    assert_eq!(program.structs["Range"].invariants.len(), 1);
    assert!(program.structs["Range"].invariant_self.is_some());
}

#[test]
fn checks_tuple_struct_invariants() {
    let program = assert_ok(
        r#"
        module demo;
        struct Range(i32, i32)
            invariant { self.0 <= self.1 };
        fn make(start: i32, end: i32) -> Range {
            Range(start, end)
        }
        fn main() -> i32 {
            let ok = make(1, 2);
            var range = Range(1, 2);
            range.0 = 0;
            ok.1 + range.0 + range.1
        }
        "#,
    );
    assert!(program.structs["Range"].is_tuple);
    assert_eq!(program.structs["Range"].invariants.len(), 1);
}

#[test]
fn rejects_bad_tuple_struct_invariants() {
    assert_error(
        r#"
        module demo;
        struct Pair(i32, i32)
            invariant { self.0 + self.1 };
        fn main() -> i32 { 0 }
        "#,
        "SAQ1038",
    );
    assert_error(
        r#"
        module demo;
        struct Pair(i32, i32)
            invariant { self.0 <= self.1 };
        fn main() -> i32 { let pair = Pair(1); pair.0 }
        "#,
        "SAQ1005",
    );
}

#[test]
fn checks_generic_struct_invariants() {
    let program = assert_ok(
        r#"
        module demo;
        struct Tagged<T> {
            tag: T,
            value: i32,
            invariant { self.value >= 0 }
        }
        fn main() -> i32 {
            let a = Tagged { tag: 1, value: 2 };
            let b = Tagged { tag: 3 as i64, value: 4 };
            a.value + b.value
        }
        "#,
    );
    assert_eq!(program.structs["Tagged"].invariants.len(), 1);
    assert!(program.structs["Tagged"].invariant_self.is_some());
}

#[test]
fn rejects_bad_struct_invariants() {
    assert_error(
        r#"
        module demo;
        struct Range {
            start: i32,
            invariant { self.start + 1 }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1038",
    );
    assert_error(
        r#"
        module demo;
        struct Range {
            start: i32,
            invariant { let value = 1; self.start == value }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn checks_higher_ranked_lifetimes() {
    assert_ok(
        r#"
        module demo;
        trait Marker { fn mark(&self) -> i32; }
        struct Value { v: i32 }
        impl Marker for Value { fn mark(&self) -> i32 { self.v } }
        struct Holder { f: for<'a> fn(&'a i32) -> &'a i32 }
        fn identity<'a>(value: &'a i32) -> &'a i32 { value }
        fn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 {
            *f(value)
        }
        fn use_where<T>(value: T) -> T where for<'a> T: Marker { value }
        fn make() -> for<'a> fn(&'a i32) -> &'a i32 { identity }
        fn main() -> i32 {
            let f: for<'a> fn(&'a i32) -> &'a i32 = identity;
            let holder = Holder { f: identity };
            let g = make();
            let x = 42;
            let wrapped = use_where(Value { v: 1 });
            apply(identity, &x) + *f(&x) + *(holder.f)(&x) + *g(&x) + wrapped.v - 127
        }
        "#,
    );
}

#[test]
fn rejects_bad_higher_ranked_lifetimes() {
    assert_error(
        r#"
        module demo;
        fn bad(f: for<'a> fn(&'b i32) -> i32) {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn bad<'a>(f: for<'a> fn(&'a i32) -> i32) {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn bad(f: for<'a, 'a> fn(&'a i32) -> i32) {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        trait Marker { fn mark(&self) -> i32; }
        fn need<T>(value: T) -> T where for<'a> T: Marker { value }
        fn main() -> i32 { let _ = need(1); 0 }
        "#,
        "SAQ1018",
    );
    assert_error(
        r#"
        module demo;
        trait Marker { fn mark(&self) -> i32; }
        fn bad<T>(value: T) -> T where for<'a> T: Marker<'missing> { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_contracts() {
    let program = assert_ok(
        r#"
        module demo;
        fn divide(a: i32, b: i32) -> i32
            requires b != 0
            ensures result * b == a
        {
            a / b
        }
        fn main() -> i32 { divide(42, 1) }
        "#,
    );
    assert_eq!(program.functions["divide"].requires.len(), 1);
    assert_eq!(program.functions["divide"].ensures.len(), 1);
    assert!(program.functions["divide"].contract_result.is_some());
}

#[test]
fn rejects_bad_contracts() {
    assert_error(
        r#"
        module demo;
        fn bad(value: i32) -> i32 requires value { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1038",
    );
    assert_error(
        r#"
        module demo;
        fn bad(value: i32) -> i32 ensures missing > value { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1002",
    );
    assert_error(
        r#"
        module demo;
        extern "C" fn bad(value: i32) -> i32 requires value > 0;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn checks_unsafe_contexts() {
    assert_ok(
        r#"
        module demo;
        unsafe fn danger(value: i32) -> i32 { value }
        unsafe fn outer(value: i32) -> i32 { danger(value) }
        unsafe fn read(ptr: *const i32) -> i32 { *ptr }
        async fn async_unsafe(value: i32) -> i32 {
            await yield_now();
            unsafe { danger(value) }
        }
        fn main() -> i32 {
            let a = unsafe { danger(40) };
            let b = unsafe { outer(2) };
            a + b - 42
        }
        "#,
    );
}

#[test]
fn rejects_unsafe_operations_outside_unsafe() {
    assert_error(
        r#"
        module demo;
        unsafe fn danger() -> i32 { 42 }
        fn main() -> i32 { danger() }
        "#,
        "SAQ1036",
    );
    assert_error(
        r#"
        module demo;
        fn read(ptr: *const i32) -> i32 { *ptr }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1036",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        unsafe extern "C" fn abs(value: i32) -> i32;
        fn main() -> i32 { abs(-42) }
        "#,
        "SAQ1036",
    );
}

#[test]
fn checks_use_site_lifetime_arguments() {
    assert_ok(
        r#"
        module demo;
        struct Pair<'a> { left: &'a i32, right: &'a i32 }
        fn get<'a>(pair: Pair<'a>) -> &'a i32 { pair.left }
        fn get_static(pair: Pair<'static>) -> i32 { *pair.right }
        fn main() -> i32 {
            let x = 40;
            let y = 2;
            let pair: Pair = Pair { left: &x, right: &y };
            let static_pair: Pair<'static> = Pair { left: &x, right: &y };
            *get(pair) + get_static(static_pair)
        }
        "#,
    );
}

#[test]
fn rejects_bad_use_site_lifetime_arguments() {
    assert_error(
        r#"
        module demo;
        struct Pair<'a> { left: &'a i32 }
        fn get<'a, 'b>(pair: Pair<'a, 'b>) -> i32 { *pair.left }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        struct Pair<'a> { left: &'a i32 }
        fn get(pair: Pair<'missing>) -> i32 { *pair.left }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        struct Plain { value: i32 }
        fn get(pair: Plain<'static>) -> i32 { pair.value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_explicit_lifetimes() {
    assert_ok(
        r#"
        module demo;
        struct Pair<'a> { left: &'a i32, right: &'a i32 }
        fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32 { b }
        fn reborrow<'a>(a: &'a i32) -> &'a i32 { &*a }
        fn rebind<'a: 'b, 'b>(a: &'a i32) -> &'b i32 { a }
        fn keep<'a, T: 'a>(value: &'a T) -> &'a T { value }
        fn sum(pair: &Pair) -> i32 { *pair.left + *pair.right }
        fn main() -> i32 {
            let x = 40;
            let y = 2;
            let pair = Pair { left: &x, right: &y };
            *first(&x, &y) + *reborrow(&x) + *rebind(&x) + *keep(&x) + sum(&pair) - 164
        }
        "#,
    );
}

#[test]
fn rejects_bad_explicit_lifetimes() {
    assert_error(
        r#"
        module demo;
        fn pick<'a, 'b>(a: &'a i32, b: &'b i32) -> &'a i32 { b }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
    assert_error(
        r#"
        module demo;
        fn first(a: &'missing i32) -> i32 { *a }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn keep<'a, T: 'missing>(value: &'a T) -> &'a T { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        struct Pair<'a, 'a> { left: &'a i32 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_generic_function_values() {
    assert_ok(
        r#"
        module demo;
        fn id<T>(value: T) -> T { value }
        fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
        struct Mapper { f: fn(i32) -> i32 }
        fn make() -> fn(i32) -> i32 { id }
        fn main() -> i32 {
            let f: fn(i32) -> i32 = id;
            let g: fn(i64) -> i64 = id;
            let t = id::<u8>;
            let a = f(41);
            let b = g(42 as i64);
            let u = t(7 as u8);
            let c = apply(id, 42);
            let mapper = Mapper { f: id };
            let d = (mapper.f)(42);
            let h = make();
            let e = h(42);
            if a == 41 && b == 42 as i64 && u == 7 as u8
                && c == 42 && d == 42 && e == 42
            {
                0
            } else {
                1
            }
        }
        "#,
    );
}

#[test]
fn checks_async_generic_function_values() {
    assert_ok(
        r#"
        module demo;
        async fn id<T>(value: T) -> T {
            await yield_now();
            value
        }
        async fn main() -> i32 {
            let f: fn(i32) -> i32 = id;
            let g: fn(i64) -> i64 = id;
            let h = id::<u8>;
            let a = f(41);
            let b = g(42 as i64);
            let c = h(7 as u8);
            if a == 41 && b == 42 as i64 && c == 7 as u8 { 0 } else { 1 }
        }
        "#,
    );
}

#[test]
fn rejects_bad_generic_function_values() {
    assert_error(
        r#"
        module demo;
        fn id<T>(value: T) -> T { value }
        fn main() -> i32 { let f = id; 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn id<T>(value: T) -> T { value }
        fn main() -> i32 { let f: fn(i32) -> i64 = id; 0 }
        "#,
        "SAQ1004",
    );
    assert_error(
        r#"
        module demo;
        fn id<T>(value: T) -> T { value }
        fn wrap<T>(value: T) -> i32 {
            let f: fn(T) -> T = id;
            0
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_function_pointer_values_and_indirect_calls() {
    let program = assert_ok(
        r#"
        module demo;
        fn double(value: i32) -> i32 { value * 2 }
        struct Mapper { f: fn(i32) -> i32 }
        fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
        fn main() -> i32 {
            let mapper = Mapper { f: double };
            let a = (mapper.f)(21);
            let b = apply(double, 21);
            if a == 42 && b == 42 { 42 } else { 1 }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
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
            let z = r;
            let _ = z;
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
            let c = *a;
            let d = *b;
            c + d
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
    assert!(program.methods.contains_key("Pair<T>::first"));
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

#[test]
fn nll_allows_borrow_to_end_before_assignment() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &mut x;
            *r = 2;
            x = 3;
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_allows_new_borrow_after_last_use() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let a = &x;
            let y = *a;
            let b = &mut x;
            *b = y + 1;
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_assignment_while_borrow_is_live() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &x;
            x = 2;
            let y = *r;
            y
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_rejects_two_mutable_borrows_that_are_both_live() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let a = &mut x;
            let b = &mut x;
            *a = 1;
            *b = 2;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_rejects_borrowing_a_moved_value() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let x = "hello";
            let y = x;
            let r = &x;
            let z = r;
            let _ = z;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_rejects_returning_a_reference_to_a_local() {
    assert_error(
        r#"
        module demo;
        fn bad() -> &i32 {
            let x = 1;
            &x
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_allows_returning_a_parameter_reference() {
    let program = assert_ok(
        r#"
        module demo;
        fn id(x: &i32) -> &i32 { x }
        fn main() -> i32 { 0 }
        "#,
    );
    assert_eq!(
        program.functions["id"].ret,
        Ty::Ref {
            mutable: false,
            inner: Box::new(Ty::I32),
        }
    );
}

#[test]
fn nll_rejects_reference_outliving_inner_block() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            var r = &x;
            {
                let y = 2;
                r = &y;
            }
            *r
        }
        "#,
        "SAQ1020",
    );
}

#[test]
fn borrowing_views_keep_their_owner_live() {
    assert_ok(
        r#"
        module demo;
        struct Holder { name: String, value: i32 }
        struct View { value: &i32 }
        impl Holder {
            pub fn view(&self) -> View { View { value: &self.value } }
        }
        fn main() -> i32 {
            let holder = Holder { name: "x", value: 41 };
            let view = holder.view();
            let read = *view.value;
            let moved = holder;
            read + moved.value - 40
        }
        "#,
    );
}

#[test]
fn rejects_moving_an_owner_while_a_borrowing_view_is_live() {
    assert_error(
        r#"
        module demo;
        struct Holder { name: String, value: i32 }
        struct View { value: &i32 }
        impl Holder {
            pub fn view(&self) -> View { View { value: &self.value } }
        }
        fn main() -> i32 {
            let holder = Holder { name: "x", value: 41 };
            let view = holder.view();
            let moved = holder;
            *view.value + moved.value
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn rejects_returning_a_view_of_a_local() {
    assert_error(
        r#"
        module demo;
        struct Holder { name: String, value: i32 }
        struct View { value: &i32 }
        impl Holder {
            pub fn view(&self) -> View { View { value: &self.value } }
        }
        fn make() -> View {
            let holder = Holder { name: "x", value: 1 };
            holder.view()
        }
        fn main() -> i32 { *make().value }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_allows_disjoint_field_borrows() {
    let program = assert_ok(
        r#"
        module demo;
        struct Pair { a: i32, b: i32 }
        fn main() -> i32 {
            var pair = Pair { a: 1, b: 2 };
            let a = &mut pair.a;
            let b = &pair.b;
            *a = 3;
            *b
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_overlapping_field_borrows() {
    assert_error(
        r#"
        module demo;
        struct Pair { a: i32, b: i32 }
        fn main() -> i32 {
            var pair = Pair { a: 1, b: 2 };
            let a = &mut pair.a;
            let b = &pair.a;
            *a = 3;
            *b
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_ends_a_loop_local_borrow_after_the_loop() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            var i = 0;
            while i < 1 {
                let r = &x;
                i = i + *r;
            }
            x = 3;
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_assignment_in_a_loop_while_the_borrow_is_live() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &x;
            var i = 0;
            while i < 1 {
                x = 2;
                i = i + 1;
            }
            let y = *r;
            y
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_reference_alias_extends_the_loan() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &x;
            let s = r;
            x = 2;
            let y = *s;
            y
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn nll_reference_alias_ends_at_the_last_use() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            let r = &x;
            let s = r;
            let y = *s;
            x = 2;
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_returning_a_reference_held_by_a_binding() {
    assert_error(
        r#"
        module demo;
        fn bad() -> &i32 {
            let x = 1;
            let r = &x;
            r
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_allows_a_borrow_used_inside_an_inner_block() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x = 1;
            var r = &x;
            {
                let y = 2;
                r = &y;
                let z = *r;
                x = z;
            }
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_returning_a_reference_to_a_value_parameter() {
    assert_error(
        r#"
        module demo;
        fn bad(x: i32) -> &i32 { &x }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_allows_returning_a_reborrow_of_a_parameter_reference() {
    let program = assert_ok(
        r#"
        module demo;
        struct Pair { a: i32, b: i32 }
        fn get(pair: &Pair) -> &i32 { &pair.a }
        fn main() -> i32 { 0 }
        "#,
    );
    assert_eq!(
        program.functions["get"].ret,
        Ty::Ref {
            mutable: false,
            inner: Box::new(Ty::I32),
        }
    );
}

#[test]
fn nll_rejects_returning_a_reborrow_of_a_local_reference() {
    assert_error(
        r#"
        module demo;
        fn bad() -> &i32 {
            let x = 1;
            let r = &x;
            &*r
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_rejects_returning_a_reference_to_a_temporary_reborrow() {
    assert_error(
        r#"
        module demo;
        fn bad() -> &i32 {
            let x = 1;
            &*&x
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1020",
    );
}

#[test]
fn nll_rejects_use_of_uninitialized_local() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let x: i32;
            x
        }
        "#,
        "SAQ1021",
    );
}

#[test]
fn nll_allows_use_after_assignment() {
    let program = assert_ok(
        r#"
        module demo;
        fn main() -> i32 {
            var x: i32;
            x = 1;
            x
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nll_rejects_conditionally_initialized_local() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            var x: i32;
            if 1 > 0 {
                x = 1;
            }
            x
        }
        "#,
        "SAQ1021",
    );
}

#[test]
fn nll_rejects_borrow_of_uninitialized_local() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            let x: i32;
            let r = &x;
            let _ = r;
            0
        }
        "#,
        "SAQ1021",
    );
}

#[test]
fn checks_dynamic_trait_dispatch() {
    let program = assert_ok(
        r#"
        module demo;
        trait Describe { fn value(&self) -> i32; }
        struct User { id: i32 }
        impl Describe for User {
            fn value(&self) -> i32 { self.id }
        }
        fn read(value: &dyn Describe) -> i32 { value.value() }
        fn main() -> i32 {
            let user = User { id: 42 };
            read(&user)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
    assert!(program.functions["read"].body.tail.is_some());
}

#[test]
fn rejects_dyn_without_impl() {
    assert_error(
        r#"
        module demo;
        trait Describe { fn value(&self) -> i32; }
        struct Plain { id: i32 }
        fn read(value: &dyn Describe) -> i32 { value.value() }
        fn main() -> i32 {
            let plain = Plain { id: 1 };
            read(&plain)
        }
        "#,
        "SAQ1018",
    );
}

#[test]
fn rejects_dyn_with_generic_method() {
    assert_error(
        r#"
        module demo;
        trait Bad { fn id<T>(&self, value: T) -> T; }
        struct User { id: i32 }
        fn read(value: &dyn Bad) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1022",
    );
}

#[test]
fn rejects_dyn_with_by_value_receiver() {
    assert_error(
        r#"
        module demo;
        trait Bad { fn consume(self) -> i32; }
        fn read(value: &dyn Bad) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1022",
    );
}

#[test]
fn rejects_shared_dyn_calling_mut_method() {
    assert_error(
        r#"
        module demo;
        trait Counter { fn bump(&mut self) -> i32; }
        struct Value { n: i32 }
        impl Counter for Value { fn bump(&mut self) -> i32 { self.n } }
        fn read(value: &dyn Counter) -> i32 { value.bump() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn checks_mutable_dyn_dispatch() {
    let program = assert_ok(
        r#"
        module demo;
        trait Counter { fn bump(&mut self) -> i32; }
        struct Value { n: i32 }
        impl Counter for Value {
            fn bump(&mut self) -> i32 { self.n = self.n + 1; self.n }
        }
        fn read(value: &mut dyn Counter) -> i32 { value.bump() }
        fn main() -> i32 {
            var value = Value { n: 0 };
            read(&mut value)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_dyn_with_unknown_trait() {
    assert_error(
        r#"
        module demo;
        fn read(value: &dyn Missing) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1019",
    );
}

#[test]
fn checks_dyn_coercion_in_let_and_return() {
    let program = assert_ok(
        r#"
        module demo;
        trait Describe { fn value(&self) -> i32; }
        struct User { id: i32 }
        impl Describe for User { fn value(&self) -> i32 { self.id } }
        fn as_dyn(value: &User) -> &dyn Describe { value }
        fn main() -> i32 {
            let user = User { id: 42 };
            let dynamic: &dyn Describe = &user;
            let returned = as_dyn(&user);
            dynamic.value() + returned.value() - 42
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_effect_handlers() {
    let program = assert_ok(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Mock { value: i32 }
        impl Network for Mock {
            fn get(&self, url: String) -> i32 { self.value }
        }
        fn fetch() -> i32 !{Network} { Network.get("https://example.com") }
        fn main() -> i32 {
            handle Network with Mock { value: 42 } {
                fetch()
            }
        }
        "#,
    );
    assert!(program.functions["main"].effects.is_empty());
    assert!(program.functions["fetch"].effects.contains("Network"));
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn nested_effect_handlers_shadow() {
    let program = assert_ok(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Outer { value: i32 }
        struct Inner { value: i32 }
        impl Network for Outer { fn get(&self, url: String) -> i32 { self.value } }
        impl Network for Inner { fn get(&self, url: String) -> i32 { self.value } }
        fn main() -> i32 {
            handle Network with Outer { value: 1 } {
                handle Network with Inner { value: 42 } {
                    Network.get("x")
                }
            }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_unhandled_public_effect() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        pub fn fetch() -> i32 { Network.get("x") }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1012",
    );
}

#[test]
fn rejects_mismatched_handler_method() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Mock { value: i32 }
        impl Network for Mock {
            fn get(&self, url: String) -> bool { true }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1023",
    );
}

#[test]
fn rejects_handler_missing_operation() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Mock { value: i32 }
        impl Network for Mock {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1023",
    );
}

#[test]
fn rejects_handle_with_non_implementing_type() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Plain { value: i32 }
        fn main() -> i32 {
            handle Network with Plain { value: 1 } {
                Network.get("x")
            }
        }
        "#,
        "SAQ1023",
    );
}

#[test]
fn rejects_return_inside_handle_body() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get(url: String) -> i32; }
        struct Mock { value: i32 }
        impl Network for Mock { fn get(&self, url: String) -> i32 { self.value } }
        fn main() -> i32 {
            handle Network with Mock { value: 1 } {
                return 1;
            }
        }
        "#,
        "SAQ1024",
    );
}

#[test]
fn checks_multi_trait_dynamic_dispatch() {
    let program = assert_ok(
        r#"
        module demo;
        trait Left { fn left(&self) -> i32; }
        trait Right { fn right(&self) -> i32; }
        struct Pair { a: i32, b: i32 }
        impl Left for Pair { fn left(&self) -> i32 { self.a } }
        impl Right for Pair { fn right(&self) -> i32 { self.b } }
        fn sum(value: &dyn Left + Right) -> i32 {
            value.left() + value.right()
        }
        fn main() -> i32 {
            let pair = Pair { a: 40, b: 2 };
            sum(&pair)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_trait_object_upcast() {
    let program = assert_ok(
        r#"
        module demo;
        trait Left { fn left(&self) -> i32; }
        trait Right { fn right(&self) -> i32; }
        struct Pair { a: i32, b: i32 }
        impl Left for Pair { fn left(&self) -> i32 { self.a } }
        impl Right for Pair { fn right(&self) -> i32 { self.b } }
        fn read(value: &dyn Left) -> i32 { value.left() }
        fn both(value: &dyn Left + Right) -> i32 {
            let up: &dyn Left = value;
            read(up) + value.right()
        }
        fn main() -> i32 {
            let pair = Pair { a: 40, b: 2 };
            both(&pair)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_missing_impl_for_one_trait_bound() {
    assert_error(
        r#"
        module demo;
        trait Left { fn left(&self) -> i32; }
        trait Right { fn right(&self) -> i32; }
        struct Pair { a: i32 }
        impl Left for Pair { fn left(&self) -> i32 { self.a } }
        fn f(value: &dyn Left + Right) -> i32 { value.left() }
        fn main() -> i32 {
            let pair = Pair { a: 1 };
            f(&pair)
        }
        "#,
        "SAQ1018",
    );
}

#[test]
fn rejects_adding_a_trait_in_an_upcast() {
    assert_error(
        r#"
        module demo;
        trait Left { fn left(&self) -> i32; }
        trait Right { fn right(&self) -> i32; }
        fn f(value: &dyn Left) -> i32 {
            let up: &dyn Left + Right = value;
            up.left()
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1025",
    );
}

#[test]
fn rejects_ambiguous_multi_trait_method() {
    assert_error(
        r#"
        module demo;
        trait Left { fn get(&self) -> i32; }
        trait Right { fn get(&self) -> i32; }
        fn f(value: &dyn Left + Right) -> i32 { value.get() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1025",
    );
}

#[test]
fn checks_associated_type_projection() {
    let program = assert_ok(
        r#"
        module demo;
        trait Container {
            type Item;
            fn get(&self) -> Self::Item;
        }
        struct IntBox { value: i32 }
        impl Container for IntBox {
            type Item = i32;
            fn get(&self) -> Self::Item { self.value }
        }
        fn unwrap<T: Container>(value: T) -> T::Item {
            value.get()
        }
        fn main() -> i32 {
            unwrap(IntBox { value: 42 })
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_missing_associated_type_in_impl() {
    assert_error(
        r#"
        module demo;
        trait Container { type Item; fn get(&self) -> i32; }
        struct IntBox { value: i32 }
        impl Container for IntBox {
            fn get(&self) -> i32 { self.value }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_unknown_associated_type_in_impl() {
    assert_error(
        r#"
        module demo;
        trait Container { type Item; fn get(&self) -> i32; }
        struct IntBox { value: i32 }
        impl Container for IntBox {
            type Other = i32;
            fn get(&self) -> i32 { self.value }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_generic_projection_without_a_bound() {
    assert_error(
        r#"
        module demo;
        trait Container { type Item; }
        fn unwrap<T>(value: T) -> T::Item { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn checks_async_task_spawn_and_join() {
    let program = assert_ok(
        r#"
        module demo;
        async fn work(value: i32) -> i32 {
            await yield_now();
            value + 1
        }
        async fn main() -> i32 {
            let first = spawn(work(40));
            let second = spawn(work(1));
            let a = await first;
            let b = await second;
            a + b - 1
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn rejects_spawning_a_sync_function() {
    assert_error(
        r#"
        module demo;
        fn work(value: i32) -> i32 { value }
        fn main() -> i32 {
            let task = spawn(work(1));
            let _ = task;
            0
        }
        "#,
        "SAQ1027",
    );
}

#[test]
fn rejects_cancelling_a_non_task() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            cancel(1);
            0
        }
        "#,
        "SAQ1027",
    );
}

#[test]
fn rejects_spawning_a_task_with_unhandled_effects() {
    assert_error(
        r#"
        module demo;
        effect Network { fn get() -> i32; }
        async fn work() -> i32 !{Network} { Network.get() }
        fn main() -> i32 {
            let task = spawn(work());
            let _ = task;
            0
        }
        "#,
        "SAQ1027",
    );
}

#[test]
fn await_moves_a_task_handle() {
    assert_error(
        r#"
        module demo;
        async fn work() -> i32 { await yield_now(); 1 }
        async fn main() -> i32 {
            let task = spawn(work());
            let first = await task;
            let second = await task;
            first + second
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn allows_spawning_a_task_that_handles_its_effects() {
    let program = assert_ok(
        r#"
        module demo;
        effect Network { fn get() -> i32; }
        struct Mock { value: i32 }
        impl Network for Mock { fn get(&self) -> i32 { self.value } }
        async fn work() -> i32 {
            handle Network with Mock { value: 42 } {
                Network.get()
            }
        }
        async fn main() -> i32 {
            let task = spawn(work());
            await task
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn checks_multishot_effect_resume() {
    let program = assert_ok(
        r#"
        module demo;
        effect Choose { fn choose() -> i32; }
        struct Handler {}
        impl Choose for Handler {
            fn choose(&self) -> i32 {
                let a = resume(1);
                let b = resume(2);
                a + b
            }
        }
        fn main() -> i32 {
            handle Choose with Handler {} {
                let x = Choose.choose();
                x * 10
            }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
    assert!(program.multi_shot_effects.contains("Choose|Handler"));
}

#[test]
fn rejects_resume_outside_effect_handler() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 { resume(1) }
        "#,
        "SAQ1028",
    );
}

#[test]
fn allows_multishot_body_to_capture_outer_locals() {
    let program = assert_ok(
        r#"
        module demo;
        effect Choose { fn choose() -> i32; }
        struct Handler {}
        impl Choose for Handler {
            fn choose(&self) -> i32 {
                resume(1) + resume(2)
            }
        }
        fn main() -> i32 {
            let outside = 100;
            handle Choose with Handler {} {
                let x = Choose.choose();
                x * outside
            }
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_unsupported_multishot_result_type() {
    assert_error(
        r#"
        module demo;
        effect Choice { fn choose() -> i128; }
        struct Handler {}
        impl Choice for Handler {
            fn choose(&self) -> i128 { resume(1) }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn rejects_return_inside_multishot_body() {
    assert_error(
        r#"
        module demo;
        effect Choose { fn choose() -> i32; }
        struct Handler {}
        impl Choose for Handler {
            fn choose(&self) -> i32 { resume(1) }
        }
        fn main() -> i32 {
            handle Choose with Handler {} {
                return 1;
            }
        }
        "#,
        "SAQ1028",
    );
}

#[test]
fn rejects_multishot_operation_with_aggregate_parameter() {
    assert_error(
        r#"
        module demo;
        struct Payload { value: i32 }
        effect Ask { fn ask(payload: Payload) -> i32; }
        struct Handler {}
        impl Ask for Handler {
            fn ask(&self, payload: Payload) -> i32 { resume(payload.value) }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn rejects_multishot_operation_with_too_many_parameters() {
    assert_error(
        r#"
        module demo;
        effect Ask { fn ask(a: i32, b: i32, c: i32, d: i32, e: i32) -> i32; }
        struct Handler {}
        impl Ask for Handler {
            fn ask(&self, a: i32, b: i32, c: i32, d: i32, e: i32) -> i32 {
                resume(a + b + c + d + e)
            }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1028",
    );
}

#[test]
fn checks_c_ffi_declaration_and_call() {
    let program = assert_ok(
        r#"
        module demo;
        #[ffi(C)]
        extern "C" fn abs(value: i32) -> i32;
        fn main() -> i32 { unsafe { abs(-42) } }
        "#,
    );
    assert!(program.ffi_functions.contains_key("abs"));
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_c_ffi_unsafe_parameter_type() {
    assert_error(
        r#"
        module demo;
        extern "C" fn consume(value: bool) -> i32;
        fn main() -> i32 { consume(true) }
        "#,
        "SAQ1029",
    );
}

#[test]
fn rejects_c_ffi_struct_return_type() {
    assert_error(
        r#"
        module demo;
        struct Payload { value: i32 }
        extern "C" fn make() -> Payload;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn checks_c_ffi_export_definition() {
    let program = assert_ok(
        r#"
        module demo;
        #[ffi(C)]
        pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
        fn main() -> i32 { add(40, 2) }
        "#,
    );
    assert!(program.ffi_functions.is_empty());
    let add = &program.functions["add"];
    assert!(add.is_ffi_export);
    assert_eq!(add.module, "demo");
}

#[test]
fn checks_variadic_c_ffi() {
    let program = assert_ok(
        r#"
        module demo;
        #[ffi(C)]
        pub unsafe extern "C" fn printf(format: String, ...) -> i32;
        fn main() -> i32 {
            let written = unsafe { printf("value=%d\n", 42) };
            if written > 0 { 0 } else { 1 }
        }
        "#,
    );
    let signature = &program.ffi_functions["printf"];
    assert!(signature.variadic);
    assert_eq!(signature.params.len(), 1);
}

#[test]
fn rejects_bad_variadic_c_ffi() {
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        extern "C" fn bad(count: i32, ...) -> i32;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        pub unsafe extern "C" fn bad(count: i32, ...) -> i32 { count }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        fn bad(count: i32, ...) -> i32 { count }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1014",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        unsafe extern "C" fn printf(format: String, ...) -> i32;
        fn main() -> i32 { let _ = unsafe { printf("x", true) }; 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn accepts_c_export_ownership_and_safety_contracts() {
    let program = assert_ok(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(text = borrow_shared, ret = copy)]
        #[safety("text must be a valid NUL-terminated string")]
        pub extern "C" fn length(text: String) -> i32 { 0 }

        #[ffi(C)]
        #[ownership(buffer = transfer, ret = copy)]
        #[safety("buffer must come from the matching allocator")]
        pub unsafe extern "C" fn release(buffer: *mut u8) -> i32 { 0 }

        #[ffi(C)]
        #[ownership(callback = copy, value = copy, ret = copy)]
        #[safety("callback must be callable with the supplied value")]
        pub unsafe extern "C" fn apply(callback: fn(i32) -> i32, value: i32) -> i32 {
            callback(value)
        }
        fn main() -> i32 { 0 }
        "#,
    );
    let length = program.functions["length"]
        .ffi_contract
        .as_ref()
        .expect("length contract");
    assert_eq!(length.params, [crate::OwnershipKind::BorrowShared]);
    assert_eq!(length.ret, crate::OwnershipKind::Copy);
    assert_eq!(
        length.safety.as_deref(),
        Some("text must be a valid NUL-terminated string")
    );
    let release = program.functions["release"]
        .ffi_contract
        .as_ref()
        .expect("release contract");
    assert_eq!(release.params, [crate::OwnershipKind::Transfer]);
    assert!(program.functions["apply"]
        .ffi_contract
        .as_ref()
        .is_some_and(
            |contract| contract.params == [crate::OwnershipKind::Copy, crate::OwnershipKind::Copy]
        ));
}

#[test]
fn rejects_missing_or_invalid_c_export_contracts() {
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[safety("text must be valid")]
        pub extern "C" fn length(text: String) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(missing = borrow_shared)]
        #[safety("text must be valid")]
        pub extern "C" fn length(text: String) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(ptr = copy)]
        #[safety("ptr must be valid")]
        pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(ptr = borrow_mut)]
        #[safety("ptr must be valid")]
        pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(ptr = borrow_shared)]
        pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ownership(value = copy)]
        pub fn plain(value: i32) -> i32 { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(text = copy, text = borrow_shared)]
        #[safety("text must be valid")]
        pub extern "C" fn length(text: String) -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        #[ownership(ptr = borrow_shared)]
        #[safety]
        pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn accepts_compiler_generated_plugin_metadata() {
    let program = assert_ok(
        r#"
        module demo;
        #[plugin(
            name = "demo.plugin",
            version = "1.2.3",
            capabilities = "network,effects",
            shutdown = "plugin_shutdown"
        )]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        #[ffi(C)]
        pub extern "C" fn plugin_shutdown() { }
        #[ffi(C)]
        pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
        fn main() -> i32 { 0 }
        "#,
    );
    let plugin = program.functions["plugin_init"]
        .plugin
        .as_ref()
        .expect("plugin metadata");
    assert_eq!(plugin.name, "demo.plugin");
    assert_eq!(plugin.version, "1.2.3");
    assert_eq!(plugin.capabilities, ["effects", "network"]);
    assert_eq!(plugin.shutdown.as_deref(), Some("plugin_shutdown"));
}

#[test]
fn rejects_invalid_compiler_generated_plugin_metadata() {
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0")]
        pub fn plugin_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(version = "1.0.0")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0", capabilities = "network bad")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0")]
        #[ffi(C)]
        pub extern "C" fn plugin_init(value: i32) -> i32 { value }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> () { }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0", shutdown = "missing")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0", shutdown = "plugin_shutdown")]
        #[ffi(C)]
        pub extern "C" fn plugin_init() -> i32 { 0 }
        pub fn plugin_shutdown() { }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[plugin(name = "demo.plugin", version = "1.0.0")]
        #[ffi(C)]
        pub extern "C" fn first_init() -> i32 { 0 }
        #[plugin(name = "other.plugin", version = "1.0.0")]
        #[ffi(C)]
        pub extern "C" fn second_init() -> i32 { 0 }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn checks_c_ffi_callback_signatures() {
    let program = assert_ok(
        r#"
        module demo;
        #[ffi(C)]
        unsafe extern "C" fn apply(callback: fn(i32) -> i32, value: i32) -> i32;
        #[ffi(C)]
        unsafe extern "C" fn get_callback() -> fn(i32) -> i32;
        #[ffi(C)]
        #[safety("callback must be a valid function pointer")]
        pub unsafe extern "C" fn call(callback: fn(i32) -> i32, value: i32) -> i32 {
            callback(value)
        }
        fn main() -> i32 { 0 }
        "#,
    );
    assert!(program.ffi_functions.contains_key("apply"));
    assert!(program.ffi_functions.contains_key("get_callback"));
    assert!(program.functions["call"].is_ffi_export);
}

#[test]
fn rejects_bad_c_ffi_callback_signatures() {
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        unsafe extern "C" fn bad(callback: fn(bool) -> i32) -> i32;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        extern "C" fn bad(callback: fn(i32) -> i32) -> i32;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        unsafe extern "C" fn bad() -> fn(i32) -> bool;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        pub extern "C" fn bad(callback: fn(i32) -> i32) -> i32 {
            callback(1)
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn rejects_non_public_c_ffi_export() {
    assert_error(
        r#"
        module demo;
        #[ffi(C)]
        extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn rejects_unknown_foreign_abi() {
    assert_error(
        r#"
        module demo;
        extern "Rust" fn call(value: i32) -> i32;
        fn main() -> i32 { 0 }
        "#,
        "SAQ1029",
    );
}

#[test]
fn checks_supertrait_upcast_and_methods() {
    let program = assert_ok(
        r#"
        module demo;
        trait Base { fn base(&self) -> i32; }
        trait Derived: Base { fn derived(&self) -> i32; }
        struct Value { a: i32, b: i32 }
        impl Base for Value { fn base(&self) -> i32 { self.a } }
        impl Derived for Value { fn derived(&self) -> i32 { self.b } }
        fn read(value: &dyn Derived) -> i32 {
            let base: &dyn Base = value;
            base.base() + value.derived()
        }
        fn main() -> i32 {
            let value = Value { a: 40, b: 2 };
            read(&value)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
    assert!(program.trait_supertraits["Derived"].contains("Base"));
}

#[test]
fn rejects_missing_supertrait_impl() {
    assert_error(
        r#"
        module demo;
        trait Base { fn base(&self) -> i32; }
        trait Derived: Base { fn derived(&self) -> i32; }
        struct Value { a: i32 }
        impl Derived for Value { fn derived(&self) -> i32 { self.a } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1030",
    );
}

#[test]
fn rejects_upcast_to_unrelated_trait() {
    assert_error(
        r#"
        module demo;
        trait Left { fn left(&self) -> i32; }
        trait Right { fn right(&self) -> i32; }
        fn convert(value: &dyn Left) -> i32 {
            let other: &dyn Right = value;
            other.right()
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1025",
    );
}

#[test]
fn rejects_downcast_from_supertrait() {
    assert_error(
        r#"
        module demo;
        trait Base { fn base(&self) -> i32; }
        trait Derived: Base { fn derived(&self) -> i32; }
        fn convert(value: &dyn Base) -> i32 {
            let derived: &dyn Derived = value;
            derived.derived()
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1025",
    );
}

#[test]
fn rejects_unknown_supertrait() {
    assert_error(
        r#"
        module demo;
        trait Derived: Missing { fn value(&self) -> i32; }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1019",
    );
}

#[test]
fn rejects_supertrait_cycle() {
    assert_error(
        r#"
        module demo;
        trait Left: Right { fn left(&self) -> i32; }
        trait Right: Left { fn right(&self) -> i32; }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1030",
    );
}

#[test]
fn checks_dyn_associated_type_binding() {
    let program = assert_ok(
        r#"
        module demo;
        trait Container {
            type Item;
            fn get(&self) -> Self::Item;
        }
        struct IntBox { value: i32 }
        impl Container for IntBox {
            type Item = i32;
            fn get(&self) -> Self::Item { self.value }
        }
        fn read(value: &dyn Container<Item = i32>) -> i32 {
            value.get()
        }
        fn main() -> i32 {
            let boxed = IntBox { value: 42 };
            read(&boxed)
        }
        "#,
    );
    assert_eq!(program.functions["read"].ret, Ty::I32);
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_missing_dyn_associated_type_binding() {
    assert_error(
        r#"
        module demo;
        trait Container {
            type Item;
            fn get(&self) -> i32;
        }
        fn read(value: &dyn Container) -> i32 { value.get() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_unknown_dyn_associated_type_binding() {
    assert_error(
        r#"
        module demo;
        trait Container {
            type Item;
            fn get(&self) -> i32;
        }
        fn read(value: &dyn Container<Missing = i32>) -> i32 { value.get() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_mismatched_dyn_associated_type_binding() {
    assert_error(
        r#"
        module demo;
        trait Container {
            type Item;
            fn get(&self) -> i32;
        }
        struct IntBox { value: i32 }
        impl Container for IntBox {
            type Item = i32;
            fn get(&self) -> i32 { self.value }
        }
        fn take(value: &dyn Container<Item = i64>) -> i64 { value.get() as i64 }
        fn main() -> i32 {
            let boxed = IntBox { value: 1 };
            let _ = take(&boxed);
            0
        }
        "#,
        "SAQ1025",
    );
}

#[test]
fn checks_bounded_gat_trait_object() {
    let program = assert_ok(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn get(&self) -> Self::Output<i32>;
        }
        struct IntFactory {}
        impl Factory for IntFactory {
            type Output<T> = T;
            fn get(&self) -> Self::Output<i32> { 42 }
        }
        fn read(value: &dyn Factory<Output<i32> = i32>) -> i32 {
            value.get()
        }
        fn main() -> i32 {
            let factory = IntFactory {};
            read(&factory)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_unbound_gat_trait_object() {
    assert_error(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn get(&self) -> Self::Output<i32>;
        }
        fn read(value: &dyn Factory) -> i32 { value.get() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_gat_dyn_binding_arity() {
    assert_error(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn get(&self) -> Self::Output<i32>;
        }
        fn read(value: &dyn Factory<Output = i32>) -> i32 { value.get() }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1004",
    );
}

#[test]
fn rejects_mismatched_gat_dyn_binding() {
    assert_error(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn get(&self) -> Self::Output<i32>;
        }
        struct IntFactory {}
        impl Factory for IntFactory {
            type Output<T> = T;
            fn get(&self) -> Self::Output<i32> { 42 }
        }
        fn read(value: &dyn Factory<Output<i32> = i64>) -> i64 { value.get() as i64 }
        fn main() -> i32 {
            let factory = IntFactory {};
            let _ = read(&factory);
            0
        }
        "#,
        "SAQ1025",
    );
}

#[test]
fn checks_generic_associated_type_projection() {
    let program = assert_ok(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn id(&self) -> i32;
            fn make(&self) -> Self::Output<i32>;
        }
        struct IntFactory {}
        impl Factory for IntFactory {
            type Output<T> = T;
            fn id(&self) -> i32 { 1 }
            fn make(&self) -> Self::Output<i32> { 42 }
        }
        fn make() -> IntFactory::Output<i32> {
            42
        }
        fn main() -> i32 { make() }
        "#,
    );
    assert_eq!(program.functions["make"].ret, Ty::I32);
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_generic_associated_type_projection_arity() {
    assert_error(
        r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn id(&self) -> i32;
        }
        struct IntFactory {}
        impl Factory for IntFactory {
            type Output<T> = T;
            fn id(&self) -> i32 { 1 }
        }
        fn make() -> IntFactory::Output { 42 }
        fn main() -> i32 { make() }
        "#,
        "SAQ1004",
    );
}

#[test]
fn rejects_generic_associated_type_impl_parameter_mismatch() {
    assert_error(
        r#"
        module demo;
        trait Factory { type Output<T>; }
        struct IntFactory {}
        impl Factory for IntFactory {
            type Output<U> = U;
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn rejects_missing_generic_associated_type_in_impl() {
    assert_error(
        r#"
        module demo;
        trait Factory { type Output<T>; }
        struct IntFactory {}
        impl Factory for IntFactory {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1026",
    );
}

#[test]
fn checks_supertrait_dyn_associated_type_upcast() {
    let program = assert_ok(
        r#"
        module demo;
        trait Base {
            type Out;
            fn base(&self) -> Self::Out;
        }
        trait Derived: Base {
            fn derived(&self) -> i32;
            fn derived_base(&self) -> Self::Out;
        }
        struct Value { a: i32 }
        impl Base for Value {
            type Out = i32;
            fn base(&self) -> Self::Out { self.a }
        }
        impl Derived for Value {
            fn derived(&self) -> i32 { 2 }
            fn derived_base(&self) -> Self::Out { self.a + 1 }
        }
        fn read(value: &dyn Derived<Out = i32>) -> i32 {
            let base: &dyn Base<Out = i32> = value;
            let _ = value.derived_base();
            base.base() + value.derived()
        }
        fn main() -> i32 {
            let value = Value { a: 40 };
            read(&value)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_dyn_upcast_associated_type_mismatch() {
    assert_error(
        r#"
        module demo;
        trait Base {
            type Out;
            fn base(&self) -> Self::Out;
        }
        trait Derived: Base {
            fn derived(&self) -> i32;
        }
        fn read(value: &dyn Derived<Out = i32>) -> i32 {
            let _base: &dyn Base<Out = i64> = value;
            0
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1025",
    );
}

#[test]
fn checks_dyn_associated_type_binding_in_method_parameters() {
    let program = assert_ok(
        r#"
        module demo;
        trait Mapper {
            type Item;
            fn echo(&self, value: Self::Item) -> Self::Item;
        }
        struct IntMapper { value: i32 }
        impl Mapper for IntMapper {
            type Item = i32;
            fn echo(&self, value: Self::Item) -> Self::Item { value }
        }
        fn use_it(value: &dyn Mapper<Item = i32>) -> i32 {
            value.echo(7)
        }
        fn main() -> i32 {
            let mapper = IntMapper { value: 0 };
            use_it(&mapper)
        }
        "#,
    );
    assert_eq!(program.functions["use_it"].body.ty, Ty::I32);
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn checks_generic_impl_as_dynamic_dispatch_target() {
    let program = assert_ok(
        r#"
        module demo;
        trait Show {
            type Item;
            fn get(&self) -> Self::Item;
        }
        struct Wrapper<T> { value: T }
        impl<T> Show for Wrapper<T> {
            type Item = T;
            fn get(&self) -> Self::Item { self.value }
        }
        fn show_it(value: &dyn Show<Item = i32>) -> i32 {
            value.get()
        }
        fn main() -> i32 {
            let wrapped = Wrapper { value: 42 };
            show_it(&wrapped)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
    assert!(program.trait_impls.contains("Show|Wrapper"));
}

#[test]
fn rejects_generic_type_without_a_dyn_impl() {
    assert_error(
        r#"
        module demo;
        trait Show { fn get(&self) -> i32; }
        struct NoImpl<T> { value: T }
        fn show_it(value: &dyn Show) -> i32 { value.get() }
        fn main() -> i32 {
            let value = NoImpl { value: 1 };
            show_it(&value)
        }
        "#,
        "SAQ1018",
    );
}

#[test]
fn checks_gat_trait_object_supertrait_upcast() {
    let program = assert_ok(
        r#"
        module demo;
        trait Base {
            type Out<T>;
            fn base(&self) -> Self::Out<i32>;
        }
        trait Derived: Base {
            fn derived(&self) -> i32;
        }
        struct Value { a: i32 }
        impl Base for Value {
            type Out<T> = T;
            fn base(&self) -> Self::Out<i32> { self.a }
        }
        impl Derived for Value {
            fn derived(&self) -> i32 { 2 }
        }
        fn read(value: &dyn Derived<Out<i32> = i32>) -> i32 {
            let base: &dyn Base<Out<i32> = i32> = value;
            base.base() + value.derived()
        }
        fn main() -> i32 {
            let value = Value { a: 40 };
            read(&value)
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

fn check_with_externals(source: &str, externals: crate::Externals) -> CheckOutput {
    let parsed = parse_module(source);
    assert!(
        parsed.errors.is_empty(),
        "parse errors: {:?}",
        parsed.errors
    );
    crate::TypeChecker::with_externals(parsed.module.expect("module"), externals).run()
}

fn externals_for(source: &str) -> crate::Externals {
    let parsed = parse_module(source);
    assert!(
        parsed.errors.is_empty(),
        "parse errors: {:?}",
        parsed.errors
    );
    let (externals, diagnostics) = crate::collect_exports(&parsed.module.expect("module"));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    externals
}

#[test]
fn rejects_duplicate_trait_impl() {
    assert_error(
        r#"
        module demo;
        trait Marker {}
        struct Thing { value: i32 }
        impl Marker for Thing {}
        impl Marker for Thing {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1031",
    );
}

#[test]
fn allows_specialized_generic_and_concrete_impls() {
    let program = assert_ok(
        r#"
        module demo;
        trait Marker { fn mark(&self) -> i32; }
        struct Wrapper<T> { value: T }
        impl<T> Marker for Wrapper<T> {
            fn mark(&self) -> i32 { 1 }
        }
        impl Marker for Wrapper<i32> {
            fn mark(&self) -> i32 { 2 }
        }
        fn main() -> i32 { 0 }
        "#,
    );
    assert!(program.trait_impls.contains("Marker|Wrapper<i32>"));
    assert!(program.trait_impls.contains("Marker|Wrapper"));
}

#[test]
fn rejects_incomparable_overlapping_impls() {
    assert_error(
        r#"
        module demo;
        trait Marker {}
        struct Pair<T, U> { first: T, second: U }
        impl<T> Marker for Pair<T, i32> {}
        impl<U> Marker for Pair<bool, U> {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1031",
    );
}

#[test]
fn rejects_alpha_renamed_generic_impls() {
    assert_error(
        r#"
        module demo;
        trait Marker {}
        struct Wrapper<T> { value: T }
        impl<T> Marker for Wrapper<T> {}
        impl<U> Marker for Wrapper<U> {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1031",
    );
}

#[test]
fn accepts_disjoint_concrete_impls() {
    assert_ok(
        r#"
        module demo;
        trait Marker {}
        struct Wrapper<T> { value: T }
        impl Marker for Wrapper<i32> {}
        impl Marker for Wrapper<bool> {}
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn accepts_disjoint_method_bearing_impls() {
    let program = assert_ok(
        r#"
        module demo;
        trait Show { fn show(&self) -> i32; }
        struct Wrapper<T> { value: T }
        impl Show for Wrapper<i32> {
            fn show(&self) -> i32 { self.value }
        }
        impl Show for Wrapper<bool> {
            fn show(&self) -> i32 {
                if self.value { 2 } else { 0 }
            }
        }
        fn main() -> i32 {
            let number = Wrapper { value: 40 };
            let flag = Wrapper { value: true };
            number.show() + flag.show()
        }
        "#,
    );
    assert!(program.methods.contains_key("Wrapper<i32>::show"));
    assert!(program.methods.contains_key("Wrapper<bool>::show"));
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn allows_specialized_method_bearing_impls() {
    assert_ok(
        r#"
        module demo;
        trait Show { fn show(&self) -> i32; }
        struct Wrapper<T> { value: T }
        impl<T> Show for Wrapper<T> {
            fn show(&self) -> i32 { 1 }
        }
        impl Show for Wrapper<i32> {
            fn show(&self) -> i32 { 2 }
        }
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn rejects_duplicate_methods_on_the_same_self_type() {
    assert_error(
        r#"
        module demo;
        trait Show { fn show(&self) -> i32; }
        struct Wrapper<T> { value: T }
        impl Show for Wrapper<i32> { fn show(&self) -> i32 { 1 } }
        impl Show for Wrapper<i32> { fn show(&self) -> i32 { 2 } }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1002",
    );
}

#[test]
fn accepts_disjoint_repeated_parameter_impls() {
    assert_ok(
        r#"
        module demo;
        trait Marker {}
        struct Pair<T, U> { first: T, second: U }
        impl<T> Marker for Pair<T, T> {}
        impl Marker for Pair<i32, bool> {}
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn rejects_orphan_trait_impl() {
    let externals = externals_for(
        r#"
        module lib;
        pub trait Show { fn show(&self) -> i32; }
        pub struct Thing { pub value: i32 }
        "#,
    );
    let output = check_with_externals(
        r#"
        module app;
        import lib;
        impl Show for Thing { fn show(&self) -> i32 { self.value } }
        fn main() -> i32 { 0 }
        "#,
        externals,
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1032"),
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn allows_local_trait_for_imported_type() {
    let externals = externals_for(
        r#"
        module lib;
        pub struct Thing { pub value: i32 }
        "#,
    );
    let output = check_with_externals(
        r#"
        module app;
        import lib;
        trait Local { fn local(&self) -> i32; }
        impl Local for Thing { fn local(&self) -> i32 { self.value } }
        fn main() -> i32 { 0 }
        "#,
        externals,
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "SAQ1032"),
        "{:?}",
        output.diagnostics
    );
}

fn impl_record(
    trait_name: &str,
    self_ty: Ty,
    generics: &[&str],
    module: &str,
) -> crate::TraitImplRecord {
    crate::TraitImplRecord {
        trait_name: trait_name.to_string(),
        self_ty,
        generics: generics.iter().map(|name| name.to_string()).collect(),
        module: module.to_string(),
        is_effect: false,
    }
}

#[test]
fn externals_merge_allows_specialized_impl_records() {
    let mut left = crate::Externals::default();
    left.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::Param("T".to_string())]),
        &["T"],
        "left",
    ));
    let mut right = crate::Externals::default();
    right.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::I32]),
        &[],
        "right",
    ));
    assert!(left.merge(&right).is_ok());
}

#[test]
fn externals_merge_rejects_equivalent_impl_records() {
    let mut left = crate::Externals::default();
    left.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::Param("T".to_string())]),
        &["T"],
        "left",
    ));
    let mut right = crate::Externals::default();
    right.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::Param("U".to_string())]),
        &["U"],
        "right",
    ));
    assert!(left.merge(&right).is_err());
}

#[test]
fn externals_merge_accepts_disjoint_impl_records() {
    let mut left = crate::Externals::default();
    left.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::I32]),
        &[],
        "left",
    ));
    let mut right = crate::Externals::default();
    right.impl_records.push(impl_record(
        "Marker",
        Ty::Generic("Wrapper".to_string(), vec![Ty::Bool]),
        &[],
        "right",
    ));
    assert!(left.merge(&right).is_ok());
}

#[test]
fn checks_async_drop_impl() {
    assert_ok(
        r#"
        module demo;
        struct Resource { value: i32 }
        impl Drop for Resource {
            async fn drop(&mut self) {
                println_i32(self.value);
                await yield_now();
            }
        }
        fn main() -> i32 { 0 }
        "#,
    );
}

#[test]
fn accepts_process_scope_and_lifecycle_builtins() {
    assert_ok(
        r#"
        module demo;
        fn main() -> i32 !{Process} {
            let cancelled = process {
                let child = process_spawn("/bin/sleep", "5");
                let cancelled = process_cancel(child, 20);
                let running = process_is_running(child);
                let code = process_exit_code(child);
                let signal = process_termination_signal(child);
                let killed = process_kill(child);
                process_free(child);
                cancelled + killed + code + signal + (if running { 1 } else { 0 })
            };
            cancelled
        }
        "#,
    );
}

#[test]
fn rejects_process_builtins_without_the_process_effect() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            process_spawn("/bin/sleep", "1");
            0
        }
        "#,
        "SAQ1035",
    );
    assert_error(
        r#"
        module demo;
        fn spawn_one() -> u64 {
            process_spawn("/bin/sleep", "1")
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1035",
    );
}

#[test]
fn rejects_invalid_process_builtin_arguments() {
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            process_cancel(1)
        }
        "#,
        "SAQ1005",
    );
    assert_error(
        r#"
        module demo;
        fn main() -> i32 {
            process_spawn();
            0
        }
        "#,
        "SAQ1005",
    );
}

#[test]
fn rejects_non_send_spawn_arguments() {
    assert_error(
        r#"
        module demo;
        trait Marker { fn value(&self) -> i32; }
        struct Item { value: i32 }
        impl Marker for Item { fn value(&self) -> i32 { self.value } }
        async fn read(resource: &dyn Marker) -> i32 {
            resource.value()
        }
        async fn work() -> i32 {
            let item = Item { value: 1 };
            let dynamic: &dyn Marker = &item;
            let task = spawn(read(dynamic));
            await task
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1034",
    );
}

#[test]
fn accepts_send_spawn_arguments_and_scopes() {
    assert_ok(
        r#"
        module demo;
        struct Resource { value: i32 }
        async fn read(resource: Resource) -> i32 {
            let _ = resource.value;
            1
        }
        async fn work() -> i32 {
            let value = scope {
                let task = spawn(read(Resource { value: 1 }));
                40
            };
            value + 2
        }
        fn main() -> i32 { work() }
        "#,
    );
}

#[test]
fn rejects_missing_drop_method() {
    assert_error(
        r#"
        module demo;
        struct Resource { value: i32 }
        impl Drop for Resource {}
        fn main() -> i32 { 0 }
        "#,
        "SAQ1033",
    );
}

#[test]
fn rejects_drop_without_mutable_receiver() {
    assert_error(
        r#"
        module demo;
        struct Resource { value: i32 }
        impl Drop for Resource {
            async fn drop(&self) { }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1033",
    );
}

#[test]
fn rejects_drop_with_wrong_return_type() {
    assert_error(
        r#"
        module demo;
        struct Resource { value: i32 }
        impl Drop for Resource {
            async fn drop(&mut self) -> i32 { 1 }
        }
        fn main() -> i32 { 0 }
        "#,
        "SAQ1033",
    );
}

#[test]
fn lowers_for_over_iterator_trait() {
    let program = assert_ok(
        r#"
        module demo;

        enum Option<T> {
            None,
            Some(T),
        }

        trait Iterator {
            type Item;
            fn next(&mut self) -> Option<Self::Item>;
        }

        struct Countdown {
            value: i32,
        }

        impl Iterator for Countdown {
            type Item = i32;

            fn next(&mut self) -> Option<i32> {
                if self.value <= 0 {
                    return Option::None;
                }
                self.value = self.value - 1;
                Option::Some(self.value + 1)
            }
        }

        fn sum() -> i32 {
            var counter = Countdown { value: 3 };
            var total = 0;
            for value in counter {
                total = total + value;
            }
            total
        }
        "#,
    );
    assert_eq!(program.functions["sum"].body.ty, Ty::I32);
}

#[test]
fn lowers_await_over_user_future() {
    let program = assert_ok(
        r#"
        module demo;

        enum Poll<T> {
            Ready(T),
            Pending,
        }

        struct Waker {
            ptr: u64,
        }

        struct Context {
            waker: Waker,
        }

        fn context_current() -> Context {
            Context { waker: Waker { ptr: 0 } }
        }

        trait Future {
            type Output;
            fn poll(&mut self, cx: &mut Context) -> Poll<Self::Output>;
        }

        struct Pin<T> {
            value: T,
        }

        fn pin_future<T: Future>(value: T) -> Pin<T> {
            Pin { value }
        }

        struct Delayed {
            value: i32,
            polls: i32,
        }

        impl Future for Delayed {
            type Output = i32;

            fn poll(&mut self, _cx: &mut Context) -> Poll<i32> {
                self.polls = self.polls + 1;
                if self.polls < 3 {
                    return Poll::Pending;
                }
                Poll::Ready(self.value)
            }
        }

        async fn main() -> i32 {
            let delayed = Delayed { value: 42, polls: 0 };
            delayed.await
        }
        "#,
    );
    assert_eq!(program.functions["main"].ret, Ty::I32);
}

#[test]
fn infers_async_block_return_values() {
    let program = assert_ok(
        r#"
        module demo;

        async fn main() -> i32 {
            let task = spawn(async {
                if 1 == 1 {
                    return 40;
                }
                2
            });
            0
        }
        "#,
    );
    let block = program
        .functions
        .values()
        .find(|function| function.name.starts_with("__saq_async_block_"))
        .expect("synthetic async block");
    assert_eq!(block.ret, Ty::I32);
}

#[test]
fn rejects_async_block_fallthrough_without_value() {
    assert_error(
        r#"
        module demo;

        async fn main() -> i32 {
            let task = spawn(async {
                if 1 == 1 {
                    return 40;
                }
            });
            0
        }
        "#,
        "SAQ1004",
    );
}

#[test]
fn allows_reinitializing_moved_local() {
    assert_ok(
        r#"
        module demo;

        fn main() -> i32 {
            var value = "hello";
            let moved = value;
            value = moved;
            if value == "hello" { 0 } else { 1 }
        }
        "#,
    );
}

#[test]
fn rejects_using_moved_local_without_reinitializing() {
    assert_error(
        r#"
        module demo;

        fn main() -> i32 {
            let value = "hello";
            let moved = value;
            let again = value;
            0
        }
        "#,
        "SAQ1013",
    );
}

#[test]
fn supports_static_method_calls() {
    let program = assert_ok(
        r#"
        module demo;

        struct Counter {
            value: i32,
        }

        impl Counter {
            fn new(value: i32) -> Counter {
                Counter { value }
            }

            fn get(&self) -> i32 {
                self.value
            }
        }

        fn main() -> i32 {
            let counter = Counter::new(42);
            counter.get()
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn lowers_for_over_async_iterator() {
    let program = assert_ok(
        r#"
        module demo;

        enum AsyncNext<T> {
            Item(T),
            Done,
        }

        enum PollNext<T> {
            Item(T),
            Pending,
            Done,
        }

        struct Context {
            value: i32,
        }

        trait AsyncIterator {
            type Item;
            async fn next(&mut self) -> AsyncNext<Self::Item>;
            fn poll_next(&mut self, cx: &mut Context) -> PollNext<Self::Item>;
        }

        struct Counter {
            current: i32,
            limit: i32,
        }

        impl AsyncIterator for Counter {
            type Item = i32;

            async fn next(&mut self) -> AsyncNext<i32> {
                if self.current >= self.limit {
                    return AsyncNext::Done;
                }
                self.current = self.current + 1;
                AsyncNext::Item(self.current)
            }

            fn poll_next(&mut self, _cx: &mut Context) -> PollNext<i32> {
                PollNext::Done
            }

        }

        async fn main() -> i32 {
            var total = 0;
            var counter = Counter { current: 0, limit: 3 };
            for value in counter {
                total = total + value;
            }
            total
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_async_iterator_for_in_sync_fn() {
    assert_error(
        r#"
        module demo;

        enum AsyncNext<T> {
            Item(T),
            Done,
        }

        enum PollNext<T> {
            Item(T),
            Pending,
            Done,
        }

        struct Context {
            value: i32,
        }

        trait AsyncIterator {
            type Item;
            async fn next(&mut self) -> AsyncNext<Self::Item>;
            fn poll_next(&mut self, cx: &mut Context) -> PollNext<Self::Item>;
        }

        struct Counter {
            value: i32,
        }

        impl AsyncIterator for Counter {
            type Item = i32;

            async fn next(&mut self) -> AsyncNext<i32> {
                AsyncNext::Done
            }

            fn poll_next(&mut self, _cx: &mut Context) -> PollNext<i32> {
                PollNext::Done
            }

        }

        fn main() -> i32 {
            var counter = Counter { value: 0 };
            for value in counter {
            }
            0
        }
        "#,
        "SAQ1016",
    );
}

#[test]
fn lowers_block_on_over_user_future() {
    let program = assert_ok(
        r#"
        module demo;

        enum Poll<T> {
            Ready(T),
            Pending,
        }

        struct Waker { ptr: u64 }
        struct Context { waker: Waker }

        fn context_current() -> Context {
            Context { waker: Waker { ptr: 0 } }
        }

        trait Future {
            type Output;
            fn poll(&mut self, cx: &mut Context) -> Poll<Self::Output>;
        }

        struct Pin<T> { value: T }

        fn pin_future<T: Future>(value: T) -> Pin<T> {
            Pin { value }
        }

        struct Delayed {
            value: i32,
            polls: i32,
        }

        impl Future for Delayed {
            type Output = i32;

            fn poll(&mut self, _cx: &mut Context) -> Poll<i32> {
                self.polls = self.polls + 1;
                if self.polls < 2 {
                    return Poll::Pending;
                }
                Poll::Ready(self.value)
            }
        }

        fn main() -> i32 {
            block_on(Delayed { value: 42, polls: 0 })
        }
        "#,
    );
    assert_eq!(program.functions["main"].body.ty, Ty::I32);
}

#[test]
fn rejects_block_on_inside_async_fn() {
    assert_error(
        r#"
        module demo;

        async fn work() -> i32 {
            42
        }

        async fn main() -> i32 {
            block_on(spawn(work()))
        }
        "#,
        "SAQ1033",
    );
}
