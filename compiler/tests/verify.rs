//! Проверщик IR.
//!
//! Правильный IR — программы `tests/ir/` и пример из `spec/ir-core.md` — принимается, и всё
//! принятое интерпретатор исполняет без «неверного IR». Неверный IR отвергается: и тот, где
//! ошибку находит интерпретатор при исполнении (`invalid.ir`), и тот, где её видно только при
//! проверке (`rejected.ir`), и неверные объявления. Наконец, правильный IR портится по одной
//! отметке или инструкции так, что он гарантированно становится неверным, и проверщик
//! отвергает каждую такую порчу.

use nulixc::interp::{self, Limits, Stop, Value};
use nulixc::ir::*;
use nulixc::ir_text::{self, parse};
use nulixc::verify::verify;
use std::collections::HashMap;

const FLOW: &str = include_str!("ir/flow.ir");
const DATA: &str = include_str!("ir/data.ir");
const ORDER: &str = include_str!("ir/order.ir");
const RUNNER: &str = include_str!("ir/runner.ir");
const REFS: &str = include_str!("ir/refs.ir");
const BORROWS: &str = include_str!("ir/borrows.ir");
const INVALID: &str = include_str!("ir/invalid.ir");
const REJECTED: &str = include_str!("ir/rejected.ir");

// ───────── помощники ─────────

fn module(text: &str) -> Module {
    match parse(text) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}\n{}", e.line, e.message, text),
    }
}

/// Первый пример IR из `spec/ir-core.md` — функция gcd.
fn gcd_example() -> Module {
    let path = format!("{}/../spec/ir-core.md", env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(&path).expect("не найден spec/ir-core.md");
    let start = doc.find("```ir\n").expect("в документе нет примера IR") + "```ir\n".len();
    let end = start + doc[start..].find("```").expect("пример не закрыт");
    module(&doc[start..end])
}

/// Правильный IR.
fn corpus() -> Vec<(&'static str, Module)> {
    vec![
        ("flow.ir", module(FLOW)),
        ("data.ir", module(DATA)),
        ("order.ir", module(ORDER)),
        ("runner.ir", module(RUNNER)),
        ("refs.ir", module(REFS)),
        ("borrows.ir", module(BORROWS)),
        ("gcd из spec/ir-core.md", gcd_example()),
    ]
}

/// Модуль из всех объявлений текста, кроме функций-случаев; из случаев остаётся `keep`.
fn only(m: &Module, cases: &[&str], keep: Option<&str>) -> Module {
    let decls = m
        .decls
        .iter()
        .filter(|d| match d {
            Decl::Func(f) => !cases.contains(&f.name.as_str()) || keep == Some(f.name.as_str()),
            _ => true,
        })
        .cloned()
        .collect();
    Module {
        version: m.version,
        decls,
    }
}

/// Каждый случай отвергается в своей функции и с ожидаемым сообщением; без случаев модуль
/// принимается — значит, помощники правильны и случай отвергнут за свою ошибку.
#[track_caller]
fn each_case_rejected(text: &str, cases: &[(&str, &str)]) {
    let full = module(text);
    let names: Vec<&str> = cases.iter().map(|c| c.0).collect();
    assert_eq!(verify(&only(&full, &names, None)), Ok(()), "помощники");
    for (case, fragment) in cases {
        let m = only(&full, &names, Some(case));
        assert!(
            m.decls.len() > only(&full, &names, None).decls.len(),
            "нет функции {}",
            case
        );
        match verify(&m) {
            Err(e)
                if e.at.starts_with(&format!("функция {}", case))
                    && e.message.contains(fragment) => {}
            other => panic!(
                "{}: ожидался отказ «{}», а вышло {:?}",
                case, fragment, other
            ),
        }
    }
}

// ───────── правильный IR ─────────

#[test]
fn the_correct_corpus_is_accepted() {
    for (name, m) in corpus() {
        assert_eq!(verify(&m), Ok(()), "{}", name);
    }
}

/// Пробные значения скалярного типа; `None` — тип не скалярный.
fn samples(t: &Type) -> Option<Vec<Value>> {
    Some(match t {
        Type::Scalar(s) => match s.int_range() {
            Some((lo, hi)) => {
                let mut ns = vec![0, 1, 7, -3, lo, hi];
                ns.retain(|n| lo <= *n && *n <= hi);
                ns.dedup();
                ns.into_iter().map(|n| Value::Int(*s, n)).collect()
            }
            None => match s {
                Scalar::F32 => vec![Value::F32(0.0), Value::F32(1.5), Value::F32(-2.0)],
                Scalar::F64 => vec![Value::F64(0.0), Value::F64(1.5), Value::F64(-2.0)],
                Scalar::Bool => vec![Value::Bool(false), Value::Bool(true)],
                _ => vec![Value::Char('a'), Value::Char('я')],
            },
        },
        Type::Unit => vec![Value::Unit],
        _ => return None,
    })
}

/// Все наборы аргументов: по одному значению из каждого множества.
fn product(sets: &[Vec<Value>]) -> Vec<Vec<Value>> {
    let mut out = vec![Vec::new()];
    for set in sets {
        let mut next = Vec::new();
        for prefix in &out {
            for v in set {
                let mut args: Vec<Value> = prefix.clone();
                args.push(v.clone());
                next.push(args);
            }
        }
        out = next;
    }
    out
}

/// Принятое проверщиком интерпретатор исполняет без «неверного IR»: тесты модулей
/// запускаются, функции со скалярными параметрами вызываются на пробных значениях. Аварии и
/// исчерпание бюджета — законные исходы.
#[test]
fn the_interpreter_runs_what_the_verifier_accepts() {
    let limits = Limits {
        steps: 20_000,
        depth: 100,
    };
    let mut calls = 0;
    for (name, m) in corpus() {
        assert_eq!(verify(&m), Ok(()), "{}", name);
        for r in interp::run_tests(&m, limits).expect("модуль исполняется") {
            assert!(
                !matches!(r.stop, Some(Stop::InvalidIr(_))),
                "{}: тест «{}»: {:?}",
                name,
                r.name,
                r.stop
            );
        }
        for d in &m.decls {
            // ссылку-результат из интерпретатора вернуть некуда: такие функции вызывает IR
            let f = match d {
                Decl::Func(f)
                    if f.params.iter().all(|p| p.mode != Mode::Mut)
                        && !matches!(f.result, Type::Ref { .. }) =>
                {
                    f
                }
                _ => continue,
            };
            let sets: Option<Vec<Vec<Value>>> = f.params.iter().map(|p| samples(&p.ty)).collect();
            for args in product(&sets.unwrap_or_default()) {
                if args.len() != f.params.len() {
                    continue;
                }
                calls += 1;
                let r = interp::call(&m, &f.name, args.clone(), limits);
                assert!(
                    !matches!(r, Err(Stop::InvalidIr(_))),
                    "{}: {}({:?}): {:?}",
                    name,
                    f.name,
                    args,
                    r
                );
            }
        }
    }
    assert!(calls > 100, "вызовов всего {}", calls);
}

// ───────── неверный IR ─────────

/// `invalid.ir`: ошибку находит и интерпретатор при исполнении (тест `interp.rs`), но
/// проверщик отвергает IR раньше — целиком, не исполняя.
const INVALID_CASES: &[(&str, &str)] = &[
    ("read_empty", "copy x: значения нет"),
    ("copy_owned", "copy t: тип Token не простой"),
    // найдено прогоном ослаблений из внешней оценки проверщика 21 ноября 2026
    ("copy_tuple_owned", "copy t: тип (i64, Token) не простой"),
    ("overwrite", "в t ещё есть непростое значение: сначала drop"),
    ("leak", "значение в t не отдано и не уничтожено"),
    ("half_leak", "значение в p.1 не отдано и не уничтожено"),
    // находка независимого ревью шага 3, 7 декабря 2026
    (
        "forget_simple_part",
        "в p целое непростое значение, а записанное состояние называет только его части",
    ),
    ("no_return", "конец тела достижим, а результат i64"),
    ("bare_return", "return без значения, а результат i64"),
    ("no_case", "switch x неполон"),
    ("bad_label", "нет цикла Nowhere"),
    ("big_const", "константа 300 не помещается в u8"),
    ("f32_inexact", "не точное значение f32"),
    (
        "borrow_value",
        "borrow x: заимствование даёт ref, а тип — i64",
    ),
    ("unknown", "нет функции nobody"),
    ("arity", "функция takes_mut берёт аргументов: 1; дано: 0"),
    ("wrong_mode", "аргумент не подходит к режиму параметра x"),
    ("drop_param", "drop t: параметр t функции не принадлежит"),
    ("move_param", "move t: параметр t функции не принадлежит"),
    ("write_param", "запись в x: x — параметр для чтения"),
    ("wrong_variant", "s.Rect.w: вариант в s здесь неизвестен"),
    ("discard", "результат вызова unit_result не используется"),
    ("redeclare", "x уже объявлена с типом i64, а здесь bool"),
    ("lie", "return без значения, а результат Never"),
    ("left_to_right_bad", "x пересекается с x"),
    ("read_mut", "borrow mut x: x — параметр для чтения"),
    ("stale_after_call", "d.Left.0: вариант в d здесь неизвестен"),
    ("stale_in_loop", "d.Left.0: вариант в d здесь неизвестен"),
    (
        "stale_index",
        "a[i].Left.0: вариант в a[i] здесь неизвестен",
    ),
    (
        "stale_element",
        "a[i].Left.0: вариант в a[i] здесь неизвестен",
    ),
    ("stale_target", "d.Left.0: вариант в d здесь неизвестен"),
    ("lent_index", "номер элемента в a[i] берётся из i"),
    (
        "stale_after_branch",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_after_inner_switch",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_in_outer_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_after_define",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    ("index_empty", "в номере элемента i нет значения"),
    ("borrow_after_lend", "p.a пересекается с p"),
    ("borrow_empty", "borrow t: значения нет"),
    ("lend_empty", "borrow mut x: значения нет"),
    ("move_while_lent", "p пересекается с p.a"),
    ("drop_twice", "drop t: значения нет"),
    ("if_empty", "в условии c нет значения"),
    ("return_leak", "значение в t не отдано и не уничтожено"),
    ("write_empty_array", "запись в xs[0]: массива нет"),
    (
        "write_into_empty",
        "запись в p.a: нет значения, частью которого оно было бы",
    ),
    (
        "move_mut_part",
        "move p.a: параметр p функции не принадлежит",
    ),
    ("switch_empty", "в switch d нет значения"),
    ("if_not_bool", "значение типа i64 там, где ждут bool"),
    ("return_wrong_type", "константа не подходит к типу i64"),
    ("call_result_type", "значение типа i64 там, где ждут bool"),
    ("make_wrong_type", "значение типа Token там, где ждут Pair"),
    ("make_missing_field", "make Pair: указаны не все поля"),
    ("array_length", "массив не подходит к типу Array[i64, 3]"),
    ("conv_operand_type", "значение типа i64 там, где ждут i32"),
    (
        "stale_lent_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    ("move_twice", "move t: значения нет"),
    (
        "redeclare_owned",
        "в t ещё есть непростое значение: сначала drop",
    ),
    (
        "stale_lent_in_define",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_redefined_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_lent_in_assign",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    ("stale_if_in_loop", "d.Left.0: вариант в d здесь неизвестен"),
    (
        "stale_case_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_else_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_after_whole_write",
        "a[0].Left.0: вариант в a[0] здесь неизвестен",
    ),
    ("local_empties", "copy x: значения нет"),
    ("local_unknown_type", "нет типа Q"),
    ("conv_result_type", "значение типа i64 там, где ждут i32"),
    (
        "borrow_wrong_type",
        "значение типа Other там, где ждут Token",
    ),
    ("lend_wrong_type", "значение типа Other там, где ждут Token"),
    (
        "make_duplicate_field",
        "make Pair: поля указаны не так, как объявлены",
    ),
    (
        "make_named_payload",
        "make Opt.Yes: значения не подходят к объявлению варианта",
    ),
    ("shift_count_bool", "величина сдвига — целое"),
    ("swap_empty", "swap t, u: в t нет значения целиком"),
    ("swap_partial", "swap p, q: в p нет значения целиком"),
    ("swap_read_param", "swap t, u: t — параметр для чтения"),
    ("swap_types", "swap t, o: типы Token и Other разные"),
    ("stale_after_swap", "d.Left.0: вариант в d здесь неизвестен"),
    (
        "stale_swap_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_after_swap_second",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
    (
        "stale_swap_second_in_loop",
        "d.Left.0: вариант в d здесь неизвестен",
    ),
];

#[test]
fn ir_the_interpreter_finds_invalid_is_rejected() {
    each_case_rejected(INVALID, INVALID_CASES);
}

/// `rejected.ir`: ошибку видно при проверке; интерпретатор многое из этого исполняет.
const REJECTED_CASES: &[(&str, &str)] = &[
    ("dead_after_return", "инструкция недостижима"),
    ("dead_after_never", "инструкция недостижима"),
    ("dead_after_loop", "инструкция недостижима"),
    ("never_as_value", "вызывают только инструкцией call"),
    (
        "if_without_after",
        "ветки if доходят до конца, а состояние после не записано",
    ),
    (
        "if_with_extra_after",
        "после if записано состояние, а ни одна ветка до конца не доходит",
    ),
    (
        "loop_without_after",
        "у цикла L не записано состояние после",
    ),
    (
        "loop_with_extra_after",
        "после цикла L записано состояние, а выхода из него нет",
    ),
    (
        "after_names_moved",
        "в конце ветки then: записанное состояние называет t, а значения там нет",
    ),
    (
        "after_forgets_owned",
        "в конце ветки else: в t непростое значение",
    ),
    (
        "after_names_partial",
        "записанное состояние называет p целиком, а часть значения перемещена",
    ),
    ("after_names_param", "параметры чтения и mut не называются"),
    ("after_twice", "места i и i повторяются или пересекаются"),
    (
        "after_overlaps",
        "места p и p.a повторяются или пересекаются",
    ),
    ("after_all_parts", "названы все части p"),
    (
        "after_names_payload",
        "o.Yes.0: называются переменные, поля записей и элементы кортежей",
    ),
    (
        "after_names_element",
        "xs[0]: называются переменные, поля записей и элементы кортежей",
    ),
    ("after_names_unknown", "нет переменной nobody"),
    (
        "loop_entry_mismatch",
        "на входе в цикл L: записанное состояние называет t",
    ),
    (
        "continue_mismatch",
        "при переходе к следующему проходу цикла L: в t непростое значение",
    ),
    (
        "loop_end_mismatch",
        "в конце тела цикла L — перед следующим проходом: в t непростое значение",
    ),
    (
        "break_mismatch",
        "на выходе из цикла L: записанное состояние называет t",
    ),
    (
        "payload_left_in_branch",
        "в конце ветки case Both: в x.Both.b непростое значение",
    ),
    ("else_unreachable", "else в switch o недостижим"),
    ("bool_else_unreachable", "else в switch b недостижим"),
    ("case_twice", "case 1 повторён"),
    ("switch_on_float", "switch по x типа f64 нельзя"),
    ("wrong_label", "метка case не подходит к switch n"),
    (
        "label_out_of_range",
        "case 300: значение не помещается в u8",
    ),
    ("same_label_nested", "цикл L вложен в цикл с той же меткой"),
    ("read_part_then_lend_whole", "p пересекается с p.a"),
    ("lend_same_twice", "p.a пересекается с p.a"),
    ("lend_unknown_elements", "xs[i] пересекается с xs[0]"),
    ("lend_same_element", "xs[1] пересекается с xs[1]"),
    (
        "move_element",
        "move xs[0]: элемент массива отдельно не забирают",
    ),
    (
        "drop_element",
        "drop xs[0]: элемент массива отдельно не уничтожают",
    ),
    (
        "replace_element",
        "непростое значение в элементе массива не заменить",
    ),
    (
        "replace_mut_part",
        "в p.a ещё есть непростое значение: сначала drop",
    ),
    ("index_not_i64", "номер элемента k — не переменная i64"),
    (
        "payload_after_rewrite",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "payload_after_switch",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    ("payload_in_other_case", "o.Yes.0.id: в o вариант No"),
    ("op_missing", "у типа u8 нет операции neg"),
    ("bool_ordered", "у типа bool нет операции lt"),
    ("char_arithmetic", "у типа char нет операции add"),
    ("operand_type", "значение типа f64 там, где ждут i64"),
    ("result_type", "значение типа i64 там, где ждут bool"),
    ("shift_by_float", "величина сдвига типа f64 — не целое"),
    ("conv_bool", "преобразования conv.bool.i64 нет"),
    ("conv_char_float", "преобразования conv.char.f64 нет"),
    ("const_kind", "константа не подходит к типу bool"),
    (
        "redeclare_param",
        "x — параметр, объявить его заново нельзя",
    ),
    ("tuple_shape", "кортеж не подходит к типу (i64, bool)"),
    (
        "swap_unknown_variant",
        "o.Yes.0: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_two",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_rewritten",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_block",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_write",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_else",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
    (
        "after_switch_back_edge",
        "o.Yes.0.id: вариант в o здесь неизвестен",
    ),
];

#[test]
fn ir_wrong_only_for_the_verifier_is_rejected() {
    each_case_rejected(REJECTED, REJECTED_CASES);
}

#[test]
fn declarations_are_checked() {
    let cases = [
        (
            "struct A { a: A }",
            "тип A содержит сам себя без косвенности",
        ),
        (
            "struct A { b: B }\n\nstruct B { a: A }",
            "содержит сам себя без косвенности",
        ),
        (
            "enum List { Nil, Cons(head: i64, tail: List) }",
            "тип List содержит сам себя",
        ),
        ("struct G { cells: Array[G, 2] }", "тип G содержит сам себя"),
        ("struct P { q: (i64, P) }", "тип P содержит сам себя"),
        (
            "struct T { id: i64 }\n\ncopy struct C { t: T }",
            "простая запись с непростым полем t",
        ),
        (
            "struct T { id: i64 }\n\ncopy enum E { A(T) }",
            "простое перечисление с непростым значением в варианте A",
        ),
        ("struct P { x: i64, x: i64 }", "поле x повторено"),
        ("enum E { A, A }", "вариант A повторён"),
        ("enum E { A(x: i64, x: i64) }", "поле x повторено"),
        ("struct P { q: Q }", "поле q: нет типа Q"),
        ("enum E { A(Q) }", "вариант A: нет типа Q"),
        ("func f(a: i64, a: i64) { }", "параметр a повторён"),
        ("func f(a: Q) { }", "параметр a: нет типа Q"),
        (
            "func f() -> Q {\n  crash \"нет\"\n}",
            "результат: нет типа Q",
        ),
        (
            "func f() uses (fs) { }",
            "функция f: служба fs в требованиях — шаг 4 (spec/core-interfaces.md)",
        ),
        ("struct A { }\n\nenum A { }", "тип A объявлен дважды"),
        // повтор имени записи; найдено внешней оценкой проверщика 20 ноября 2026
        ("struct A { }\n\nstruct A { }", "тип A объявлен дважды"),
        ("func f() { }\n\nfunc f() { }", "функция f объявлена дважды"),
    ];
    for (text, fragment) in cases {
        let m = module(&format!("ir 1\n\n{}\n", text));
        match verify(&m) {
            Err(e) if e.message.contains(fragment) => {}
            other => panic!(
                "{}\nожидался отказ «{}», а вышло {:?}",
                text, fragment, other
            ),
        }
    }
    // без косвенности, но и без круга: ромб и вложенные кортежи и массивы
    let ok = "ir 1\n\nstruct D { x: i64 }\n\nstruct B { d: D }\n\nstruct C { d: (D, Array[D, 2]) }\n\nstruct A { b: B, c: C }\n";
    assert_eq!(verify(&module(ok)), Ok(()));
    // чего текстом не записать: другая версия, кортеж из одного элемента, пустой список полей
    let mut m = module("ir 1\n\nenum E { A(x: i64) }\n\nfunc f(t: (i64, i64)) { }\n");
    let mut other = m.clone();
    other.version = 2;
    assert!(
        matches!(verify(&other), Err(e) if e.message.contains("версия IR 2 не поддерживается"))
    );
    let mut other = m.clone();
    if let Decl::Func(f) = &mut other.decls[1] {
        f.params[0].ty = Type::Tuple(vec![Type::Scalar(Scalar::I64)]);
    }
    assert!(
        matches!(verify(&other), Err(e) if e.message.contains("в кортеже меньше двух элементов"))
    );
    if let Decl::Enum(e) = &mut m.decls[0] {
        e.variants[0].payload = Payload::Fields(Vec::new());
    }
    assert!(matches!(verify(&m), Err(e) if e.message.contains("у варианта A пустой список полей")));
}

/// Чего текстом не записать: читатель IR такого не пропустит, но модуль можно собрать и
/// программно, например переводом. Найдено независимым ревью 20 ноября 2026.
#[test]
fn what_text_cannot_express_is_checked() {
    let mut m = module("ir 1\n\nfunc f() -> i64 {\n  x: i64 = const 1\n  r: i64 = neg.i64(copy x)\n  return copy r\n}\n");
    if let Decl::Func(f) = &mut m.decls[0] {
        if let Stmt::Define {
            value: Rhs::Op { args, .. },
            ..
        } = &mut f.body.stmts[1]
        {
            args.push(args[0].clone());
        }
    }
    assert!(
        matches!(verify(&m), Err(e) if e.message.contains("операция neg берёт операндов: 1; дано: 2"))
    );
    let mut m =
        module("ir 1\n\nstruct P { a: i64 }\n\nfunc f() {\n  p: P = make P(a: const 1)\n}\n");
    if let Decl::Func(f) = &mut m.decls[1] {
        if let Stmt::Define {
            value: Rhs::Make { args, .. },
            ..
        } = &mut f.body.stmts[0]
        {
            *args = None;
        }
    }
    assert!(matches!(verify(&m), Err(e) if e.message.contains("make P: поля записи — в скобках")));
    // Дробная константа — только конечная: бесконечность и NaN читатель не пропустит, но модуль
    // можно собрать программно. Найдено внешней оценкой проверщика 20 ноября 2026.
    for (ty, bits) in [
        ("f64", f64::NAN.to_bits()),
        ("f64", f64::INFINITY.to_bits()),
        ("f64", f64::NEG_INFINITY.to_bits()),
        ("f32", f64::INFINITY.to_bits()),
    ] {
        let mut m = module(&format!(
            "ir 1\n\nfunc f() -> {ty} {{\n  x: {ty} = const 1.5\n  return copy x\n}}\n"
        ));
        if let Decl::Func(f) = &mut m.decls[0] {
            if let Stmt::Define {
                value: Rhs::Use(Operand::Const(Const::Float(b))),
                ..
            } = &mut f.body.stmts[0]
            {
                *b = bits;
            }
        }
        assert!(
            matches!(verify(&m), Err(e) if e.message.contains("дробная константа должна быть конечной")),
            "{} {:x}",
            ty,
            bits
        );
    }
}

/// Каждое имя записывается текстом IR. Проверяются имена объявлений — остальные имена ведут к
/// объявленным. Найдено независимым ревью 20 ноября 2026: программный модуль с пустым именем
/// проходил проверку, а его текст не читался обратно.
#[test]
fn names_must_have_a_text_form() {
    const BASE: &str = "ir 1\n\nstruct P { x: i64 }\n\nenum E { A, B(y: i64) }\n\nfunc f(p: i64) -> i64 {\n  local t: i64\n  v: i64 = const 1\n  loop L [held: v] {\n    break L\n  } [held: v]\n  return copy v\n}\n";
    fn func(m: &mut Module) -> &mut Func {
        match &mut m.decls[2] {
            Decl::Func(f) => f,
            _ => panic!("третье объявление — функция"),
        }
    }
    type Spoil = fn(&mut Module);
    let cases: [(&str, Spoil); 11] = [
        ("запись \"\"", |m| {
            if let Decl::Struct(s) = &mut m.decls[0] {
                s.name = String::new();
            }
        }),
        ("поле \"a`b\"", |m| {
            if let Decl::Struct(s) = &mut m.decls[0] {
                s.fields[0].name = "a`b".to_string();
            }
        }),
        ("перечисление \"E\\u{7}\"", |m| {
            if let Decl::Enum(e) = &mut m.decls[1] {
                e.name = "E\u{7}".to_string();
            }
        }),
        ("вариант \"\"", |m| {
            if let Decl::Enum(e) = &mut m.decls[1] {
                e.variants[0].name = String::new();
            }
        }),
        ("поле \"x\\n\"", |m| {
            if let Decl::Enum(e) = &mut m.decls[1] {
                if let Payload::Fields(fs) = &mut e.variants[1].payload {
                    fs[0].name = "x\n".to_string();
                }
            }
        }),
        ("функция \"a..b\"", |m| {
            func(m).name = "a..b".to_string()
        }),
        ("функция \"a`b\"", |m| {
            func(m).name = "a`b".to_string()
        }),
        ("параметр \"\"", |m| {
            func(m).params[0].name = String::new()
        }),
        ("переменная \"t\\t\"", |m| {
            if let Stmt::Local { name, .. } = &mut func(m).body.stmts[0] {
                *name = "t\t".to_string();
            }
        }),
        ("переменная \"\"", |m| {
            if let Stmt::Define { name, .. } = &mut func(m).body.stmts[1] {
                *name = String::new();
            }
        }),
        ("метка цикла \"\"", |m| {
            if let Stmt::Loop { label, .. } = &mut func(m).body.stmts[2] {
                *label = String::new();
            }
        }),
    ];
    let base = module(BASE);
    assert_eq!(verify(&base), Ok(()));
    for (what, spoil) in cases {
        let mut m = base.clone();
        spoil(&mut m);
        assert_ne!(m, base, "{}: порча не применилась", what);
        let expected = format!("{}: имя нельзя записать текстом IR", what);
        match verify(&m) {
            Err(e) if e.message.contains(&expected) => {}
            other => panic!("ожидался отказ «{}», а вышло {:?}", expected, other),
        }
        // и правда: текст такого модуля обратно не читается или читается другим модулем
        assert_ne!(parse(&ir_text::print(&m)).ok(), Some(m), "{}", what);
    }
    // необычные, но записываемые имена принимаются, и текст читается обратно тем же модулем
    let mut m = base.clone();
    if let Decl::Struct(s) = &mut m.decls[0] {
        s.name = "a.b".to_string();
    }
    func(&mut m).name = "Point.norm".to_string();
    if let Stmt::Local { name, .. } = &mut func(&mut m).body.stmts[0] {
        *name = "два слова".to_string();
    }
    func(&mut m).params[0].name = "copy".to_string();
    assert_eq!(verify(&m), Ok(()));
    assert_eq!(parse(&ir_text::print(&m)), Ok(m));
}

// ───────── шаг 4 ─────────

/// Шаг 4 (`spec/core-interfaces.md`): пока проверки и исполнения записей шага нет, проверщик
/// и интерпретатор отвергают модуль с любой из них — понятным сообщением, а не молча и не
/// ошибкой о чём-то другом. Проверка придёт в части 3 шага, исполнение — в части 2.
#[test]
fn step4_records_are_rejected_until_their_parts() {
    let cases: &[(&str, &str)] = &[
        ("interface I { }", "интерфейс I"),
        (
            "enum std.Order { Less }",
            "перечисление std.Order: имя прелюдии",
        ),
        ("struct std.P[T] { a: T }", "запись std.P: имя прелюдии"),
        (
            "struct P { o: std.Order }",
            "запись P: тип прелюдии std.Order",
        ),
        (
            "test \"t\" {\n  local w: std.Order\n}",
            "тест «t»: тип прелюдии std.Order",
        ),
        (
            "func f() {\n  local w: i64\n  w = make std.Order.Less\n}",
            "функция f: make типа прелюдии std.Order",
        ),
        ("struct P { }\n\nimpl P { }", "реализация impl"),
        ("struct P[T] { a: T }", "запись P: параметры обобщения"),
        ("enum E[T] { A(T) }", "перечисление E: параметры обобщения"),
        (
            "struct Q { a: P[i64] }",
            "запись Q: аргументы обобщения у типа",
        ),
        ("enum E { A(Self) }", "перечисление E: Self"),
        ("func f[T](a: T) { }", "функция f: параметры обобщения"),
        ("func f() without (fs) { }", "функция f: запреты without"),
        (
            "func f() uses (crash) { }",
            "функция f: crash в требованиях",
        ),
        (
            "func f() uses (suspend, fs) { }",
            "функция f: служба fs в требованиях",
        ),
        (
            "func f() uses ((i64 as std.Eq).eq) { }",
            "функция f: требования метода интерфейса",
        ),
        ("func f(a: Self) { }", "функция f: Self"),
        (
            "struct P { }\n\nfunc f() -> P[i64] {\n  crash \"нет\"\n}",
            "функция f: аргументы обобщения у типа",
        ),
        (
            "struct P { }\n\nfunc f() {\n  local x: P[i64]\n}",
            "функция f: аргументы обобщения у типа",
        ),
        (
            "func g() { }\n\nfunc f() {\n  call g[i64]()\n}",
            "функция f: аргументы обобщения у вызова",
        ),
        (
            "func g() -> i64 {\n  return const 1\n}\n\nfunc f() {\n  x: i64 = call g[i64]()\n}",
            "функция f: аргументы обобщения у вызова",
        ),
        (
            "func f() {\n  call (i64).m()\n}",
            "функция f: вызов собственного метода",
        ),
        (
            "func f() {\n  x: bool = call (i64 as std.Eq).eq(const 1, const 2)\n}",
            "функция f: вызов метода интерфейса",
        ),
        (
            "struct P { }\n\nfunc f() {\n  x: P = make P[i64]()\n  drop x\n}",
            "функция f: аргументы обобщения у make",
        ),
        (
            "func f(c: bool) {\n  if c {\n    local x: Self\n  } else { } [held:]\n}",
            "функция f: Self",
        ),
        ("test \"t\" {\n  local x: Self\n}", "тест «t»: Self"),
    ];
    let mut modules: Vec<(String, Module)> = cases
        .iter()
        .map(|(text, what)| (what.to_string(), module(&format!("ir 1\n\n{}\n", text))))
        .collect();
    // переменная требований и параметр типа без параметров обобщения в тексте не читаются —
    // только в построенном модуле
    let mut f = Func {
        name: "f".to_string(),
        generics: Vec::new(),
        params: Vec::new(),
        result: Type::Unit,
        uses: vec![Req::Var("E".to_string())],
        without: Vec::new(),
        body: Block::default(),
    };
    modules.push((
        "функция f: переменная требований".to_string(),
        Module {
            version: VERSION,
            decls: vec![Decl::Func(f.clone())],
        },
    ));
    f.uses.clear();
    f.result = Type::Param("T".to_string());
    modules.push((
        "функция f: параметр типа".to_string(),
        Module {
            version: VERSION,
            decls: vec![Decl::Func(f)],
        },
    ));
    modules.push(("интерфейс std.Copy".to_string(), module(PRELUDE)));
    // `std.x` у функции — составное имя шага 2 (метод `x` типа `std`), а не имя прелюдии
    let step2 = module(
        "ir 1\n\nstruct `std` { }\n\nfunc `std`.x(s: `std`) { }\n\ntest \"t\" {\n  s: `std` = make `std`()\n  call `std`.x(borrow s)\n  drop s\n}\n",
    );
    assert_eq!(step4_feature(&step2), None);
    assert_eq!(verify(&step2), Ok(()));
    match interp::run_tests(&step2, Limits::default()) {
        Ok(results) => assert!(results.iter().all(|r| r.stop.is_none()), "{:?}", results),
        other => panic!("ожидалось исполнение, а вышло {:?}", other),
    }
    for (what, m) in modules {
        match verify(&m) {
            Err(e)
                if e.at == "модуль"
                    && e.message
                        == format!(
                            "{} — шаг 4 (spec/core-interfaces.md): проверщик пока не принимает",
                            what
                        ) => {}
            other => panic!("{}: ожидался отказ проверщика, а вышло {:?}", what, other),
        }
        let expected = format!(
            "{} — шаг 4 (spec/core-interfaces.md): интерпретатор пока не исполняет",
            what
        );
        match interp::run_tests(&m, Limits::default()) {
            Err(Stop::InvalidIr(message)) if message == expected => {}
            other => panic!(
                "{}: ожидался отказ интерпретатора, а вышло {:?}",
                what, other
            ),
        }
    }
}

// ───────── опыт шага 3: ссылки ─────────

/// Порчи из `spec/ir-borrows.md`, раздел 5: каждая функция — правильная функция с одной
/// испорченной отметкой или инструкцией, и проверщик отвергает её с ожидаемым сообщением.
const BORROW_SPOILS: &str = r##"ir 1

struct Pair { a: i64, b: i64 }

struct Cell { v: i64 }

copy enum Opt { Some(i64), None }

copy struct Duo { v: i64, w: i64 }

copy enum Three { X, Y, Z }

struct Tok { id: i64 }

struct TT { t: Tok, u: Tok, n: i64 }

func tick() uses (suspend) { }

func bump_cell(c: Cell mut) {
  t0: i64 = copy c.v
  c.v = add.i64(copy t0, const 1)
}

func first(a: Array[i64, 4]) -> ref(a) i64 {
  r: ref i64 = borrow a[0]
  return copy r
}

func pick(a: Array[i64, 4] mut, i: i64) -> mut ref(a) i64 {
  m: mut ref i64 = borrow mut a[i]
  return move m
}

func peek(x: i64) -> i64 {
  return copy x
}

func end_removed_before_move(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  t0: i64 = copy *r
  q: Pair = move p
  end r
  drop q
  return copy t0
}

func end_moved_after_write(p: Pair take) -> i64 {
  m: mut ref i64 = borrow mut p.a
  *m = const 5
  p.a = const 1
  end m
  t0: i64 = copy p.a
  drop p
  return copy t0
}

func end_removed_before_merge(p: Pair take, c: bool) -> i64 {
  r: ref i64 = borrow p.a
  t0: i64 = copy *r
  if c { } else { } [held: p, t0]
  end r
  drop p
  return copy t0
}

func read_made_mut(p: Pair take) -> i64 {
  m: mut ref i64 = borrow mut p.a
  t0: i64 = copy p.a
  t1: i64 = copy *m
  end m
  drop p
  t2: i64 = add.i64(copy t0, copy t1)
  return copy t2
}

func mut_made_read(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  *r = const 5
  end r
  t0: i64 = copy p.a
  drop p
  return copy t0
}

func place_replaced(p: Pair take) -> i64 {
  r: ref i64 = borrow p.b
  t0: i64 = move p.b
  t1: i64 = copy *r
  end r
  t2: i64 = sub.i64(copy t1, copy t0)
  return copy t2
}

func record_misses_loan(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p]
  t0: i64 = copy *m
  end m
  drop p
  return copy t0
}

func record_extra_loan(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p] [loans: m = mut p.a, r = p.b]
  t0: i64 = copy *m
  end m
  drop p
  return copy t0
}

func record_wrong_kind(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p] [loans: m = p.a]
  t0: i64 = copy *m
  end m
  drop p
  return copy t0
}

func record_wrong_place(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p] [loans: m = mut p.b]
  t0: i64 = copy *m
  end m
  drop p
  return copy t0
}

func record_moved_holder(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = move m
  if c {
    *m2 = const 5
  } else { } [held: p] [loans: m = mut p.a]
  t0: i64 = copy *m
  end m
  drop p
  return copy t0
}

func holder_after_end(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  end r
  t0: i64 = copy *r
  drop p
  return copy t0
}

func copy_holder_after_end(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  r2: ref i64 = copy r
  end r
  t0: i64 = copy *r2
  drop p
  return copy t0
}

func end_twice(p: Pair take) {
  r: ref i64 = borrow p.a
  r2: ref i64 = copy r
  end r
  end r2
  drop p
}

func two_mut_loans(p: Pair take) {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = borrow mut p.a
  end m2
  end m
  drop p
}

func two_mut_elements(a: Array[i64, 4] take) {
  m: mut ref i64 = borrow mut a[0]
  m2: mut ref i64 = borrow mut a[1]
  end m2
  end m
  drop a
}

func write_through_read(p: Pair take) {
  r: ref Pair = borrow p
  *r.a = const 1
  end r
  drop p
}

func owner_moved(c: Cell take) {
  r: ref Cell = borrow c
  d: Cell = move c
  end r
  drop d
}

func owner_dropped(c: Cell take) {
  r: ref i64 = borrow c.v
  drop c
  end r
}

func owner_written() {
  x: i64 = const 1
  r: ref i64 = borrow x
  x = const 2
  end r
}

func owner_swapped(c: Cell take, d: Cell take) {
  r: ref Cell = borrow c
  swap c, d
  end r
  drop c
  drop d
}

func owner_redeclared() {
  x: i64 = const 1
  r: ref i64 = borrow x
  x: i64 = const 2
  end r
}

func owner_lent_mut(c: Cell take) {
  r: ref Cell = borrow c
  call bump_cell(borrow mut c)
  end r
  drop c
}

func child_outlives_parent(c: Cell take) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  end m
  end r
  drop c
}

func parent_written_under_child(c: Cell take) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  *m.v = const 1
  end r
  end m
  drop c
}

func loan_open_at_return(p: Pair) -> i64 {
  r: ref i64 = borrow p.a
  t0: i64 = copy *r
  return copy t0
}

func loan_open_at_end(p: Pair) {
  r: ref i64 = borrow p.a
}

func ref_to_local(a: i64) -> ref(a) i64 {
  x: i64 = const 1
  r: ref i64 = borrow x
  return copy r
}

func ref_into_wrong_param(a: i64, b: i64) -> ref(a) i64 {
  r: ref i64 = borrow b
  return copy r
}

func arg_moved_under_result(a: Array[i64, 4] take) -> i64 {
  x: ref i64 = call first(borrow a)
  b: Array[i64, 4] = move a
  t0: i64 = copy *x
  end x
  drop b
  return copy t0
}

func arg_written_under_mut_result(a: Array[i64, 4] take, i: i64) -> i64 {
  m: mut ref i64 = call pick(borrow mut a, copy i)
  a[0] = const 1
  end m
  t0: i64 = copy a[0]
  drop a
  return copy t0
}

func borrow_moved(p: Pair take) {
  q: Pair = move p
  r: ref Pair = borrow p
  end r
  drop q
}

func mut_borrow_read_param(a: i64) {
  m: mut ref i64 = borrow mut a
  end m
}

func result_from_copy() -> i64 {
  y: Array[i64, 4] = array(const 1, const 2, const 3, const 4)
  x: ref i64 = call first(copy y)
  t0: i64 = copy *x
  end x
  return copy t0
}

func loan_name_reused() {
  x: i64 = const 1
  y: i64 = const 2
  r: ref i64 = borrow x
  r = borrow y
  end r
}

func holder_lost() {
  x: i64 = const 1
  y: i64 = const 2
  r: ref i64 = borrow x
  r2: ref i64 = borrow y
  r = copy r2
  end r
  end r2
}

func ref_dropped(p: Pair) {
  r: ref i64 = borrow p.a
  drop r
}

func move_through_ref(c: Cell take) {
  m: mut ref Cell = borrow mut c
  d: Cell = move *m
  end m
  drop d
  drop c
}

func drop_through_ref(c: Cell take) {
  m: mut ref Cell = borrow mut c
  drop *m
  end m
  drop c
}

func refs_swapped() {
  x: i64 = const 1
  y: i64 = const 2
  r: ref i64 = borrow x
  r2: ref i64 = borrow y
  swap r, r2
  end r
  end r2
}

func index_under_mut(a: Array[i64, 4]) -> i64 {
  i: i64 = const 0
  m: mut ref i64 = borrow mut i
  t0: i64 = copy a[i]
  end m
  return copy t0
}

func record_names_element(a: Array[i64, 4] take, c: bool) {
  m: mut ref i64 = borrow mut a[0]
  if c {
    *m = const 1
  } else { } [held: a] [loans: m = mut a[0]]
  end m
  drop a
}

func record_names_ref(p: Pair take, c: bool) {
  r: ref i64 = borrow p.a
  if c { } else { } [held: p, r] [loans: r = p.a]
  end r
  drop p
}

func record_repeats_loan(p: Pair take, c: bool) {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p] [loans: m = mut p.a, m = mut p.a]
  end m
  drop p
}

func record_child_without_parent(c: Cell take, f: bool) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  if f { } else { } [held: c] [loans: r = *m.v]
  end r
  end m
  drop c
}

func loop_head_misses_loan(a: Array[i64, 4]) -> i64 {
  r: ref Array[i64, 4] = borrow a
  i: i64 = const 0
  s: i64 = const 0
  loop L [held: i, s] {
    t0: bool = lt.i64(copy i, const 4)
    if t0 { } else {
      break L
    } [held: i, s] [loans: r = a]
    t1: i64 = copy *r[i]
    s = add.i64(copy s, copy t1)
    i = add.i64(copy i, const 1)
  } [held: s] [loans: r = a]
  end r
  return copy s
}

func copy_mut_ref(p: Pair take) {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = copy m
  end m2
  drop p
}

func kind_type_mismatch(p: Pair take) {
  r: ref i64 = borrow mut p.a
  end r
  drop p
}

func variant_after_mut_reborrow(o: Opt take) -> i64 {
  m: mut ref Opt = borrow mut o
  local out: i64
  switch *m {
    case Some {
      m2: mut ref Opt = borrow mut *m
      *m2 = make Opt.None
      end m2
      out = copy *m.Some.0
    }
    case None {
      out = const 0
    }
  } [held: out] [loans: m = mut o]
  end m
  drop o
  return copy out
}

func refill_simple_part(p: Pair take) {
  x: i64 = move p.b
  p.b = const 1
}

func stale_copy_new_loan() -> i64 {
  x: i64 = const 1
  y: i64 = const 2
  r: ref i64 = borrow x
  r2: ref i64 = copy r
  end r
  r: ref i64 = borrow y
  t0: i64 = copy *r2
  end r
  return copy t0
}

func moved_holder_redeclared() {
  x: i64 = const 1
  m: mut ref i64 = borrow mut x
  m2: mut ref i64 = move m
  local m2: mut ref i64
  crash "конец"
}

func else_rewrites_variant(e: Opt take, k: Three) -> i64 {
  switch e {
    case Some {
    }
    case None {
      return const 0
    }
  } [held: e]
  switch k {
    case X {
    }
    else {
      e = make Opt.None
    }
  } [held: e]
  t: i64 = copy e.Some.0
  return copy t
}

func inner_continue_head() -> i64 {
  x: i64 = const 1
  i: i64 = const 0
  loop L1 [held: i, x] {
    c1: bool = lt.i64(copy i, const 1)
    if c1 { } else {
      break L1
    } [held: i, x]
    i = add.i64(copy i, const 1)
    r: ref i64 = borrow x
    loop L2 [held: i, x] [loans: r = x] {
      t: i64 = copy *r
      end r
      continue L2
    }
  } [held: i, x]
  return copy i
}

func whole_read_under_mut_part() -> i64 {
  c: Duo = make Duo(v: const 1, w: const 2)
  m: mut ref i64 = borrow mut c.v
  t: Duo = copy c
  *m = const 5
  end m
  return copy t.v
}

func merge_name_holds_other(c: bool) -> i64 {
  x: i64 = const 1
  y: i64 = const 2
  r: ref i64 = borrow x
  q: ref i64 = borrow y
  r2: ref i64 = copy r
  r = copy q
  if c { } else { } [held: x, y] [loans: r = x, q = y]
  t: i64 = copy *r
  end r
  end q
  return copy t
}

func forgotten_copy_after_merge(c: bool) -> i64 {
  x: i64 = const 1
  r: ref i64 = borrow x
  r2: ref i64 = copy r
  if c { } else { } [held: x] [loans: r = x]
  t0: i64 = copy *r2
  end r
  return copy t0
}

func order_differs_after_merge(c: bool) {
  if c {
    x: Pair = make Pair(a: const 1, b: const 1)
    y: Pair = make Pair(a: const 2, b: const 2)
  } else {
    y: Pair = make Pair(a: const 2, b: const 2)
    x: Pair = make Pair(a: const 1, b: const 1)
  } [held: x, y]
  drop x
  drop y
}

func parts_order_differs_after_merge(c: bool) {
  if c {
    p: Pair = make Pair(a: const 1, b: const 2)
    q: Pair = make Pair(a: const 3, b: const 4)
    x: i64 = move p.b
    y: i64 = move q.b
  } else {
    q: Pair = make Pair(a: const 3, b: const 4)
    p: Pair = make Pair(a: const 1, b: const 2)
    x: i64 = move p.b
    y: i64 = move q.b
  } [held: p.a, q.a]
  p.b = const 5
  q.b = const 6
  drop p
  drop q
}

func write_undeclared(c: bool) {
  if c {
    x: Pair = make Pair(a: const 1, b: const 1)
    drop x
  } else { } [held:]
  x = make Pair(a: const 2, b: const 2)
  drop x
}

func redeclared_in_branch(c: bool) {
  x: Pair = make Pair(a: const 1, b: const 1)
  if c {
    drop x
    x: Pair = make Pair(a: const 2, b: const 2)
  } else { } [held: x]
  drop x
}

func redeclared_in_loop() {
  x: Pair = make Pair(a: const 1, b: const 1)
  loop L [held: x] {
    drop x
    x: Pair = make Pair(a: const 2, b: const 2)
    break L
  } [held: x]
  drop x
}

func exits_order_differs(c: bool) {
  loop L [held:] {
    a: Pair = make Pair(a: const 1, b: const 1)
    if c {
      b: Pair = make Pair(a: const 2, b: const 2)
      break L
    } else { } [held: a]
    drop a
    b: Pair = make Pair(a: const 3, b: const 3)
    a: Pair = make Pair(a: const 4, b: const 4)
    break L
  } [held: a, b]
  drop a
  drop b
}

func stale_variant_after_rebind(e: Opt, e2: Opt) -> i64 {
  r: ref Opt = borrow e
  local out: i64
  switch *r {
    case Some {
      end r
      r = borrow e2
      out = copy *r.Some.0
      end r
    }
    case None {
      end r
      out = const 0
    }
  } [held: out]
  return copy out
}

func parent_moved_written_under_child(c: Cell take) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  m2: mut ref Cell = move m
  *m2.v = const 1
  end r
  end m2
  drop c
}

func borrow_wrong_type(p: Pair take) -> i64 {
  r: ref i64 = borrow p
  t0: i64 = copy *r
  end r
  drop p
  return copy t0
}

func mut_under_read(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  m: mut ref i64 = borrow mut p.a
  *m = const 5
  end m
  t0: i64 = copy *r
  end r
  drop p
  return copy t0
}

func ref_from_deref(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  r2: ref i64 = copy *r
  t0: i64 = copy *r2
  end r
  drop p
  return copy t0
}

func copy_ref_wrong_type(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  r2: ref Pair = copy r
  t0: i64 = copy *r2.b
  end r
  drop p
  return copy t0
}

func mut_result_into_read_ref(a: Array[i64, 4] take) -> i64 {
  x: ref i64 = call pick(borrow mut a, const 0)
  t0: i64 = copy *x
  end x
  drop a
  return copy t0
}

func return_wrong_target(p: Pair) -> ref(p) i64 {
  r: ref Pair = borrow p
  return copy r
}

func local_last_holder(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  local r: ref i64
  t0: i64 = copy *r
  end r
  drop p
  return copy t0
}

func ref_return_extra_loan(a: Array[i64, 4]) -> ref(a) i64 {
  r: ref i64 = borrow a[0]
  r2: ref i64 = borrow a[1]
  return copy r
}

func switch_under_mut(e: Opt take) -> i64 {
  m: mut ref Opt = borrow mut e
  local out: i64
  switch e {
    case Some {
      out = const 1
    }
    case None {
      out = const 2
    }
  } [held: e, out] [loans: m = mut e]
  end m
  return copy out
}

func if_under_mut(c: bool take) -> i64 {
  m: mut ref bool = borrow mut c
  local out: i64
  if c {
    out = const 1
  } else {
    out = const 2
  } [held: c, out] [loans: m = mut c]
  end m
  return copy out
}

func borrow_arg_under_mut(p: Pair take) -> i64 {
  m: mut ref i64 = borrow mut p.a
  t0: i64 = call peek(borrow p.a)
  end m
  drop p
  return copy t0
}

func loop_borrow_mut_variant(e: Opt take) -> i64 {
  switch e {
    case Some {
    }
    case None {
      return const 0
    }
  } [held: e]
  i: i64 = const 0
  loop L [held: e, i] {
    t: i64 = copy e.Some.0
    m: mut ref Opt = borrow mut e
    *m = make Opt.None
    end m
    c: bool = lt.i64(copy i, const 1)
    if c { } else {
      break L
    } [held: e, i]
    i = add.i64(copy i, const 1)
  } [held: e]
  return const 1
}

func ref_holders_order_differs(c: bool) uses (suspend) {
  y: Pair = make Pair(a: const 1, b: const 2)
  z: Pair = make Pair(a: const 3, b: const 4)
  if c {
    r: ref Pair = borrow y
    q: ref Pair = borrow z
  } else {
    q: ref Pair = borrow z
    r: ref Pair = borrow y
  } [held: y, z] [loans: r = y, q = z]
  await call tick()
  end r
  end q
  drop y
  drop z
}

func redeclared_in_nested_branch(c: bool, d: bool) uses (suspend) {
  if c {
    x: Pair = make Pair(a: const 1, b: const 2)
    w: Pair = make Pair(a: const 5, b: const 6)
    if d {
      drop x
      x: Pair = make Pair(a: const 3, b: const 4)
    } else { } [held: x, w]
    await call tick()
    drop x
    drop w
  } else { } [held:]
}

func ref_write_without_site(c: bool) uses (suspend) {
  y: Pair = make Pair(a: const 1, b: const 2)
  if c {
    r: ref Pair = borrow y
    end r
  } else { } [held: y]
  x: Pair = make Pair(a: const 3, b: const 4)
  r = borrow y
  await call tick()
  end r
  drop x
  drop y
}

func unnamed_owned_part_forgotten(c: bool) {
  t1: Tok = make Tok(id: const 1)
  t2: Tok = make Tok(id: const 2)
  w: TT = make TT(t: move t1, u: move t2, n: const 3)
  x: i64 = move w.n
  if c { } else { } [held: w.t]
  drop w
}

func ref_redeclared_in_branch(c: bool) uses (suspend) {
  y: Pair = make Pair(a: const 1, b: const 2)
  r: ref Pair = borrow y
  x: Pair = make Pair(a: const 3, b: const 4)
  if c {
    end r
    r: ref Pair = borrow y
  } else { } [held: x, y] [loans: r = y]
  await call tick()
  end r
  drop x
  drop y
}

func copy_forgotten_after_loop(p: Pair take) {
  r: ref Pair = borrow p
  i: i64 = const 0
  loop L [held: p, i] [loans: r = p] {
    r2: ref Pair = copy r
    break L
  } [held: p, i] [loans: r = p]
  t: i64 = copy *r2.a
  end r
  drop p
}

func copy_of_live_loan_forgotten(p: Pair take, q: Pair take, c: bool) {
  r: ref Pair = borrow p
  local r2: ref Pair
  if c {
    s: ref Pair = borrow q
    r2 = copy s
    end s
  } else {
    r2 = copy r
  } [held: p, q] [loans: r = p]
  t: i64 = copy *r2.a
  end r
  drop p
  drop q
}

func copy_redeclared_after_merge(c: bool) {
  y: Pair = make Pair(a: const 1, b: const 2)
  r: ref Pair = borrow y
  r2: ref Pair = copy r
  if c { } else { } [held: y] [loans: r = y]
  local r2: ref Pair
  t: i64 = copy *r2.a
  end r
  drop y
}

func copy_rebound_after_merge(c: bool) {
  y: Pair = make Pair(a: const 1, b: const 2)
  r: ref Pair = borrow y
  r2: ref Pair = copy r
  if c { } else { } [held: y] [loans: r = y]
  r2 = copy r
  r3: ref Pair = move r2
  t: i64 = copy *r2.a
  end r
  drop y
}

func copy_of_ended_loan(c: bool) {
  y: Pair = make Pair(a: const 1, b: const 2)
  r: ref Pair = borrow y
  r2: ref Pair = copy r
  if c {
    end r
  } else {
    end r
  } [held: y]
  t: i64 = copy *r2.a
  drop y
}

func holder_moved_in_second_branch(c: Cell take, k: bool) {
  m: mut ref Cell = borrow mut c
  if k { } else {
    m2: mut ref Cell = move m
  } [held: c] [loans: m = mut c]
  end m
  drop c
}

func holder_redeclared_after_merge(c: bool) {
  x: i64 = const 1
  r: ref i64 = borrow x
  if c { } else { } [held: x] [loans: r = x]
  local r: ref i64
  crash "конец"
}
"##;

#[test]
fn every_borrow_spoil_is_rejected_with_its_message() {
    let cases: &[(&str, &str)] = &[
            // убран end перед доступом к месту под займом или перенесён после него
            (
                "end_removed_before_move",
                "move p: место под живым займом для чтения r — его только читают",
            ),
            (
                "end_moved_after_write",
                "запись в p.a: место под живым изменяемым займом m — к нему обращаются только через его ссылку",
            ),
            (
                "end_removed_before_merge",
                "заём r жив, а записанное состояние его не называет",
            ),
            // заём для чтения заменён изменяемым или наоборот; место займа заменено другим
            (
                "read_made_mut",
                "copy p.a: место под живым изменяемым займом m",
            ),
            ("mut_made_read", "запись в *r: r — ссылка для чтения"),
            (
                "place_replaced",
                "move p.b: место под живым займом для чтения r",
            ),
            // в записанном состоянии пропущен заём, лишний заём или не тот вид
            (
                "record_misses_loan",
                "заём m жив, а записанное состояние его не называет",
            ),
            (
                "record_extra_loan",
                "записанное состояние называет заём r, а он не жив",
            ),
            (
                "record_wrong_kind",
                "заём m изменяемый, а записан для чтения",
            ),
            ("record_wrong_place", "заём m — на p.a, а записан на p.b"),
            ("record_moved_holder", "заём m держит не m"),
            // держатель использован после end; end у кончившегося займа
            ("holder_after_end", "заём r кончился, r больше не годится"),
            (
                "copy_holder_after_end",
                "заём r кончился, r2 больше не годится",
            ),
            ("end_twice", "end r2: заём r уже кончился"),
            // два изменяемых займа одного места; запись через ссылку для чтения
            (
                "two_mut_loans",
                "borrow mut p.a: место под живым изменяемым займом m",
            ),
            (
                "two_mut_elements",
                "borrow mut a[1]: место под живым изменяемым займом m",
            ),
            ("write_through_read", "запись в *r.a: r — ссылка для чтения"),
            // владельца перемещают, уничтожают, переписывают или меняют через swap при живом займе
            ("owner_moved", "move c: место под живым займом для чтения r"),
            ("owner_dropped", "drop c: место под живым займом для чтения r"),
            ("owner_written", "запись в x: место под живым займом для чтения r"),
            ("owner_swapped", "swap c: место под живым займом для чтения r"),
            (
                "owner_redeclared",
                "объявление x: место под живым займом для чтения r",
            ),
            (
                "owner_lent_mut",
                "borrow mut c: место под живым займом для чтения r",
            ),
            // перезаём пережил родителя
            (
                "child_outlives_parent",
                "end m: жив перезаём r — дочерний заём кончается раньше родителя",
            ),
            (
                "parent_written_under_child",
                "запись в *m.v: место под живым займом для чтения r",
            ),
            // к return заём не кончен; возвращена ссылка на локальную переменную или внутрь не
            // того параметра
            ("loan_open_at_return", "заём r не кончен к return"),
            ("loan_open_at_end", "заём r не кончен к концу тела"),
            (
                "ref_to_local",
                "return: ссылку на локальную переменную x вернуть нельзя",
            ),
            (
                "ref_into_wrong_param",
                "return: ссылка ведёт внутрь параметра b, а в сигнатуре — ref(a)",
            ),
            // у вызова с результатом ref(a) аргумент a используется так, будто его заём кончился
            (
                "arg_moved_under_result",
                "move a: место под живым займом для чтения x",
            ),
            (
                "arg_written_under_mut_result",
                "запись в a[0]: место под живым изменяемым займом m",
            ),
            // остальные правила раздела 4
            (
                "borrow_moved",
                "borrow p: значения нет или часть его перемещена",
            ),
            (
                "mut_borrow_read_param",
                "borrow mut a: a — параметр для чтения",
            ),
            (
                "result_from_copy",
                "результат ref(a) i64 ведёт внутрь параметра a, а аргумент передан не заимствованием",
            ),
            (
                "loan_name_reused",
                "заём r ещё жив: новый заём с тем же именем — после end r",
            ),
            (
                "holder_lost",
                "в r ссылка живого займа r, и других держателей у него нет: сначала end r",
            ),
            (
                "ref_dropped",
                "drop r: ссылку не уничтожают — заём кончает end r",
            ),
            (
                "move_through_ref",
                "move *m: через ссылку значение не забирают и не уничтожают",
            ),
            (
                "drop_through_ref",
                "drop *m: через ссылку значение не забирают и не уничтожают",
            ),
            ("refs_swapped", "ссылки местами не меняют"),
            (
                "index_under_mut",
                "номер элемента i: место под живым изменяемым займом m",
            ),
            (
                "record_names_element",
                "заём m: элемент массива заимствуется как весь массив — пишется a",
            ),
            (
                "record_names_ref",
                "в записанном состоянии r: ссылки называются заёмами в [loans: …]",
            ),
            ("record_repeats_loan", "в записанном состоянии заём m повторён"),
            (
                "record_child_without_parent",
                "заём r: место *m.v — через заём m, а его в состоянии нет",
            ),
            (
                "loop_head_misses_loan",
                "на входе в цикл L: заём r жив, а записанное состояние его не называет",
            ),
            ("copy_mut_ref", "copy m: тип mut ref i64 не простой"),
            (
                "kind_type_mismatch",
                "borrow mut p.a: заимствование даёт mut ref, а тип — ref i64",
            ),
            // через изменяемый перезаём вариант могли переписать
            (
                "variant_after_mut_reborrow",
                "*m.Some.0: вариант в *m здесь неизвестен",
            ),
            // устройство проверщика с критерия 6.4: постоянное состояние, указатели заёмов,
            // журнал известных вариантов, таблица меток (находки независимого ревью
            // 7 декабря 2026)
            // простую часть вернули: значение снова целое и непростое
            ("refill_simple_part", "значение в p не отдано и не уничтожено"),
            // копия кончившегося займа не держит новый заём с тем же именем
            ("stale_copy_new_loan", "заём r кончился, r2 больше не годится"),
            // move ссылки уносит держателя
            (
                "moved_holder_redeclared",
                "в m2 ссылка живого займа m, и других держателей у него нет",
            ),
            // вариант, ставший неизвестным в else, неизвестен и после switch
            (
                "else_rewrites_variant",
                "e.Some.0: вариант в e здесь неизвестен",
            ),
            // continue сверяется с заголовком своего цикла
            (
                "inner_continue_head",
                "при переходе к следующему проходу цикла L2: записанное состояние называет заём r, а он не жив",
            ),
            // изменяемый заём части мешает читать целое
            (
                "whole_read_under_mut_part",
                "copy c: место под живым изменяемым займом m",
            ),
            // после слияния заём держит переменная с его именем, а не другой заём
            ("merge_name_holds_other", "в конце ветки then: заём r держит не r"),
            // после слияния у займа один держатель
            (
                "holder_redeclared_after_merge",
                "в r ссылка живого займа r, и других держателей у него нет",
            ),
            // копии ссылки после слияния забываются (решение 1): сообщение это объясняет
            (
                "forgotten_copy_after_merge",
                "r2 не держит ссылки: копию ссылки займа r забыли при слиянии — после слияния заём держит r",
            ),
            // ослабления, которые тесты не ловили, — случаи независимого ревью шага 3
            ("stale_variant_after_rebind", "*r.Some.0: вариант в *r здесь неизвестен"),
            (
                "parent_moved_written_under_child",
                "запись в *m2.v: место под живым займом для чтения r — его только читают",
            ),
            ("borrow_wrong_type", "значение типа Pair там, где ждут i64"),
            (
                "mut_under_read",
                "borrow mut p.a: место под живым займом для чтения r — его только читают",
            ),
            ("ref_from_deref", "copy *r: ссылку берут из переменной-ссылки"),
            (
                "copy_ref_wrong_type",
                "значение типа ref i64 там, где ждут ref Pair",
            ),
            (
                "mut_result_into_read_ref",
                "значение типа mut ref(a) i64 там, где ждут ref i64",
            ),
            (
                "return_wrong_target",
                "значение типа ref Pair там, где ждут ref i64",
            ),
            (
                "local_last_holder",
                "в r ссылка живого займа r, и других держателей у него нет",
            ),
            ("ref_return_extra_loan", "заём r2 не кончен к return"),
            (
                "switch_under_mut",
                "switch e: место под живым изменяемым займом m",
            ),
            ("if_under_mut", "условие c: место под живым изменяемым займом m"),
            (
                "borrow_arg_under_mut",
                "borrow p.a: место под живым изменяемым займом m",
            ),
            (
                "loop_borrow_mut_variant",
                "e.Some.0: вариант в e здесь неизвестен",
            ),
            // порядок уничтожения при отмене в await (поправка к решению 2, 7 декабря 2026)
            (
                "order_differs_after_merge",
                "в конце ветки else: x и y объявлены не в том порядке, что на другом пути в слияние",
            ),
            // у p и q после слияния только простые части, но запись их обратно снова делает
            // значения непростыми — порядок объявления сверяется и у таких переменных
            (
                "parts_order_differs_after_merge",
                "в конце ветки else: p и q объявлены не в том порядке, что на другом пути в слияние",
            ),
            (
                "write_undeclared",
                "запись в x: у x нет места объявления на этом пути",
            ),
            (
                "redeclared_in_branch",
                "x объявлена до ветвления или цикла и заново внутри него",
            ),
            (
                "redeclared_in_loop",
                "x объявлена до ветвления или цикла и заново внутри него",
            ),
            (
                "exits_order_differs",
                "на выходе из цикла L через break: a и b объявлены не в том порядке",
            ),
            // ослабления нового кода, которые тесты не ловили, — случаи повторного ревью
            (
                "ref_holders_order_differs",
                "в конце ветки else: r и q объявлены не в том порядке, что на другом пути в слияние",
            ),
            (
                "redeclared_in_nested_branch",
                "x объявлена до ветвления или цикла и заново внутри него",
            ),
            (
                "ref_write_without_site",
                "запись в r: у r нет места объявления на этом пути",
            ),
            (
                "unnamed_owned_part_forgotten",
                "в конце ветки then: в w.u непростое значение, а записанное состояние его не называет",
            ),
            (
                "ref_redeclared_in_branch",
                "r объявлена до ветвления или цикла и заново внутри него",
            ),
            (
                "copy_forgotten_after_loop",
                "r2 не держит ссылки: копию ссылки займа r забыли при слиянии — после слияния заём держит r",
            ),
            // копия займа, который кончился до слияния, объяснения не даёт, а живого — даёт
            (
                "copy_of_live_loan_forgotten",
                "r2 не держит ссылки: копию ссылки займа r забыли при слиянии",
            ),
            ("copy_redeclared_after_merge", "r2 не держит ссылки"),
            ("copy_rebound_after_merge", "r2 не держит ссылки"),
            ("copy_of_ended_loan", "r2 не держит ссылки"),
            // держатель уходит только на втором выходе в слияние: его сверяют по различиям
            (
                "holder_moved_in_second_branch",
                "в конце ветки else: заём m держит не m",
            ),
        ];
    each_case_rejected(BORROW_SPOILS, cases);
    // сообщение целиком: копию, объявленную или привязанную заново после слияния, и копию
    // займа, кончившегося до него, слиянием не объясняют
    let full = module(BORROW_SPOILS);
    let names: Vec<&str> = cases.iter().map(|c| c.0).collect();
    for case in [
        "copy_redeclared_after_merge",
        "copy_rebound_after_merge",
        "copy_of_ended_loan",
    ] {
        match verify(&only(&full, &names, Some(case))) {
            Err(e) if e.message == "r2 не держит ссылки" => {}
            other => panic!(
                "{}: ожидалось «r2 не держит ссылки», а вышло {:?}",
                case, other
            ),
        }
    }
}

/// Ссылки бывают только у переменных функции и в её результате, а результат-ссылка ведёт
/// внутрь параметра, названного в сигнатуре, — нужного режима.
#[test]
fn reference_types_are_checked() {
    let cases = [
        (
            "func f(r: ref i64) { }",
            "параметр r: тип ref i64 — ссылки бывают только у переменных функции и в её результате",
        ),
        (
            "struct S { r: ref i64 }",
            "поле r: тип ref i64 — ссылки бывают",
        ),
        ("enum E { A(mut ref i64), B }", "вариант A: тип mut ref i64"),
        (
            "func f(a: i64) -> ref i64 {\n  crash \"x\"\n}",
            "результат ref i64: не назван параметр, внутрь которого ведёт ссылка",
        ),
        (
            "func f(a: i64) -> ref(b) i64 {\n  crash \"x\"\n}",
            "результат ref(b) i64: нет параметра b",
        ),
        (
            "func f(a: i64 mut) -> ref(a) i64 {\n  crash \"x\"\n}",
            "результат ref(a) i64: параметр a не для чтения",
        ),
        (
            "func f(a: i64) -> mut ref(a) i64 {\n  crash \"x\"\n}",
            "результат mut ref(a) i64: параметр a не mut",
        ),
        (
            "func f(a: i64 take) -> ref(a) i64 {\n  crash \"x\"\n}",
            "результат ref(a) i64: параметр a не для чтения",
        ),
        (
            "func f(a: i64) {\n  r: ref(a) i64 = borrow a\n  end r\n}",
            "тип ref(a) i64: источник (a) пишется только у результата функции",
        ),
        (
            "func f() {\n  local x: ref ref i64\n}",
            "тип ref i64 — ссылки бывают только у переменных функции",
        ),
        (
            "func f() {\n  local x: (ref i64, i64)\n}",
            "тип ref i64 — ссылки бывают только у переменных функции",
        ),
    ];
    for (decl, fragment) in cases {
        let m = module(&format!("ir 1\n\n{}\n", decl));
        match verify(&m) {
            Err(e) if e.message.contains(fragment) => {}
            other => panic!(
                "{}: ожидался отказ «{}», а вышло {:?}",
                decl, fragment, other
            ),
        }
    }
}

/// Проверка рекурсивна по вложенности, поэтому идёт на своём потоке с большим стеком: вызов с
/// маленького стека не падает там, где маленького стека не хватило бы. Найдено независимым
/// ревью 20 ноября 2026: раньше проверщик работал на стеке вызывающего. Предел вложенности IR
/// вводится на шаге 5.
#[test]
fn deep_nesting_does_not_overflow_the_callers_stack() {
    let n = 3000;
    let text = format!(
        "ir 1\n\nfunc f(c: bool) {{\n{}{}}}\n",
        "if c { ".repeat(n),
        "} else { } [held:] ".repeat(n)
    );
    let result = nulixc::stack::run(move || {
        let m = module(&text);
        std::thread::scope(|s| {
            std::thread::Builder::new()
                .stack_size(1 << 20)
                .spawn_scoped(s, || verify(&m))
                .expect("поток")
                .join()
                .expect("проверщик упал")
        })
    });
    assert_eq!(result, Ok(()));
}

// ───────── порча ─────────

/// Где инструкция: номер объявления, путь по вложенным блокам — номер инструкции и номер её
/// блока — и номер инструкции в последнем блоке.
#[derive(Clone, Debug)]
struct Addr {
    decl: usize,
    path: Vec<(usize, usize)>,
    stmt: usize,
}

fn sub_blocks(s: &Stmt) -> Vec<&Block> {
    match s {
        Stmt::If {
            then, otherwise, ..
        } => vec![then, otherwise],
        Stmt::Switch {
            cases, otherwise, ..
        } => cases
            .iter()
            .map(|c| &c.body)
            .chain(otherwise.iter())
            .collect(),
        Stmt::Loop { body, .. } => vec![body],
        _ => Vec::new(),
    }
}

fn sub_block_mut(s: &mut Stmt, k: usize) -> &mut Block {
    match s {
        Stmt::If {
            then, otherwise, ..
        } => {
            if k == 0 {
                then
            } else {
                otherwise
            }
        }
        Stmt::Switch {
            cases, otherwise, ..
        } => {
            if k < cases.len() {
                &mut cases[k].body
            } else {
                otherwise.as_mut().expect("нет else")
            }
        }
        Stmt::Loop { body, .. } => body,
        _ => panic!("у инструкции нет блоков"),
    }
}

fn decl_body(d: &Decl) -> Option<&Block> {
    match d {
        Decl::Func(f) => Some(&f.body),
        Decl::Test(t) => Some(&t.body),
        _ => None,
    }
}

fn decl_body_mut(d: &mut Decl) -> &mut Block {
    match d {
        Decl::Func(f) => &mut f.body,
        Decl::Test(t) => &mut t.body,
        _ => panic!("у объявления нет тела"),
    }
}

/// Все инструкции модуля.
fn addrs(m: &Module) -> Vec<Addr> {
    fn walk(b: &Block, decl: usize, path: &mut Vec<(usize, usize)>, out: &mut Vec<Addr>) {
        for (i, s) in b.stmts.iter().enumerate() {
            out.push(Addr {
                decl,
                path: path.clone(),
                stmt: i,
            });
            for (k, sb) in sub_blocks(s).into_iter().enumerate() {
                path.push((i, k));
                walk(sb, decl, path, out);
                path.pop();
            }
        }
    }
    let mut out = Vec::new();
    for (i, d) in m.decls.iter().enumerate() {
        if let Some(b) = decl_body(d) {
            walk(b, i, &mut Vec::new(), &mut out);
        }
    }
    out
}

fn block_at<'a>(m: &'a mut Module, a: &Addr) -> &'a mut Block {
    let mut b = decl_body_mut(&mut m.decls[a.decl]);
    for &(i, k) in &a.path {
        b = sub_block_mut(&mut b.stmts[i], k);
    }
    b
}

fn stmt_at<'a>(m: &'a mut Module, a: &Addr) -> &'a mut Stmt {
    &mut block_at(m, a).stmts[a.stmt]
}

fn stmt<'a>(m: &'a Module, a: &Addr) -> &'a Stmt {
    let mut b = decl_body(&m.decls[a.decl]).expect("у объявления нет тела");
    for &(i, k) in &a.path {
        b = sub_blocks(&b.stmts[i])[k];
    }
    &b.stmts[a.stmt]
}

/// Что известно о функции, где стоит инструкция.
struct Scope {
    vars: HashMap<String, Type>,
    modes: HashMap<String, Mode>,
    result: Type,
}

fn scope(d: &Decl) -> Scope {
    fn locals(b: &Block, vars: &mut HashMap<String, Type>) {
        for s in &b.stmts {
            if let Stmt::Local { name, ty } | Stmt::Define { name, ty, .. } = s {
                vars.insert(name.clone(), ty.clone());
            }
            for sb in sub_blocks(s) {
                locals(sb, vars);
            }
        }
    }
    let mut sc = Scope {
        vars: HashMap::new(),
        modes: HashMap::new(),
        result: Type::Unit,
    };
    if let Decl::Func(f) = d {
        for p in &f.params {
            sc.vars.insert(p.name.clone(), p.ty.clone());
            sc.modes.insert(p.name.clone(), p.mode);
        }
        sc.result = f.result.clone();
    }
    if let Some(b) = decl_body(d) {
        locals(b, &mut sc.vars);
    }
    sc
}

fn struct_decl<'m>(m: &'m Module, name: &str) -> Option<&'m StructDecl> {
    m.decls.iter().find_map(|d| match d {
        Decl::Struct(s) if s.name == name => Some(s),
        _ => None,
    })
}

fn enum_decl<'m>(m: &'m Module, name: &str) -> Option<&'m EnumDecl> {
    m.decls.iter().find_map(|d| match d {
        Decl::Enum(e) if e.name == name => Some(e),
        _ => None,
    })
}

fn is_copy(m: &Module, t: &Type) -> bool {
    match t {
        Type::Scalar(_) | Type::Unit => true,
        Type::Tuple(ts) => ts.iter().all(|t| is_copy(m, t)),
        Type::Array(t, _) => is_copy(m, t),
        Type::Named(n, _) => struct_decl(m, n)
            .map(|s| s.copy)
            .or_else(|| enum_decl(m, n).map(|e| e.copy))
            .unwrap_or(false),
        Type::Ref { mutable, .. } => !mutable,
        // шаг 4: в корпусе обобщений нет
        Type::Param(_) | Type::SelfType => false,
    }
}

fn place_type(m: &Module, sc: &Scope, p: &Place) -> Option<Type> {
    let mut ty = sc.vars.get(&p.base)?.clone();
    let mut i = 0;
    while i < p.path.len() {
        ty = match (&p.path[i], &ty) {
            (Seg::Field(f), Type::Named(n, _)) => match struct_decl(m, n) {
                Some(s) => s.fields.iter().find(|x| x.name == *f)?.ty.clone(),
                None => {
                    let v = enum_decl(m, n)?.variants.iter().find(|v| v.name == *f)?;
                    i += 1;
                    match (&v.payload, p.path.get(i)?) {
                        (Payload::One(t), Seg::Pos(0)) => t.clone(),
                        (Payload::Fields(fs), Seg::Field(g)) => {
                            fs.iter().find(|x| x.name == *g)?.ty.clone()
                        }
                        _ => return None,
                    }
                }
            },
            (Seg::Pos(k), Type::Tuple(ts)) => ts.get(*k as usize)?.clone(),
            (Seg::Elem(_), Type::Array(t, _)) => t.as_ref().clone(),
            _ => return None,
        };
        i += 1;
    }
    Some(ty)
}

fn owned_type(m: &Module, sc: &Scope, p: &Place) -> bool {
    place_type(m, sc, p).is_some_and(|t| !is_copy(m, &t))
}

fn rhs_operands_mut<'a>(r: &'a mut Rhs, out: &mut Vec<&'a mut Operand>) {
    match r {
        Rhs::Use(o) | Rhs::Conv { arg: o, .. } => out.push(o),
        Rhs::Op { args, .. } | Rhs::Call { args, .. } | Rhs::Tuple(args) | Rhs::Array(args) => {
            out.extend(args.iter_mut())
        }
        Rhs::Make { args, .. } => out.extend(args.iter_mut().flatten().map(|a| &mut a.value)),
    }
}

/// Операнды самой инструкции, без вложенных блоков.
fn operands_mut(s: &mut Stmt) -> Vec<&mut Operand> {
    let mut out = Vec::new();
    match s {
        Stmt::Define { value, .. } | Stmt::Assign { value, .. } => {
            rhs_operands_mut(value, &mut out)
        }
        Stmt::Call { args, .. } => out.extend(args.iter_mut()),
        Stmt::Return(Some(o)) => out.push(o),
        _ => {}
    }
    out
}

/// Аргументы вызова в инструкции.
fn call_args_mut(s: &mut Stmt) -> Option<&mut Vec<Operand>> {
    match s {
        Stmt::Call { args, .. } => Some(args),
        Stmt::Define {
            value: Rhs::Call { args, .. },
            ..
        }
        | Stmt::Assign {
            value: Rhs::Call { args, .. },
            ..
        } => Some(args),
        _ => None,
    }
}

/// Записанные состояния инструкции: после слияния и в заголовке цикла.
fn records_mut(s: &mut Stmt) -> Vec<&mut State> {
    match s {
        Stmt::If { after, .. } | Stmt::Switch { after, .. } => after.iter_mut().collect(),
        Stmt::Loop { head, after, .. } => std::iter::once(head).chain(after.iter_mut()).collect(),
        _ => Vec::new(),
    }
}

/// Порча: для инструкции выдаёт все испорченные копии модуля.
type Spoil = fn(&Module, &Addr, &Scope) -> Vec<Module>;

/// Каждый операнд инструкции по очереди, заменённый, если `f` его заменяет.
fn each_operand(m: &Module, a: &Addr, f: &dyn Fn(&Operand) -> Option<Operand>) -> Vec<Module> {
    let n = operands_mut(&mut stmt(m, a).clone()).len();
    let mut out = Vec::new();
    for j in 0..n {
        let mut s = m.clone();
        let mut ops = operands_mut(stmt_at(&mut s, a));
        if let Some(new) = f(ops[j]) {
            *ops.swap_remove(j) = new;
            out.push(s);
        }
    }
    out
}

/// Каждое записанное состояние инструкции по очереди, изменённое `f`, если оно его меняет.
fn each_record(m: &Module, a: &Addr, f: &dyn Fn(&State) -> Vec<State>) -> Vec<Module> {
    let n = records_mut(&mut stmt(m, a).clone()).len();
    let mut out = Vec::new();
    for j in 0..n {
        let current = records_mut(&mut stmt(m, a).clone())[j].clone();
        for new in f(&current) {
            let mut s = m.clone();
            *records_mut(stmt_at(&mut s, a)).swap_remove(j) = new;
            out.push(s);
        }
    }
    out
}

/// S1: убран `drop` непростого значения.
fn drop_removed(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    match stmt(m, a) {
        Stmt::Drop(p) if owned_type(m, sc, p) => {
            let mut s = m.clone();
            block_at(&mut s, a).stmts.remove(a.stmt);
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S2: `move` непростого значения стал `copy`.
fn move_to_copy(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    each_operand(m, a, &|o| match o {
        Operand::Move(p) if owned_type(m, sc, p) => Some(Operand::Copy(p.clone())),
        _ => None,
    })
}

/// S3: `copy` из параметра чтения или `mut` стал `move`.
fn copy_to_move_from_param(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    each_operand(m, a, &|o| match o {
        Operand::Copy(p) if matches!(sc.modes.get(&p.base), Some(Mode::Read | Mode::Mut)) => {
            Some(Operand::Move(p.clone()))
        }
        _ => None,
    })
}

/// S4: из записанного состояния убрано непростое место.
fn record_loses_owned(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    each_record(m, a, &|r| {
        (0..r.held.len())
            .filter(|&k| owned_type(m, sc, &r.held[k]))
            .map(|k| {
                let mut r = r.clone();
                r.held.remove(k);
                r
            })
            .collect()
    })
}

/// S5: в записанное состояние добавлен повтор места или параметр чтения или `mut`.
fn record_gains(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    let mut params: Vec<&String> = sc
        .modes
        .iter()
        .filter(|(_, mode)| **mode != Mode::Take)
        .map(|(name, _)| name)
        .collect();
    params.sort();
    each_record(m, a, &|r| {
        let mut out = Vec::new();
        if let Some(first) = r.held.first() {
            let mut r = r.clone();
            r.held.push(first.clone());
            out.push(r);
        }
        if let Some(name) = params.first() {
            let mut r = r.clone();
            r.held.push(Place {
                base: name.to_string(),
                deref: false,
                path: Vec::new(),
            });
            out.push(r);
        }
        out
    })
}

/// S6: состояние после конструкции убрано, а где его не было — добавлено.
fn after_toggled(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::If { after, .. } | Stmt::Switch { after, .. } | Stmt::Loop { after, .. } => {
            *after = match after {
                Some(_) => None,
                None => Some(State::default()),
            };
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S7: инструкция добавлена после безусловного выхода.
fn dead_inserted(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let never = |name: &str| {
        m.decls.iter().any(|d| match d {
            Decl::Func(f) if f.name == name => match &f.result {
                Type::Named(n, _) => enum_decl(m, n).is_some_and(|e| e.variants.is_empty()),
                _ => false,
            },
            _ => false,
        })
    };
    let exits = match stmt(m, a) {
        Stmt::Return(_) | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Crash(_) => true,
        Stmt::Call { callee, .. } => callee.plain().is_some_and(never),
        Stmt::If { after, .. } | Stmt::Switch { after, .. } | Stmt::Loop { after, .. } => {
            after.is_none()
        }
        _ => false,
    };
    if !exits {
        return Vec::new();
    }
    let mut s = m.clone();
    block_at(&mut s, a)
        .stmts
        .insert(a.stmt + 1, Stmt::Crash("лишнее".to_string()));
    vec![s]
}

/// S8: у определения другой тип: `()`, а у определения `()` — `bool`.
fn define_retyped(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::Define { ty, .. } => {
            *ty = match ty {
                Type::Unit => Type::Scalar(Scalar::Bool),
                _ => Type::Unit,
            };
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S9: у операции другой тип: целое — `f64`, дробное — `i64`, `bool` и символ — `i64`.
fn op_retyped(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::Define {
            value: Rhs::Op { ty, .. },
            ..
        }
        | Stmt::Assign {
            value: Rhs::Op { ty, .. },
            ..
        } => {
            *ty = if ty.int_range().is_some() {
                Scalar::F64
            } else {
                Scalar::I64
            };
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S10: `break` или `continue` ведёт к циклу, которого нет.
fn label_lost(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::Break(l) | Stmt::Continue(l) => {
            *l = "Нигде".to_string();
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S11: у `switch` убран `else`, а где его не было — добавлен.
fn else_toggled(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::Switch { otherwise, .. } => {
            *otherwise = match otherwise {
                Some(_) => None,
                None => Some(Block::default()),
            };
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// S12: ветка `case` повторена; S17: у `switch` без `else` убрана ветка.
fn cases_spoiled(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let mut out = Vec::new();
    if let Stmt::Switch {
        cases, otherwise, ..
    } = stmt(m, a)
    {
        if !cases.is_empty() {
            let mut s = m.clone();
            if let Stmt::Switch { cases, .. } = stmt_at(&mut s, a) {
                let first = cases[0].clone();
                cases.push(first);
            }
            out.push(s);
        }
        if otherwise.is_none() {
            for k in 0..cases.len() {
                let mut s = m.clone();
                if let Stmt::Switch { cases, .. } = stmt_at(&mut s, a) {
                    cases.remove(k);
                }
                out.push(s);
            }
        }
    }
    out
}

/// S13: в аргументе вызова `borrow` стал `borrow mut` и наоборот.
fn borrow_flipped(m: &Module, a: &Addr, _: &Scope) -> Vec<Module> {
    let n = call_args_mut(&mut stmt(m, a).clone()).map_or(0, |args| args.len());
    let mut out = Vec::new();
    for j in 0..n {
        let mut s = m.clone();
        let args = call_args_mut(stmt_at(&mut s, a)).expect("вызов");
        args[j] = match &args[j] {
            Operand::Borrow(p) => Operand::BorrowMut(p.clone()),
            Operand::BorrowMut(p) => Operand::Borrow(p.clone()),
            _ => continue,
        };
        out.push(s);
    }
    out
}

/// S16: у функции с результатом не `()` убран последний `return`.
fn final_return_removed(m: &Module, a: &Addr, sc: &Scope) -> Vec<Module> {
    let last = decl_body(&m.decls[a.decl]).map_or(0, |b| b.stmts.len());
    match stmt(m, a) {
        Stmt::Return(_) if a.path.is_empty() && a.stmt + 1 == last && sc.result != Type::Unit => {
            let mut s = m.clone();
            block_at(&mut s, a).stmts.remove(a.stmt);
            vec![s]
        }
        _ => Vec::new(),
    }
}

const SPOILS: [(&str, Spoil); 14] = [
    ("убран drop непростого значения", drop_removed),
    ("move непростого значения стал copy", move_to_copy),
    ("copy из параметра стал move", copy_to_move_from_param),
    ("из состояния убрано непростое место", record_loses_owned),
    ("в состояние добавлен повтор или параметр", record_gains),
    ("состояние после убрано или добавлено", after_toggled),
    ("инструкция после выхода", dead_inserted),
    ("у определения другой тип", define_retyped),
    ("у операции другой тип", op_retyped),
    ("метка цикла, которого нет", label_lost),
    ("else убран или добавлен", else_toggled),
    ("ветка case повторена или убрана", cases_spoiled),
    ("borrow и borrow mut переставлены", borrow_flipped),
    ("убран последний return", final_return_removed),
];

fn decl_name(d: &Decl) -> String {
    match d {
        Decl::Func(f) => format!("функция {}", f.name),
        Decl::Test(t) => format!("тест «{}»", t.name),
        Decl::Struct(s) => s.name.clone(),
        Decl::Enum(e) => e.name.clone(),
        Decl::Interface(i) => format!("интерфейс {}", i.name),
        Decl::Impl(_) => "реализация".to_string(),
    }
}

// ───────── порчи корпуса со ссылками ─────────

fn var_place(name: &str) -> Place {
    Place {
        base: name.to_string(),
        deref: false,
        path: Vec::new(),
    }
}

/// Упоминает ли простая инструкция переменную: в операндах, местах и условии.
fn mentions(s: &Stmt, var: &str) -> bool {
    let mut places: Vec<Place> = Vec::new();
    let mut copy = s.clone();
    for o in operands_mut(&mut copy) {
        if let Operand::Copy(p) | Operand::Move(p) | Operand::Borrow(p) | Operand::BorrowMut(p) = o
        {
            places.push(p.clone());
        }
    }
    match s {
        Stmt::Assign { place, .. } | Stmt::Drop(place) => places.push(place.clone()),
        Stmt::Swap(a, b) => places.extend([a.clone(), b.clone()]),
        Stmt::If { cond, .. } => places.push(cond.clone()),
        Stmt::End(r) => places.push(var_place(r)),
        _ => {}
    }
    places.iter().any(|p| {
        p.base == var
            || p.path
                .iter()
                .any(|seg| matches!(seg, Seg::Elem(Index::Var(v)) if v == var))
    })
}

/// Определение переменной-ссылки заёмом: имя, заимствование и место.
fn loan_definition(s: &Stmt) -> Option<(&str, bool, &Place)> {
    match s {
        Stmt::Define {
            name,
            value: Rhs::Use(Operand::Borrow(p)),
            ..
        } => Some((name, false, p)),
        Stmt::Define {
            name,
            value: Rhs::Use(Operand::BorrowMut(p)),
            ..
        } => Some((name, true, p)),
        Stmt::Assign {
            place,
            value: Rhs::Use(Operand::Borrow(p)),
        } if place.path.is_empty() && !place.deref => Some((&place.base, false, p)),
        Stmt::Assign {
            place,
            value: Rhs::Use(Operand::BorrowMut(p)),
        } if place.path.is_empty() && !place.deref => Some((&place.base, true, p)),
        _ => None,
    }
}

/// R1: убран `end`.
fn end_removed(m: &Module, a: &Addr) -> Vec<Module> {
    match stmt(m, a) {
        Stmt::End(_) => {
            let mut s = m.clone();
            block_at(&mut s, a).stmts.remove(a.stmt);
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// R2: `end` повторён.
fn end_repeated(m: &Module, a: &Addr) -> Vec<Module> {
    match stmt(m, a) {
        Stmt::End(r) => {
            let mut s = m.clone();
            block_at(&mut s, a)
                .stmts
                .insert(a.stmt + 1, Stmt::End(r.clone()));
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// R3: `end` перенесён перед предыдущей инструкцией, которая пользуется держателем.
fn end_before_use(m: &Module, a: &Addr) -> Vec<Module> {
    let r = match stmt(m, a) {
        Stmt::End(r) => r.clone(),
        _ => return Vec::new(),
    };
    if a.stmt == 0 {
        return Vec::new();
    }
    let prev = Addr {
        decl: a.decl,
        path: a.path.clone(),
        stmt: a.stmt - 1,
    };
    if !mentions(stmt(m, &prev), &r) || !sub_blocks(stmt(m, &prev)).is_empty() {
        return Vec::new();
    }
    let mut s = m.clone();
    block_at(&mut s, a).stmts.swap(a.stmt - 1, a.stmt);
    vec![s]
}

/// R4: из записанного состояния убран заём.
fn record_loses_loan(m: &Module, a: &Addr) -> Vec<Module> {
    each_record(m, a, &|r| {
        (0..r.loans.len())
            .map(|k| {
                let mut r = r.clone();
                r.loans.remove(k);
                r
            })
            .collect()
    })
}

/// R5: в записанное состояние добавлен повтор займа или заём, которого нет.
fn record_gains_loan(m: &Module, a: &Addr) -> Vec<Module> {
    each_record(m, a, &|r| {
        let mut out = Vec::new();
        if let Some(first) = r.loans.first() {
            let mut twice = r.clone();
            twice.loans.push(first.clone());
            out.push(twice);
            let mut extra = r.clone();
            extra.loans.push(Loan {
                name: "лишний".to_string(),
                place: first.place.clone(),
                mutable: false,
            });
            out.push(extra);
        }
        out
    })
}

/// R6: у займа в записанном состоянии другой вид.
fn record_flips_loan(m: &Module, a: &Addr) -> Vec<Module> {
    each_record(m, a, &|r| {
        (0..r.loans.len())
            .map(|k| {
                let mut r = r.clone();
                r.loans[k].mutable = !r.loans[k].mutable;
                r
            })
            .collect()
    })
}

/// R7: в начале займа `borrow` стал `borrow mut` и наоборот.
fn loan_kind_flipped(m: &Module, a: &Addr) -> Vec<Module> {
    if loan_definition(stmt(m, a)).is_none() {
        return Vec::new();
    }
    let mut s = m.clone();
    match stmt_at(&mut s, a) {
        Stmt::Define { value, .. } | Stmt::Assign { value, .. } => {
            *value = match value {
                Rhs::Use(Operand::Borrow(p)) => Rhs::Use(Operand::BorrowMut(p.clone())),
                Rhs::Use(Operand::BorrowMut(p)) => Rhs::Use(Operand::Borrow(p.clone())),
                _ => return Vec::new(),
            };
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// R8: место займа сразу после его начала меняют через `swap` с самим собой — пишут при живом
/// займе мимо его ссылки.
fn owner_swapped_under_loan(m: &Module, a: &Addr) -> Vec<Module> {
    let place = match loan_definition(stmt(m, a)) {
        Some((_, _, p)) if !p.deref => p.clone(),
        _ => return Vec::new(),
    };
    let mut s = m.clone();
    block_at(&mut s, a)
        .stmts
        .insert(a.stmt + 1, Stmt::Swap(place.clone(), place));
    vec![s]
}

/// R9: родитель кончился сразу после начала перезайма.
fn parent_ended_first(m: &Module, a: &Addr) -> Vec<Module> {
    let parent = match loan_definition(stmt(m, a)) {
        Some((_, _, p)) if p.deref => p.base.clone(),
        _ => return Vec::new(),
    };
    let mut s = m.clone();
    block_at(&mut s, a)
        .stmts
        .insert(a.stmt + 1, Stmt::End(parent));
    vec![s]
}

/// Порча корпуса со ссылками: испорченные копии модуля для инструкции.
type BorrowSpoil = fn(&Module, &Addr) -> Vec<Module>;

/// Порчи раздела 5 плана по одной отметке или инструкции и сообщения, с которыми проверщик их
/// отвергает: убранный `end` всплывает там, где заём мешает, — при обращении к месту, в
/// слиянии, у нового займа с тем же именем или к `return`.
const BORROW_SPOILS_OF_CORPUS: [(&str, BorrowSpoil, &[&str]); 9] = [
    (
        "убран end",
        end_removed,
        &[
            "под живым",
            "жив, а записанное состояние его не называет",
            "не кончен",
            "ещё жив",
            "других держателей у него нет",
            "жив перезаём",
        ],
    ),
    ("end повторён", end_repeated, &["уже кончился"]),
    (
        "end перед использованием держателя",
        end_before_use,
        &["кончился", "не держит ссылки", "жив перезаём"],
    ),
    (
        "из состояния убран заём",
        record_loses_loan,
        &[
            "жив, а записанное состояние его не называет",
            "а его в состоянии нет",
        ],
    ),
    (
        "в состояние добавлен заём",
        record_gains_loan,
        &["повторён", "а он не жив"],
    ),
    (
        "у займа в состоянии другой вид",
        record_flips_loan,
        &[
            "изменяемый, а записан для чтения",
            "для чтения, а записан изменяемый",
        ],
    ),
    (
        "borrow и borrow mut займа переставлены",
        loan_kind_flipped,
        &["заимствование даёт"],
    ),
    (
        "место займа переписано при живом займе",
        owner_swapped_under_loan,
        &["под живым", "параметр для чтения"],
    ),
    (
        "родитель кончился раньше перезайма",
        parent_ended_first,
        &["жив перезаём"],
    ),
];

/// Порчи раздела 5 — на корпусе со ссылками и на самих функциях опыта.
#[test]
fn every_borrow_spoil_of_the_corpus_is_rejected() {
    let mut counts = [0usize; BORROW_SPOILS_OF_CORPUS.len()];
    for m in [module(REFS), module(BORROWS)] {
        assert_eq!(verify(&m), Ok(()));
        spoil_borrows(&m, &mut counts);
    }
    for (k, (what, _, _)) in BORROW_SPOILS_OF_CORPUS.iter().enumerate() {
        assert!(counts[k] > 0, "порча «{}» ни разу не применена", what);
    }
}

fn spoil_borrows(m: &Module, counts: &mut [usize]) {
    for a in addrs(m) {
        for (k, (what, spoil, fragments)) in BORROW_SPOILS_OF_CORPUS.iter().enumerate() {
            for s in spoil(m, &a) {
                counts[k] += 1;
                match verify(&s) {
                    Err(e) if fragments.iter().any(|f| e.message.contains(f)) => {}
                    other => panic!(
                        "порча «{}» в {}, {:?}: ожидался отказ с одним из {:?}, а вышло {:?}",
                        what,
                        decl_name(&m.decls[a.decl]),
                        a,
                        fragments,
                        other
                    ),
                }
            }
        }
    }
}

#[test]
fn every_single_spoil_is_rejected() {
    let mut counts = vec![0usize; SPOILS.len()];
    for (name, m) in corpus() {
        assert_eq!(verify(&m), Ok(()), "{}", name);
        for a in addrs(&m) {
            let sc = scope(&m.decls[a.decl]);
            for (k, (what, spoil)) in SPOILS.iter().enumerate() {
                for s in spoil(&m, &a, &sc) {
                    counts[k] += 1;
                    assert!(
                        verify(&s).is_err(),
                        "{}: порча «{}» принята: {}, {:?}\n{}",
                        name,
                        what,
                        decl_name(&m.decls[a.decl]),
                        a,
                        ir_text::print(&s)
                    );
                }
            }
        }
    }
    for (k, (what, _)) in SPOILS.iter().enumerate() {
        assert!(counts[k] > 0, "порча «{}» ни разу не применена", what);
    }
}
