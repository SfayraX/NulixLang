//! Проверщик обобщённого IR: интерфейсы, реализации, требования (`spec/core-interfaces.md`,
//! разделы 3–5).
//!
//! У каждого правила — правильная программа и её порчи: одна замена в тексте, после которой
//! проверщик отвергает модуль в названном месте и с названным сообщением. Программу без порчи он
//! принимает, а интерпретатор исполняет, — значит, порча отвергнута за свою ошибку. Чего текстом
//! не записать, портится в прочитанном модуле. Отдельно — принимается то, что отвергать нельзя.

use nulixc::interp::{self, Limits, Stop};
use nulixc::ir::*;
use nulixc::ir_text::{self, parse};
use nulixc::verify::{verify, verify_prelude, verify_with_steps, VerifyError};

// ───────── помощники ─────────

#[track_caller]
fn module(text: &str) -> Module {
    let text = format!("ir 1\n\n{}\n", text.trim());
    match parse(&text) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}\n{}", e.line, e.message, text),
    }
}

/// Модуль принят, переживает запись и чтение, а его тесты проходят.
#[track_caller]
fn accepted(text: &str) {
    let m = module(text);
    if let Err(e) = verify(&m) {
        panic!("отвергнут: {}: {}\n{}", e.at, e.message, text);
    }
    assert_eq!(parse(&ir_text::print(&m)).as_ref(), Ok(&m), "{}", text);
    match interp::run_tests(&m, Limits::default()) {
        Ok(results) => {
            for r in results {
                assert_eq!(r.stop, None, "тест «{}»\n{}", r.name, text);
            }
        }
        Err(stop) => panic!("модуль не исполняется: {:?}\n{}", stop, text),
    }
}

#[track_caller]
fn rejected_module(m: &Module, at: &str, message: &str, shown: &str) {
    let verdict = verify(m);
    if m.decls.len() < 100 {
        assert_eq!(verify(m), verdict, "отказ зависит от запуска\n{}", shown);
    }
    match verdict {
        Err(VerifyError { at: a, message: e }) if a.contains(at) && e.contains(message) => {}
        other => panic!(
            "{}\nожидался отказ «{}: {}», а вышло {:?}",
            shown, at, message, other
        ),
    }
}

#[track_caller]
fn rejected(text: &str, at: &str, message: &str) {
    rejected_module(&module(text), at, message, text);
}

/// Порча: что заменить, на что, где отказ и какой.
type Spoil = (&'static str, &'static str, &'static str, &'static str);

/// Программа принята, а с каждой заменой отвергнута. Заменяется первое вхождение, и оно есть.
#[track_caller]
fn spoils(base: &str, cases: &[Spoil]) {
    accepted(base);
    for (from, to, at, message) in cases {
        assert!(base.contains(from), "нет текста для порчи: {}", from);
        let text = base.replacen(from, to, 1);
        let shown = format!("{}\n——— {}  →  {}", text, from, to);
        rejected_module(&module(&text), at, message, &shown);
    }
}

// ───────── прелюдия ─────────

#[test]
fn prelude_is_accepted_and_is_the_only_owner_of_its_names() {
    let prelude = ir_text::prelude().expect("прелюдия читается");
    assert_eq!(verify_prelude(prelude), Ok(()));
    // как программа она объявляет чужие имена
    rejected_module(
        prelude,
        "модуль",
        "std.Copy: имя прелюдии объявляет только прелюдия",
        "",
    );
    // а прелюдия без `std.` — не прелюдия
    let m = module("struct P { }");
    assert!(
        matches!(verify_prelude(&m), Err(e) if e.message.contains("в прелюдии имена начинаются с std."))
    );
    let empty = module("");
    assert!(
        matches!(verify_prelude(&empty), Err(e) if e.message.contains("в прелюдии нет интерфейса std.Copy"))
    );
    // порча прелюдии видна
    let mut spoiled = prelude.clone();
    let at = spoiled.decls.iter().position(
        |d| matches!(d, Decl::Impl(i) if i.for_type == Type::Named("std.Order".to_string(), Vec::new())),
    );
    spoiled.decls.remove(at.expect("Copy у Order"));
    assert!(
        matches!(verify_prelude(&spoiled), Err(e) if e.message.contains("std.Order не простой")),
        "без Copy у Order методы cmp не копируют итог"
    );
}

#[test]
fn builtin_rules_belong_to_the_language() {
    // правило для кортежей, массивов и скаляров встроено, и реализация дала бы второй ответ
    let prelude = ir_text::prelude().expect("прелюдия читается");
    for (text, at) in [
        ("impl std.Copy for i64 { }", "реализация std.Copy для i64"),
        (
            "impl[T: std.Copy] std.Copy for (T, T) { }",
            "реализация std.Copy для (T, T)",
        ),
        (
            "impl[T: std.Eq] std.Eq for Array[T, 2] {\n  func eq(self: Self, other: Self) -> bool {\n    return const true\n  }\n}",
            "реализация std.Eq для Array[T, 2]",
        ),
    ] {
        let mut m = prelude.clone();
        m.decls.extend(module(text).decls);
        match verify_prelude(&m) {
            Err(e) => assert!(
                e.at.contains(at) && e.message.contains("правило встроено"),
                "{:?}",
                e
            ),
            Ok(()) => panic!("принято: {}", text),
        }
    }
    // пункт (X as I).m не несёт аргументов обобщения метода
    let mut m = prelude.clone();
    m.decls
        .extend(module("interface `std.Show` {\n  func show[T](self: Self)\n}").decls);
    if let Some(Decl::Interface(i)) = m.decls.last_mut() {
        assert_eq!(i.name, "std.Show");
    }
    assert!(
        matches!(verify_prelude(&m), Err(e) if e.message.contains("у метода языкового интерфейса нет параметров обобщения"))
    );
}

/// Какие типы без объявлений программы простые, сравнимы и упорядочены (9.18, 9.19, 10.2; план,
/// раздел 3).
#[test]
fn language_interfaces_of_builtin_types() {
    let table = [
        ("i8", [true, true, true]),
        ("i16", [true, true, true]),
        ("i32", [true, true, true]),
        ("i64", [true, true, true]),
        ("u8", [true, true, true]),
        ("u16", [true, true, true]),
        ("u32", [true, true, true]),
        ("u64", [true, true, true]),
        ("char", [true, true, true]),
        ("bool", [true, true, false]),
        ("f32", [true, false, false]),
        ("f64", [true, false, false]),
        ("()", [true, false, false]),
        ("(i64, char)", [true, true, true]),
        ("(i64, (u8, bool))", [true, true, false]),
        ("(i64, ())", [true, false, false]),
        ("Array[(u8, u8), 2]", [true, true, true]),
        ("Array[f64, 0]", [true, false, false]),
        ("std.Order", [true, false, false]),
        ("std.Option[i64]", [true, false, false]),
        ("std.Result[i64, P]", [false, false, false]),
        ("P", [false, false, false]),
        ("(i64, P)", [false, false, false]),
        ("Array[P, 0]", [false, false, false]),
    ];
    for (ty, implements) in table {
        for (iface, yes) in ["std.Copy", "std.Eq", "std.Ord"].iter().zip(implements) {
            let text = format!(
                "struct P {{ }}\n\nfunc f[T: {iface}]() {{ }}\n\ntest \"t\" {{\n  call f[{ty}]()\n}}"
            );
            if yes {
                accepted(&text);
            } else {
                let message = format!("ограничение T: {iface} не выполнено для {ty} (E0277)");
                rejected(&text, "тест «t» › 1", &message);
            }
        }
    }
}

// ───────── правило 1: объявления ─────────

const DECLS: &str = "
struct Tok { id: i64 }

struct Pair[T] { a: T, b: T }

struct Two[A, B: std.Copy] { a: A, b: B }

struct Router[uses E, uses F without (suspend, fs)] { hits: u64 }

enum Tree[T] { Leaf, Node(l: T, r: Pair[T]), One(Array[T, 2]) }

interface Base { }

interface Conv[X] {
  func to(self: Self) -> X
}

interface Shape: Base and Conv[i64] {
  func area(self: Self) -> i64
  func scaled[N: std.Copy](self: Self, by: N) -> (i64, N) uses (crash) {
    t0: i64 = call (Self as Shape).area(borrow self)
    t1: (i64, N) = tuple(copy t0, copy by)
    return copy t1
  }
}

func id[T, uses E](x: T take) -> T uses (E) {
  return move x
}
";

#[test]
fn declarations_are_checked() {
    spoils(
        DECLS,
        &[
            // параметры не повторяются — и среди параметров снаружи
            (
                "struct Two[A, B: std.Copy]",
                "struct Two[A, A: std.Copy]",
                "запись Two",
                "параметр обобщения A повторён",
            ),
            (
                "func id[T, uses E]",
                "func id[T, uses T]",
                "функция id",
                "параметр обобщения T повторён",
            ),
            (
                "interface Conv[X] {\n  func to(",
                "interface Conv[X] {\n  func to[X](",
                "интерфейс Conv, метод to",
                "параметр обобщения X повторён",
            ),
            // и не названы как тип или интерфейс
            (
                "struct Pair[T] { a: T, b: T }",
                "struct Pair[Tok] { a: Tok, b: Tok }",
                "запись Pair",
                "параметр типа Tok назван как объявленный тип или интерфейс",
            ),
            (
                "func id[T,",
                "func id[Base,",
                "функция id",
                "параметр типа Base назван как объявленный тип или интерфейс",
            ),
            // ограничения называют интерфейсы с верным числом и видом аргументов
            (
                "B: std.Copy]",
                "B: Nope]",
                "запись Two",
                "параметр B: нет интерфейса Nope",
            ),
            (
                "B: std.Copy]",
                "B: Tok]",
                "запись Two",
                "параметр B: нет интерфейса Tok",
            ),
            (
                "B: std.Copy]",
                "B: Conv]",
                "запись Two",
                "интерфейс Conv: аргументов обобщения 0, а параметров 1",
            ),
            (
                "B: std.Copy]",
                "B: Conv[uses (fs)]]",
                "запись Two",
                "X — параметр типа, а аргумент — набор требований",
            ),
            (
                "Pair[T]), One",
                "Pair[uses (fs)]), One",
                "перечисление Tree, вариант Node",
                "поле r: тип Pair[uses (fs)]: T — параметр типа, а аргумент — набор требований",
            ),
            (
                "Pair[T]), One",
                "Pair[T, T]), One",
                "перечисление Tree, вариант Node",
                "аргументов обобщения 2, а параметров 1",
            ),
            (
                "One(Array[T, 2])",
                "One(Router[uses (), T])",
                "перечисление Tree",
                "вариант One: тип Router[uses (), T]: F — переменная требований, а аргумент — тип",
            ),
            // интерфейсы не требуют друг друга по кругу
            (
                "interface Base { }",
                "interface Base: Shape { }",
                "интерфейс",
                "требует сам себя",
            ),
            (
                "interface Base { }",
                "interface Base: Base { }",
                "интерфейс Base",
                "интерфейс Base требует сам себя",
            ),
            (
                "interface Shape: Base and",
                "interface Shape: Nope and",
                "интерфейс Shape",
                "требуемый интерфейс: нет интерфейса Nope",
            ),
            // методы не повторяются
            (
                "func area(self: Self) -> i64\n",
                "func area(self: Self) -> i64\n  func area(self: Self)\n",
                "интерфейс Shape, метод area",
                "метод area повторён",
            ),
            // имена типов и интерфейсов — в одной области
            (
                "interface Base { }",
                "interface Base { }\n\ninterface Base { }",
                "модуль",
                "интерфейс Base объявлен дважды",
            ),
            (
                "struct Tok { id: i64 }",
                "struct Tok { id: i64 }\n\nstruct Base { }",
                "модуль",
                "Base — имя и типа, и интерфейса",
            ),
            (
                "struct Tok {",
                "struct std.Tok {",
                "модуль",
                "std.Tok: имя прелюдии объявляет только прелюдия",
            ),
            // параметр типа без полей (E0392) и тип внутри самого себя (E0072)
            (
                "struct Two[A, B: std.Copy] { a: A, b: B }",
                "struct Two[A, B: std.Copy] { a: A }",
                "запись Two",
                "параметр B не встречается в полях (E0392)",
            ),
            (
                "One(Array[T, 2])",
                "One(std.Option[Tree[T]])",
                "тип",
                "содержит сам себя без косвенности",
            ),
            (
                "enum Tree[T] { Leaf, Node(l: T, r: Pair[T]), One(Array[T, 2]) }",
                "enum Tree[T] { Leaf, Node(l: T, r: Pair[Tree[(T, T)]]), One(Array[T, 2]) }",
                "тип Tree",
                "содержит сам себя без косвенности",
            ),
            // Self — только в интерфейсе и реализации
            (
                "struct Tok { id: i64 }",
                "struct Tok { id: Self }",
                "запись Tok",
                "поле id: Self вне интерфейса и реализации",
            ),
            (
                "func id[T, uses E](x: T take) -> T",
                "func id[T, uses E](x: T take, y: Self) -> T",
                "функция id",
                "параметр y: Self вне интерфейса и реализации",
            ),
            // ссылок опыта шага 3 в обобщённом коде нет
            (
                "func area(self: Self) -> i64",
                "func area(self: Self) -> ref(self) i64",
                "интерфейс Shape, метод area",
                "ссылки опыта шага 3 в обобщённом коде и в интерфейсах — шаг 5",
            ),
            (
                "  return move x\n",
                "  r: ref T = borrow x\n  end r\n  return move x\n",
                "функция id › 1",
                "ссылки опыта шага 3 в обобщённом коде и в интерфейсах — шаг 5",
            ),
            // Drop придёт в части 6
            (
                "B: std.Copy]",
                "B: std.Drop]",
                "запись Two",
                "std.Drop — шаг 4, часть 6",
            ),
        ],
    );
}

/// Ограничения и запреты параметров проверяются у каждого записанного типа, где бы он ни стоял и
/// как глубоко ни был вложен (E0277).
#[test]
fn types_are_well_formed_wherever_they_are_written() {
    // `ТИП` — место типа; рядом — где отказ
    let places = [
        ("struct A { x: ТИП }", "запись A"),
        ("enum A { No, One(ТИП) }", "перечисление A"),
        ("enum A { No, Two(a: i64, b: ТИП) }", "перечисление A"),
        ("struct A[T: J[ТИП]] { x: T }", "запись A"),
        ("enum A[T: J[ТИП]] { One(T) }", "перечисление A"),
        ("func f(x: ТИП) { }", "функция f"),
        ("func f() -> ТИП {\n  loop L0 [held:] { }\n}", "функция f"),
        ("func f[T: J[ТИП]]() { }", "функция f"),
        ("func f[T: std.From[ТИП] uses ()]() { }", "функция f"),
        ("interface A[X: J[ТИП]] { }", "интерфейс A"),
        ("interface A: J[ТИП] { }", "интерфейс A"),
        (
            "interface A {\n  func m(self: Self, x: ТИП)\n}",
            "интерфейс A, метод m",
        ),
        (
            "interface A {\n  func m[T: J[ТИП]](self: Self)\n}",
            "интерфейс A, метод m",
        ),
        ("impl[T: J[ТИП]] M for W[T] { }", "реализация M для W[T]"),
        ("impl M for ТИП { }", "реализация M для"),
        ("impl J[ТИП] for S { }", "реализация J["),
        (
            "impl S {\n  func own(self: S, x: ТИП) { }\n}",
            "собственные методы S, метод own",
        ),
        ("test \"t\" {\n  local x: ТИП\n}", "тест «t» › 1"),
        (
            "test \"t\" {\n  x: std.Option[ТИП] = make std.Option[ТИП].None\n  drop x\n}",
            "тест «t» › 1",
        ),
        (
            "func f[T]() { }\n\ntest \"t\" {\n  call f[ТИП]()\n}",
            "тест «t» › 1",
        ),
        (
            "impl[T] W[T] {\n  func zero() { }\n}\n\ntest \"t\" {\n  call (W[ТИП]).zero()\n}",
            "тест «t» › 1",
        ),
        (
            "interface Z {\n  func zero[T]()\n}\n\nimpl[X] Z for X {\n  func zero[T]() { }\n}\n\ntest \"t\" {\n  call (ТИП as Z).zero[i64]()\n  call (i64 as Z).zero[i64]()\n}",
            "тест «t» › 1",
        ),
        (
            "interface Z {\n  func zero[T]()\n}\n\nimpl[X] Z for X {\n  func zero[T]() { }\n}\n\ntest \"t\" {\n  call (i64 as Z).zero[ТИП]()\n}",
            "тест «t» › 1",
        ),
        (
            "interface Z[X] {\n  func zero()\n}\n\nimpl[X] Z[X] for S {\n  func zero() { }\n}\n\ntest \"t\" {\n  call (S as Z[ТИП]).zero()\n}",
            "тест «t» › 1",
        ),
    ];
    let decls = "struct P[T: std.Eq] { x: T }\n\nstruct R[uses E without (suspend)] { x: i64 }\n\nstruct W[T] { x: T }\n\nstruct S { }\n\ninterface J[X] { }\n\ninterface M { }\n\n";
    let bound = "тип P[f64]: ограничение T: std.Eq не выполнено для f64 (E0277)";
    let banned = "тип R[uses (suspend)]: uses (suspend) для E: suspend встречает запрет suspend";
    let types = [
        ("P[i64]", "P[f64]", bound),
        ("(i64, W[P[i64]])", "(i64, W[P[f64]])", bound),
        ("R[uses (log)]", "R[uses (suspend)]", banned),
        ("W[R[uses (log)]]", "W[R[uses (suspend)]]", banned),
    ];
    for (place, at) in places {
        for (good, bad, message) in types {
            // свой заголовок реализации — только у типа программы
            if place.starts_with("impl M for") && good.starts_with('(') {
                continue;
            }
            accepted(&format!("{}{}", decls, place.replace("ТИП", good)));
            rejected(
                &format!("{}{}", decls, place.replace("ТИП", bad)),
                at,
                message,
            );
        }
    }
    // так же — параметры интерфейса, у которых есть свои ограничения
    let places = [
        ("func f[T: K[ТИП]]() { }", "функция f"),
        ("interface A: K[ТИП] { }", "интерфейс A"),
        ("impl K[ТИП] for S { }", "реализация K["),
        (
            "interface Z[X: std.Eq] {\n  func zero()\n}\n\nimpl[X: std.Eq] Z[X] for S {\n  func zero() { }\n}\n\ntest \"t\" {\n  call (S as Z[ТИП]).zero()\n}",
            "тест «t» › 1",
        ),
    ];
    let decls = "struct S { }\n\ninterface K[X: std.Eq] { }\n\n";
    for (place, at) in places {
        accepted(&format!("{}{}", decls, place.replace("ТИП", "i64")));
        rejected(
            &format!("{}{}", decls, place.replace("ТИП", "f64")),
            at,
            "[f64]: ограничение X: std.Eq не выполнено для f64 (E0277)",
        );
    }
    // пункт `(T as I).m` — только у языковых интерфейсов, поэтому проверяется на прелюдии
    let prelude = include_str!("../src/prelude.ir");
    let item = |ty: &str| {
        let text = format!("{}\nstruct std.P[T: std.Eq] {{ x: T }}\n\ninterface std.L[X] {{\n  func l()\n}}\n\nimpl[X, T] std.L[X] for T {{\n  func l() {{ }}\n}}\n\nfunc f[T]() uses ((T as std.L[{}]).l) {{ }}\n", prelude, ty);
        verify_prelude(&parse(&text).expect("прелюдия читается"))
    };
    assert_eq!(item("std.P[i64]"), Ok(()));
    match item("std.P[f64]") {
        Err(e) if e.at == "функция f" && e.message.contains("ограничение T: std.Eq") =>
            {}
        r => panic!("{:?}", r),
    }
}

/// Чего текстом не записать: имена не по области видимости и тело у метода без реализации по
/// умолчанию. Собранный модуль с таким обязан отвергаться: текст прочитался бы другим модулем.
#[test]
fn what_text_cannot_express_is_rejected() {
    type Change = fn(&mut Module);
    fn func(m: &mut Module) -> &mut Func {
        match m.decls.last_mut() {
            Some(Decl::Func(f)) => f,
            _ => panic!("последней стоит функция"),
        }
    }
    fn iface(m: &mut Module) -> &mut InterfaceDecl {
        match &mut m.decls[0] {
            Decl::Interface(i) => i,
            _ => panic!("первым стоит интерфейс"),
        }
    }
    let base = module(
        "interface I {\n  func m(self: Self)\n}\n\nfunc f[T: I, uses E](x: T) uses (E, fs) { }",
    );
    assert_eq!(verify(&base), Ok(()));
    let cases: Vec<(&str, Change)> = vec![
        (
            "параметр типа U вне своего обобщения",
            |m| func(m).params[0].ty = Type::Param("U".to_string()),
        ),
        // переменная требований в месте типа
        (
            "параметр типа E вне своего обобщения",
            |m| func(m).params[0].ty = Type::Param("E".to_string()),
        ),
        ("нет типа T", |m| {
            func(m).params[0].ty = Type::Named("T".to_string(), Vec::new())
        }),
        ("нет переменной требований F", |m| {
            func(m).uses[0] = Req::Var("F".to_string())
        }),
        ("нет переменной требований T", |m| {
            func(m).uses[0] = Req::Var("T".to_string())
        }),
        (
            "E — и служба, и переменная требований",
            |m| func(m).uses[1] = Req::Name("E".to_string()),
        ),
        (
            "требование \"\": имя нельзя записать текстом IR",
            |m| func(m).uses[1] = Req::Name(String::new()),
        ),
        (
            "параметр обобщения \"\": имя нельзя записать",
            |m| {
                if let Generic::Type { name, .. } = &mut func(m).generics[0] {
                    name.clear();
                }
            },
        ),
        (
            "параметр обобщения std.T назван именем прелюдии",
            |m| {
                if let Generic::Type { name, .. } = &mut func(m).generics[0] {
                    *name = "std.T".to_string();
                }
            },
        ),
        (
            "интерфейс \"a`b\": имя нельзя записать",
            |m| iface(m).name = "a`b".to_string(),
        ),
        (
            "метод \"\": имя нельзя записать",
            |m| iface(m).methods[0].func.name.clear(),
        ),
        (
            "у метода без реализации по умолчанию есть тело",
            |m| iface(m).methods[0].func.body.stmts = vec![Stmt::Return(None)],
        ),
    ];
    for (message, change) in cases {
        let mut m = base.clone();
        change(&mut m);
        assert_ne!(m, base, "{}: порча не применилась", message);
        rejected_module(&m, "", message, message);
        assert_ne!(parse(&ir_text::print(&m)).ok(), Some(m), "{}", message);
    }
    // необычные, но записываемые имена принимаются
    accepted("interface `два слова` {\n  func `a.b`(self: Self)\n}\n\nfunc f[`i64`: `два слова`, uses `crash`](x: `i64`) uses (`crash`) { }");
    // `std.x` у функции — составное имя шага 2: метод `x` типа `std`
    accepted("struct `std` { }\n\nfunc `std`.x(s: `std`) { }\n\ntest \"t\" {\n  s: `std` = make `std`()\n  call `std`.x(borrow s)\n  drop s\n}");
}

// ───────── правило 2: реализации ─────────

const IMPLS: &str = "
struct P { x: i64 }

struct Pair[T] { a: T, b: T }

struct Router[uses E] { hits: u64 }

interface Base { }

interface Shape: Base {
  func area(self: Self, k: i64) -> i64
  func twice(self: Self, k: i64) -> i64 uses (crash) {
    t0: i64 = call (Self as Shape).area(borrow self, copy k)
    t1: i64 = add.i64(copy t0, copy t0)
    return copy t1
  }
}

interface Into[X] {
  func into(self: Self take) -> X
  func with[Y: std.Copy, uses E without (net)](self: Self mut, y: Y) -> (Y, Y) uses (E)
}

impl std.Copy for P { }

impl Base for P { }

impl Shape for P {
  func area(self: P, k: i64) -> i64 uses (crash) {
    t0: i64 = mul.i64(copy self.x, copy k)
    return copy t0
  }
}

impl[T] Into[(T, T)] for Pair[T] {
  func into(self: Self take) -> (T, T) {
    t0: T = move self.a
    t1: T = move self.b
    t2: (T, T) = tuple(move t0, move t1)
    return move t2
  }
  func with[Z: std.Copy, uses F without (net)](self: Pair[T] mut, y: Z) -> (Z, Z) uses (F) {
    swap self.a, self.b
    t0: (Z, Z) = tuple(copy y, copy y)
    return copy t0
  }
}

impl[uses E] Base for Router[uses (E)] { }

impl[T] Pair[T] {
  func first(self: Self take) -> T {
    t0: T = move self.a
    drop self
    return move t0
  }
}

impl Pair[i64] {
  func sum(self: Pair[i64]) -> i64 uses (crash) {
    t0: i64 = add.i64(copy self.a, copy self.b)
    return copy t0
  }
}

test \"t\" {
  p: P = make P(x: const 3)
  t0: i64 = call (P as Shape).twice(copy p, const 2)
  t1: bool = eq.i64(copy t0, const 12)
  if t1 { } else {
    crash \"twice\"
  } [held:]
  q: Pair[i64] = make Pair[i64](a: const 1, b: const 2)
  t2: (u8, u8) = call (Pair[i64] as Into[(i64, i64)]).with[u8, uses (fs)](borrow mut q, const 7)
  t3: i64 = call (Pair[i64]).first(move q)
  t4: bool = eq.i64(copy t3, const 2)
  if t4 { } else {
    crash \"with\"
  } [held:]
}
";

#[test]
fn impls_are_checked() {
    spoils(
        IMPLS,
        &[
            // кто вправе писать (решение 2)
            (
                "impl Base for P { }",
                "impl std.Eq for i64 {\n  func eq(self: i64, other: i64) -> bool {\n    return const true\n  }\n}",
                "реализация std.Eq для i64",
                "реализацию пишет пакет интерфейса или пакет типа, а здесь оба чужие (решение 2 плана, E0117)",
            ),
            (
                "impl Base for P { }",
                "impl[T: Base] std.Copy for T { }",
                "реализация std.Copy для T",
                "оба чужие",
            ),
            (
                "impl Base for P { }",
                "impl std.From[P] for std.Option[P] {\n  func from(value: P take) -> Self {\n    t0: std.Option[P] = make std.Option[P].Some(copy value)\n    return move t0\n  }\n}",
                "реализация std.From[P] для std.Option[P]",
                "оба чужие",
            ),
            (
                "impl Pair[i64] {",
                "impl std.Order {\n  func nope(self: Self) { }\n}\n\nimpl Pair[i64] {",
                "собственные методы std.Order",
                "собственные методы пишут только у типов своего пакета",
            ),
            (
                "impl Pair[i64] {",
                "impl i64 { }\n\nimpl Pair[i64] {",
                "собственные методы i64",
                "собственные методы пишут только у типов своего пакета",
            ),
            (
                "impl Pair[i64] {",
                "impl[T] T { }\n\nimpl Pair[i64] {",
                "собственные методы T",
                "собственные методы пишут только у типов своего пакета",
            ),
            // ограничения параметров реализации называют интерфейсы, запреты — требования
            (
                "impl[uses E] Base for Router[uses (E)] { }",
                "impl[uses E, T: Nope] Base for (Router[uses (E)], T) { }",
                "реализация Base для (Router[uses (E)], T)",
                "параметр T: нет интерфейса Nope",
            ),
            (
                "impl[uses E] Base for Router[uses (E)] { }",
                "impl[uses E without ((P as std.Eq).eq)] Base for Router[uses (E)] { }",
                "реализация Base для Router[uses (E)]",
                "параметр E: (P as std.Eq).eq: требования метода пишут только в uses и without функции",
            ),
            // пересечения — по заголовкам, без учёта ограничений (E0119)
            (
                "impl Base for P { }",
                "impl Base for P { }\n\nimpl Base for P { }",
                "реализация Base для P",
                "пересекается с прежней: реализация Base для P (E0119)",
            ),
            (
                "impl Base for P { }",
                "impl Base for P { }\n\nimpl[T: std.Ord] Base for T { }",
                "реализация Base для T",
                "пересекается с прежней: реализация Base для P (E0119)",
            ),
            (
                "impl[uses E] Base for Router[uses (E)] { }",
                "impl Base for Router[uses (fs)] { }\n\nimpl[uses E] Base for Router[uses (E)] { }",
                "реализация Base для Router[uses (E)]",
                "пересекается с прежней: реализация Base для Router[uses (fs)] (E0119)",
            ),
            // два собственных метода с одним именем (E0592)
            (
                "  func sum(self: Pair[i64])",
                "  func first(self: Pair[i64])",
                "собственные методы Pair[i64]",
                "метод first уже есть: собственные методы Pair[T] (E0592)",
            ),
            (
                "impl Pair[i64] {",
                "impl Pair[i64] {\n  func sum(self: Self) { }",
                "собственные методы Pair[i64], метод sum",
                "метод sum повторён",
            ),
            // параметр, который не следует из заголовка (E0207)
            (
                "impl Base for P { }",
                "impl[T] Base for P { }",
                "реализация Base для P",
                "параметр T не встречается ни в интерфейсе, ни в типе (E0207)",
            ),
            (
                "impl[uses E] Base for Router[uses (E)] { }",
                "impl[uses E] Base for Router[uses (fs)] { }",
                "реализация Base для Router[uses (fs)]",
                "параметр E не встречается ни в интерфейсе, ни в типе (E0207)",
            ),
            (
                "impl[uses E] Base for Router[uses (E)] { }",
                "impl[uses E] Base for Router[uses (E, fs)] { }",
                "реализация Base для Router[uses (E, fs)]",
                "в заголовке не сопоставить однозначно: переменная в нём стоит одна",
            ),
            // Self в самом типе реализации
            (
                "impl Base for P { }",
                "impl Base for Pair[Self] { }",
                "реализация Base для Pair[Self]",
                "Self вне интерфейса и реализации",
            ),
            // требуемый интерфейс (E0277)
            (
                "impl Base for P { }",
                "",
                "реализация Shape для P",
                "P не реализует Base, а его требует Shape (E0277)",
            ),
            // полнота (E0046, E0407)
            (
                "  func area(self: P, k: i64) -> i64 uses (crash) {\n    t0: i64 = mul.i64(copy self.x, copy k)\n    return copy t0\n  }\n",
                "",
                "реализация Shape для P",
                "нет метода area (E0046)",
            ),
            (
                "impl Base for P { }",
                "impl Base for P {\n  func extra(self: P) { }\n}",
                "реализация Base для P",
                "метода extra у интерфейса Base нет (E0407)",
            ),
            // сигнатуры (E0050, E0053)
            (
                "  func area(self: P, k: i64) -> i64 uses (crash) {\n    t0: i64 = mul.i64(copy self.x, copy k)",
                "  func area(self: P) -> i64 uses (crash) {\n    t0: i64 = mul.i64(copy self.x, const 2)",
                "реализация Shape для P, метод area",
                "параметров 1, а у интерфейса 2 (E0050)",
            ),
            (
                "  func area(self: P, k: i64) -> i64 uses (crash) {\n    t0: i64 = mul.i64(copy self.x, copy k)",
                "  func area(self: P, k: u64) -> i64 uses (crash) {\n    t0: i64 = mul.i64(copy self.x, const 2)",
                "реализация Shape для P, метод area",
                "параметр k типа u64, а у интерфейса i64 (E0053)",
            ),
            (
                "  func area(self: P, k: i64)",
                "  func area(self: P take, k: i64)",
                "реализация Shape для P, метод area",
                "параметр self: режим не тот, что у интерфейса (E0053)",
            ),
            (
                "  func into(self: Self take) -> (T, T) {\n    t0: T = move self.a\n    t1: T = move self.b\n    t2: (T, T) = tuple(move t0, move t1)\n    return move t2",
                "  func into(self: Self take) -> T {\n    t0: T = move self.a\n    drop self\n    return move t0",
                "реализация Into[(T, T)] для Pair[T], метод into",
                "результат типа T, а у интерфейса (T, T) (E0053)",
            ),
            (
                "func with[Z: std.Copy, uses F without (net)](self: Pair[T] mut, y: Z) -> (Z, Z) uses (F) {",
                "func with[Z: std.Copy](self: Pair[T] mut, y: Z) -> (Z, Z) {",
                "реализация Into[(T, T)] для Pair[T], метод with",
                "параметры обобщения не те, что у интерфейса",
            ),
            (
                "func with[Z: std.Copy, uses F without (net)](self",
                "func with[Z: std.Copy and std.Eq, uses F without (net)](self",
                "реализация Into[(T, T)] для Pair[T], метод with",
                "ограничения параметра Z не те, что у интерфейса",
            ),
            (
                "func with[Z: std.Copy, uses F without (net)](self",
                "func with[Z: std.Copy, uses F](self",
                "реализация Into[(T, T)] для Pair[T], метод with",
                "ограничения параметра F не те, что у интерфейса",
            ),
            // простота строится на простых полях (E0204)
            (
                "struct P { x: i64 }",
                "struct Tok { }\n\nstruct P { x: i64, t: Tok }",
                "реализация std.Copy для P",
                "поле t типа Tok не простое (E0204)",
            ),
            (
                "impl Base for P { }",
                "impl Base for P { }\n\nimpl[T] std.Copy for Pair[T] { }",
                "реализация std.Copy для Pair[T]",
                "поле a типа T не простое (E0204)",
            ),
            // Drop — часть 6
            (
                "impl Base for P { }",
                "impl Base for P { }\n\nimpl std.Drop for Pair[P] {\n  func `drop`(self: Self mut) { }\n}",
                "реализация std.Drop для Pair[P]",
                "std.Drop — шаг 4, часть 6",
            ),
            (
                "impl Base for P { }",
                "impl Nope for P { }",
                "реализация Nope для P",
                "нет интерфейса Nope",
            ),
            (
                "impl Base for P { }",
                "impl Base for Nope { }",
                "реализация Base для Nope",
                "нет типа Nope",
            ),
        ],
    );
}

/// Реализация подходит типу по строению заголовка: на месте параметра — что угодно, но на всех
/// его местах одно и то же, а остальное совпадает.
#[test]
fn impls_are_found_by_the_structure_of_their_heads() {
    let decls = "struct W[T] { x: T }\n\nstruct V[T, uses E] { x: T }\n\nstruct Y[uses E, uses F] { x: i64 }\n\ninterface I { }\n\ninterface J[X] { }\n\n";
    // реализация, ограничение, кому подходит и кому нет
    let cases: &[(&str, &str, &[&str], &[&str])] = &[
        (
            "impl[T] I for (T, i64) { }",
            "I",
            &["(u8, i64)", "(W[u8], i64)", "(T, i64)"],
            &["(u8, u8)", "(u8, i64, i64)", "i64", "(i64, u8)", "(i64, T)"],
        ),
        (
            "impl[T] I for (T, T) { }",
            "I",
            &["(u8, u8)", "((), ())", "(T, T)"],
            &["(u8, i64)", "(T, i64)", "(T, U)"],
        ),
        (
            "impl[T] I for (T, (u8, T)) { }",
            "I",
            &["(i64, (u8, i64))", "((u8, u8), (u8, (u8, u8)))"],
            &["(i64, (u8, u8))", "(i64, (i64, i64))", "(i64, i64)"],
        ),
        (
            "impl[T] I for Array[(T, T), 2] { }",
            "I",
            &["Array[(u8, u8), 2]", "Array[(T, T), 2]"],
            &["Array[(u8, u8), 3]", "Array[(u8, i64), 2]", "(u8, u8)"],
        ),
        (
            "impl[T] I for V[T, uses (fs, net)] { }",
            "I",
            &["V[u8, uses (fs, net)]", "V[T, uses (net, fs)]"],
            &[
                "V[u8, uses (fs)]",
                "V[u8, uses ()]",
                "V[u8, uses (E)]",
                "V[u8, uses (fs, net, E)]",
            ],
        ),
        (
            "impl[uses E] I for V[i64, uses (E)] { }",
            "I",
            &[
                "V[i64, uses ()]",
                "V[i64, uses (fs, net)]",
                "V[i64, uses (E, fs)]",
            ],
            &["V[u8, uses (fs)]", "V[T, uses (E)]"],
        ),
        (
            "impl[uses E] I for Y[uses (E), uses (E)] { }",
            "I",
            &[
                "Y[uses (), uses ()]",
                "Y[uses (a, b), uses (b, a)]",
                "Y[uses (E), uses (E)]",
            ],
            &[
                "Y[uses (a), uses (a, b)]",
                "Y[uses (E), uses ()]",
                "Y[uses (E), uses (E, a)]",
            ],
        ),
        (
            "impl[T] J[(T, i64)] for W[T] { }",
            "J[(u8, i64)]",
            &["W[u8]"],
            &["W[i64]", "W[T]", "u8"],
        ),
        (
            "impl[T] J[T] for (T, u8) { }",
            "J[u8]",
            &["(u8, u8)"],
            &["(i64, u8)", "(T, u8)"],
        ),
    ];
    for (head, bound, fits, others) in cases {
        let program = |ty: &str| {
            format!(
                "{decls}{}\n\nfunc f[T: {bound}]() {{ }}\n\nfunc g[T, U, uses E]() {{\n  call f[{ty}]()\n}}\n\ntest \"t\" {{\n  call g[i64, u8, uses (fs)]()\n}}",
                head
            )
        };
        for ty in *fits {
            accepted(&program(ty));
        }
        for ty in *others {
            rejected(
                &program(ty),
                "функция g › 1",
                &format!("не выполнено для {} (E0277)", ty),
            );
        }
    }
}

/// Подстановка доходит до каждой части типа, а части без параметров не меняет.
#[test]
fn substitution_reaches_every_part_of_a_type() {
    spoils(
        "
struct Two[A, B] { a: A, b: (i64, B), c: Array[(B, u8), 1] }

func parts[A: std.Copy, B: std.Copy](x: Two[A, B]) -> (B, i64, A) uses (crash) {
  b: B = copy x.b.1
  c: (B, u8) = copy x.c[0]
  t: (B, i64, A) = tuple(copy c.0, copy x.b.0, copy x.a)
  return copy t
}

func pack[T: std.Copy](x: T) -> Two[T, i64] {
  p: (i64, i64) = tuple(const 1, const 2)
  q: (i64, u8) = tuple(const 3, const 4)
  c: Array[(i64, u8), 1] = array(copy q)
  t: Two[T, i64] = make Two[T, i64](a: copy x, b: copy p, c: copy c)
  return move t
}

test \"t\" {
  x: Two[bool, i64] = call pack[bool](const true)
  t: (i64, i64, bool) = call parts[bool, i64](borrow x)
  drop x
}
",
        &[
            (
                "  t: (B, i64, A) = tuple(copy c.0, copy x.b.0, copy x.a)",
                "  t: (B, i64, A) = tuple(copy c.0, copy x.b.1, copy x.a)",
                "функция parts › 3",
                "значение типа B там, где ждут i64",
            ),
            (
                "  x: Two[bool, i64] = call pack[bool](const true)",
                "  x: Two[bool, bool] = call pack[bool](const true)",
                "тест «t» › 1",
                "Two[bool, i64]",
            ),
            (
                "  t: (i64, i64, bool) = call parts[bool, i64](borrow x)",
                "  t: (bool, i64, i64) = call parts[bool, i64](borrow x)",
                "тест «t» › 2",
                "(i64, i64, bool)",
            ),
            (
                "call parts[bool, i64](borrow x)",
                "call parts[i64, bool](borrow x)",
                "тест «t» › 2",
                "Two[",
            ),
        ],
    );
}

#[test]
fn heads_that_cannot_meet_do_not_overlap() {
    // другие аргументы интерфейса, другие аргументы типа, другие наборы, повторённый параметр
    accepted(
        "
struct P { x: i64 }

struct Mix[A, B] { a: A, b: B }

struct Wrap[T] { x: T }

struct Router[uses E] { hits: u64 }

interface I { }

interface J[X] { }

impl J[i64] for P { }

impl J[u8] for P { }

impl[X] J[Wrap[X]] for P { }

impl I for Mix[i64, u8] { }

impl[T] I for Mix[T, T] { }

impl[T] I for Mix[T, Wrap[T]] { }

impl I for Router[uses (fs)] { }

impl I for Router[uses (net)] { }

impl I for Router[uses (fs, net)] { }

impl I for (i64, i64) { }

impl I for (i64, i64, i64) { }

impl I for Array[i64, 2] { }

impl I for Array[i64, 3] { }

impl I for i64 { }

impl I for () { }
",
    );
    // тип, который содержал бы сам себя, — не в последней части, а последняя сошлась
    accepted("struct P { }\n\nstruct W[T] { x: T }\n\ninterface J[X, Y, Z] { }\n\nimpl[T, U] J[T, T, W[U]] for P { }\n\nimpl[T, U] J[T, W[T], W[U]] for P { }");
    // набор — множество: повтор переменной в заголовке ничего не меняет (нашёл фаззер)
    accepted(
        "
struct Router[uses E] { hits: u64 }

interface Ping {
  func ping(self: Self) -> u64
}

impl[uses E] Ping for Router[uses (E, E)] {
  func ping(self: Self) -> u64 {
    return copy self.hits
  }
}

test \"t\" {
  r: Router[uses (net, fs)] = make Router[uses (net, fs)](hits: const 5)
  t0: u64 = call (Router[uses (fs, net)] as Ping).ping(borrow r)
  drop r
}
",
    );
    // а эти совпадают при каких-то аргументах
    for (a, b) in [
        (
            "impl[T] I for Mix[T, i64] { }",
            "impl[T] I for Mix[u8, T] { }",
        ),
        (
            "impl[T] I for Mix[T, T] { }",
            "impl[A, B] I for Mix[A, B] { }",
        ),
        (
            "impl[T] I for Mix[Wrap[T], T] { }",
            "impl[T] I for Mix[T, i64] { }",
        ),
        (
            "impl[A, B] I for Mix[(A, B), (B, A)] { }",
            "impl I for Mix[(i64, u8), (u8, i64)] { }",
        ),
        ("impl[X] J[X] for P { }", "impl[T] J[T] for T { }"),
        (
            "impl[T] I for Array[T, 2] { }",
            "impl I for Array[(), 2] { }",
        ),
        (
            "impl I for Router[uses (fs, net)] { }",
            "impl I for Router[uses (net, fs, net)] { }",
        ),
    ] {
        for (a, b) in [(a, b), (b, a)] {
            rejected(
                &format!(
                    "struct P {{ x: i64 }}\n\nstruct Mix[A, B] {{ a: A, b: B }}\n\nstruct Wrap[T] {{ x: T }}\n\nstruct Router[uses E] {{ hits: u64 }}\n\ninterface I {{ }}\n\ninterface J[X] {{ }}\n\n{}\n\n{}",
                    a, b
                ),
                "реализация",
                "(E0119)",
            );
        }
    }
}

// ───────── правило 3: типы ─────────

const BODIES: &str = "
struct Tok { id: i64 }

struct Pair[T] { a: T, b: T }

struct Sorted[T: std.Ord] { x: T }

impl[T: std.Copy] std.Copy for Pair[T] { }

func dup[T: std.Copy](x: T) -> (T, T) {
  t0: (T, T) = tuple(copy x, copy x)
  return copy t0
}

func pack[T](a: T take, b: T take) -> Pair[T] {
  p: Pair[T] = make Pair[T](a: move a, b: move b)
  return move p
}

func opt[T: std.Copy](o: std.Option[T]) -> std.Option[T] {
  t0: std.Option[T] = copy o
  return copy t0
}

func fill[T: std.Copy](a: Array[T, 2] mut, x: T) uses (crash) {
  a[0] = copy x
}

func top[T: std.Ord](s: Sorted[T] take) -> T {
  x: T = move s.x
  drop s
  return move x
}

test \"t\" {
  t0: Pair[i64] = call pack[i64](const 1, const 2)
  t1: Pair[i64] = copy t0
  t2: ((u8, bool), (u8, bool)) = call dup[(u8, bool)](copy t9)
}
";

#[test]
fn types_in_generic_bodies_are_checked() {
    let base = BODIES.replace(
        "  t0: Pair[i64] = call pack",
        "  t9: (u8, bool) = tuple(const 1, const true)\n  t0: Pair[i64] = call pack",
    );
    spoils(
        &base,
        &[
            // копия T — только если T: Copy следует из ограничений
            (
                "func dup[T: std.Copy]",
                "func dup[T]",
                "функция dup › 1",
                "copy x: тип T не простой",
            ),
            (
                "func dup[T: std.Copy]",
                "func dup[T: std.Eq]",
                "функция dup › 1",
                "copy x: тип T не простой",
            ),
            (
                "func opt[T: std.Copy]",
                "func opt[T]",
                "функция opt › 1",
                "copy o: тип std.Option[T] не простой",
            ),
            (
                "impl[T: std.Copy] std.Copy for Pair[T] { }",
                "",
                "тест «t» › 3",
                "copy t0: тип Pair[i64] не простой",
            ),
            // непростое значение T отдают или уничтожают
            (
                "  p: Pair[T] = make Pair[T](a: move a, b: move b)\n  return move p\n",
                "  p: Pair[T] = make Pair[T](a: move a, b: move a)\n  return move p\n",
                "функция pack › 1",
                "move a: значения нет или часть его перемещена",
            ),
            (
                "func pack[T](",
                "func lose[T](x: T take) { }\n\nfunc pack[T](",
                "функция lose",
                "значение в x не отдано и не уничтожено",
            ),
            // элемент массива непростого T не заменить
            (
                "func fill[T: std.Copy]",
                "func fill[T: std.Eq]",
                "функция fill › 1",
                "copy x: тип T не простой",
            ),
            // типы сравниваются с аргументами
            (
                "  p: Pair[T] = make Pair[T](",
                "  p: Pair[T] = make Pair[i64](",
                "функция pack › 1",
                "значение типа Pair[i64] там, где ждут Pair[T]",
            ),
            (
                "call pack[i64](const 1, const 2)",
                "call pack[u8](const 1, const 2)",
                "тест «t» › 2",
                "значение типа Pair[u8] там, где ждут Pair[i64]",
            ),
            (
                "make Pair[T](a: move a",
                "make Pair(a: move a",
                "функция pack › 1",
                "make Pair: аргументов обобщения 0, а параметров 1",
            ),
            (
                "make Pair[T](a: move a",
                "make Nope[T](a: move a",
                "функция pack › 1",
                "make Nope[T]: нет такого типа",
            ),
            (
                "make Pair[T](a: move a",
                "make std.Option[T].Some(a: move a",
                "функция pack › 1",
                "значение типа std.Option[T] там, где ждут Pair[T]",
            ),
            // ограничения параметров выполнены в каждом записанном типе
            (
                "func top[T: std.Ord]",
                "func top[T]",
                "функция top",
                "параметр s: тип Sorted[T]: ограничение T: std.Ord не выполнено для T (E0277)",
            ),
            (
                "struct Pair[T] { a: T, b: T }",
                "struct Pair[T] { a: T, b: T }\n\nstruct Bad { s: Sorted[Tok] }",
                "запись Bad",
                "поле s: тип Sorted[Tok]: ограничение T: std.Ord не выполнено для Tok (E0277)",
            ),
            (
                "struct Pair[T] { a: T, b: T }",
                "struct Pair[T] { a: T, b: T }\n\nenum Bad { A(std.Option[Sorted[f64]]) }",
                "перечисление Bad",
                "вариант A: тип Sorted[f64]: ограничение T: std.Ord не выполнено для f64 (E0277)",
            ),
            (
                "  t1: Pair[i64] = copy t0\n",
                "  t1: Pair[i64] = copy t0\n  local t8: Sorted[bool]\n",
                "тест «t» › 4",
                "тип Sorted[bool]: ограничение T: std.Ord не выполнено для bool (E0277)",
            ),
            (
                "call dup[(u8, bool)](copy t9)",
                "call dup[Sorted[bool]](copy t9)",
                "тест «t» › 4",
                "тип Sorted[bool]: ограничение T: std.Ord не выполнено для bool (E0277)",
            ),
            (
                "func dup[T: std.Copy](x: T) -> (T, T) {",
                "func dup[T: std.Copy](x: T) -> (T, U) {",
                "функция dup",
                "результат: нет типа U",
            ),
        ],
    );
}

// ───────── правила 4 и 5: вызовы ─────────

const CALLS: &str = "
struct P { x: i64 }

struct Pair[T] { a: T, b: T }

struct Router[uses E] { hits: u64 }

interface Base {
  func base(self: Self) -> i64
}

interface Shape: Base {
  func area(self: Self) -> i64
}

impl Base for P {
  func base(self: P) -> i64 {
    return const 1
  }
}

impl Shape for P {
  func area(self: P) -> i64 {
    return copy self.x
  }
}

impl[T: std.Eq] std.Eq for Pair[T] {
  func eq(self: Pair[T], other: Pair[T]) -> bool uses ((T as std.Eq).eq) {
    t0: bool = call (T as std.Eq).eq(borrow self.a, borrow other.a)
    return copy t0
  }
}

impl[T: std.Eq] Pair[T] {
  func same[U: std.Copy](self: Pair[T], u: U) -> bool uses ((T as std.Eq).eq) {
    t0: bool = call (T as std.Eq).eq(borrow self.a, borrow self.b)
    return copy t0
  }
}

func total[T: Shape](x: T) -> i64 uses (crash) {
  t0: i64 = call (T as Shape).area(borrow x)
  t1: i64 = call (T as Base).base(borrow x)
  t2: i64 = add.i64(copy t0, copy t1)
  return copy t2
}

func outer[T: Shape](x: T) -> i64 uses (crash) {
  t0: i64 = call total[T](borrow x)
  return copy t0
}

func pass[uses E without (suspend, net)](r: Router[uses (E)]) uses (E) { }

test \"t\" {
  p: P = make P(x: const 5)
  t0: i64 = call outer[P](borrow p)
  q: Pair[i64] = make Pair[i64](a: const 1, b: const 1)
  t1: bool = call (Pair[i64]).same[u8](borrow q, const 1)
  t2: bool = call (Pair[i64] as std.Eq).eq(borrow q, borrow q)
  r: Router[uses (fs)] = make Router[uses (fs)](hits: const 0)
  call pass[uses (fs)](borrow r)
  drop p
  drop q
  drop r
}
";

#[test]
fn calls_are_checked() {
    spoils(
        CALLS,
        &[
            // аргументов столько, сколько параметров, и того же вида
            (
                "call outer[P](borrow p)",
                "call outer(borrow p)",
                "тест «t» › 2",
                "вызов outer: аргументов обобщения 0, а параметров 1",
            ),
            (
                "call outer[P](borrow p)",
                "call outer[P, P](borrow p)",
                "тест «t» › 2",
                "аргументов обобщения 2, а параметров 1",
            ),
            (
                "call outer[P](borrow p)",
                "call outer[uses (fs)](borrow p)",
                "тест «t» › 2",
                "T — параметр типа, а аргумент — набор требований",
            ),
            (
                "call pass[uses (fs)](borrow r)",
                "call pass[i64](borrow r)",
                "тест «t» › 7",
                "E — переменная требований, а аргумент — тип",
            ),
            (
                "call outer[P](borrow p)",
                "call nope[P](borrow p)",
                "тест «t» › 2",
                "нет функции nope",
            ),
            // ограничения вызываемого: у известного типа — по реализации, у параметра — по его
            // ограничениям и требуемым ими интерфейсам
            (
                "call outer[P](borrow p)",
                "call outer[Pair[i64]](borrow p)",
                "тест «t» › 2",
                "вызов outer[Pair[i64]]: ограничение T: Shape не выполнено для Pair[i64] (E0277)",
            ),
            (
                "func outer[T: Shape]",
                "func outer[T: Base]",
                "функция outer › 1",
                "вызов total[T]: ограничение T: Shape не выполнено для T (E0277)",
            ),
            (
                "func total[T: Shape]",
                "func total[T: Base]",
                "функция total › 1",
                "вызов (T as Shape).area: T не реализует Shape (E0277)",
            ),
            (
                "interface Shape: Base {",
                "interface Shape {",
                "функция total › 2",
                "вызов (T as Base).base: T не реализует Base (E0277)",
            ),
            (
                "call pass[uses (fs)](borrow r)",
                "call pass[uses (fs, net)](borrow r)",
                "тест «t» › 7",
                "для E: net встречает запрет net",
            ),
            // аргументы вызова — после подстановки
            (
                "call outer[P](borrow p)",
                "call outer[P](copy p)",
                "тест «t» › 2",
                "copy p: тип P не простой",
            ),
            (
                "call outer[P](borrow p)",
                "call outer[P](borrow q)",
                "тест «t» › 2",
                "нет переменной q",
            ),
            (
                "  t0: i64 = call total[T](borrow x)\n",
                "  t0: i64 = call total[P](borrow x)\n",
                "функция outer › 1",
                "значение типа T там, где ждут P",
            ),
            (
                "call pass[uses (fs)](borrow r)",
                "call pass[uses ()](borrow r)",
                "тест «t» › 7",
                "значение типа Router[uses (fs)] там, где ждут Router[uses ()]",
            ),
            // метод интерфейса — его метод, а не требуемого
            (
                "call (T as Base).base(borrow x)",
                "call (T as Shape).base(borrow x)",
                "функция total › 2",
                "у интерфейса Shape нет метода base",
            ),
            (
                "call (T as Base).base(borrow x)",
                "call (T as Nope).base(borrow x)",
                "функция total › 2",
                "нет интерфейса Nope",
            ),
            (
                "call (Pair[i64] as std.Eq).eq(borrow q, borrow q)",
                "call (Pair[f64] as std.Eq).eq(borrow q, borrow q)",
                "тест «t» › 5",
                "Pair[f64] не реализует std.Eq (E0277)",
            ),
            // собственный метод: есть, его ограничения и ограничения реализации выполнены
            (
                "call (Pair[i64]).same[u8]",
                "call (Pair[i64]).other[u8]",
                "тест «t» › 4",
                "у Pair[i64] нет собственного метода other",
            ),
            (
                "call (Pair[i64]).same[u8]",
                "call (P).same[u8]",
                "тест «t» › 4",
                "у P нет собственного метода same",
            ),
            (
                "call (Pair[i64]).same[u8]",
                "call (Pair[f64]).same[u8]",
                "тест «t» › 4",
                "ограничение T: std.Eq не выполнено для f64 (E0277)",
            ),
            (
                "call (Pair[i64]).same[u8]",
                "call (Pair[i64]).same[P]",
                "тест «t» › 4",
                "ограничение U: std.Copy не выполнено для P (E0277)",
            ),
            (
                "  t0: i64 = call (T as Shape).area(borrow x)\n",
                "  t0: i64 = call (T).area(borrow x)\n",
                "функция total › 1",
                "у T нет собственного метода area",
            ),
        ],
    );
}

#[test]
fn bounds_reach_through_required_interfaces_and_impls() {
    accepted(
        "
struct P { x: i64 }

struct Wrap[T] { x: T }

interface A[X] {
  func a(self: Self) -> X
}

interface B[Y]: A[(Y, Y)] and std.Eq { }

interface C: B[u8] { }

func f[T: C](x: T) -> (u8, u8) uses (crash, (T as std.Eq).eq) {
  t0: bool = call (T as std.Eq).eq(borrow x, borrow x)
  t1: (u8, u8) = call (T as A[(u8, u8)]).a(borrow x)
  return copy t1
}

func g[T: C](x: T) -> (u8, u8) uses ((T as std.Eq).eq, crash) {
  t0: (u8, u8) = call f[T](borrow x)
  return copy t0
}

impl std.Eq for P {
  func eq(self: P, other: P) -> bool {
    return const true
  }
}

impl A[(u8, u8)] for P {
  func a(self: P) -> (u8, u8) {
    t0: (u8, u8) = tuple(const 1, const 2)
    return copy t0
  }
}

impl B[u8] for P { }

impl C for P { }

interface Deep { }

impl Deep for i64 { }

impl[T: Deep] Deep for Wrap[T] { }

func deep[T: Deep](x: T) { }

test \"t\" {
  p: P = make P(x: const 1)
  t0: (u8, u8) = call g[P](borrow p)
  drop p
  w: Wrap[i64] = make Wrap[i64](x: const 1)
  v: Wrap[Wrap[i64]] = make Wrap[Wrap[i64]](x: move w)
  call deep[Wrap[Wrap[i64]]](borrow v)
  drop v
}
",
    );
}

/// Реализация доказывает все требуемые интерфейсы, и через другие: `impl[T: Complete] Partial for T`
/// доказывает требуемый `Partial` самой реализацией `Complete`, а чего требует уже `Partial`,
/// ограничение `T: Complete` обещает тоже.
#[test]
fn impls_prove_everything_their_interface_requires() {
    spoils(
        "
struct P { x: i64 }

struct W[T] { x: T }

impl std.Copy for P { }

impl[T: std.Copy] std.Copy for W[T] { }

interface Low: std.Copy { }

interface Partial: Low { }

interface Complete[X]: Partial { }

impl[T: Partial] Low for T { }

impl[T: Complete[i64]] Partial for T { }

impl Complete[i64] for P { }

impl[T: Low] Complete[i64] for W[T] { }

func twice[T: Complete[i64]](x: T) -> (T, T) {
  t: (T, T) = tuple(copy x, copy x)
  return copy t
}

test \"t\" {
  p: P = make P(x: const 1)
  w: W[P] = make W[P](x: copy p)
  a: (P, P) = call twice[P](copy p)
  b: (W[P], W[P]) = call twice[W[P]](copy w)
}
",
        &[
            (
                "impl std.Copy for P { }\n",
                "",
                "реализация Complete[i64] для P",
                "P не реализует std.Copy, а его требует Complete[i64] (E0277)",
            ),
            (
                "impl[T: std.Copy] std.Copy for W[T] { }\n",
                "",
                "реализация Complete[i64] для W[T]",
                "W[T] не реализует std.Copy, а его требует Complete[i64] (E0277)",
            ),
            (
                "impl[T: Low] Complete[i64] for W[T] { }",
                "impl[T] Complete[i64] for W[T] { }",
                "реализация Complete[i64] для W[T]",
                "W[T] не реализует std.Copy, а его требует Complete[i64] (E0277)",
            ),
        ],
    );
    // аргументы требуемых строятся из уже построенных: вглубь построенного проверка не идёт, и
    // стека хватает, даже когда вместе они глубже записанного предела
    nulixc::stack::run(|| {
        let deep = format!("{}X{}", "W[".repeat(10_000), "]".repeat(10_000));
        let mut s = "struct W[T] { x: T }\n\nstruct P { }\n\ninterface I0[X] { }\n\nimpl[X] I0[X] for P { }\n".to_string();
        for k in 1..7 {
            s += &format!(
                "\ninterface I{0}[X]: I{1}[{deep}] {{ }}\n\nimpl[X] I{0}[X] for P {{ }}\n",
                k,
                k - 1
            );
        }
        assert_eq!(verify(&module(&s)), Ok(()));
    });
}

/// Предел доказательства ограничения — 128 реализаций подряд (E0275), и он не зависит от того,
/// что искали раньше.
#[test]
fn proofs_are_at_most_128_impls_deep() {
    let text = |calls: &[usize]| {
        let mut s = "struct Wrap[T] { x: T }\n\ninterface I { }\n\nimpl I for i64 { }\n\nimpl[T: I] I for Wrap[T] { }\n\nfunc f[T: I]() { }\n\ntest \"t\" {\n".to_string();
        for n in calls {
            let ty = format!("{}i64{}", "Wrap[".repeat(*n), "]".repeat(*n));
            s += &format!("  call f[{}]()\n", ty);
        }
        s + "}"
    };
    // реализация для i64 — одна, для каждого Wrap — ещё одна
    accepted(&text(&[127]));
    accepted(&text(&[60, 127, 3]));
    let too_deep = "глубже 128 реализаций (E0275)";
    rejected(&text(&[128]), "тест «t» › 1", too_deep);
    rejected(&text(&[60, 127, 128]), "тест «t» › 3", too_deep);
    rejected(&text(&[100, 200]), "тест «t» › 2", too_deep);
    // реализации внутри кортежа считаются и тогда, когда ответ о нём уже есть, — самой глубокой
    // его части, где бы она ни стояла
    let deep = |n: usize, inner: &str| format!("{}{}{}", "Wrap[".repeat(n), inner, "]".repeat(n));
    let tuples = |after: &str, calls: &[&str]| {
        let inner = format!("({}, {})", deep(70, "i64"), after);
        let mut s = "struct Wrap[T] { x: T }\n\nimpl[T: std.Copy] std.Copy for Wrap[T] { }\n\nfunc f[T: std.Copy]() { }\n\ntest \"t\" {\n".to_string();
        for c in calls {
            let ty = match *c {
                "кортеж" => inner.clone(),
                "кортеж в кортеже" => format!("({}, u8)", inner),
                "в пределе" => deep(58, &inner),
                _ => deep(59, &inner),
            };
            s += &format!("  call f[{}]()\n", ty);
        }
        s + "}"
    };
    for after in ["u8", "(u8, u8)"] {
        accepted(&tuples(after, &["кортеж", "в пределе"]));
        accepted(&tuples(after, &["в пределе"]));
        rejected(&tuples(after, &["глубже"]), "тест «t» › 1", too_deep);
        for first in ["кортеж", "кортеж в кортеже"] {
            rejected(&tuples(after, &[first, "глубже"]), "тест «t» › 2", too_deep);
        }
    }
    // сверка границы тоже ищет реализации: здесь `From` у `U` — ещё один уровень. Сверка у `Leaf`
    // и `Twin` одна, и у второго из них помнится она, а не реализация
    let limits = |calls: &[(usize, &str)]| {
        let mut s = "struct Wrap[T] { x: T }\n\ninterface Mark { }\n\nimpl[T: Mark] Mark for Wrap[T] { }\n\nfunc f[T: Mark]() { }\n".to_string();
        for name in ["Leaf", "Twin"] {
            s += &format!("\nstruct {name}[T] {{ x: T }}\n\nimpl[T: std.Eq uses (crash)] Mark for {name}[T] {{ }}\n");
        }
        s += "\nfunc g[T: std.Eq uses ((U as std.From[U]).from), U]() {\n";
        for (n, name) in calls {
            s += &format!("  call f[{}]()\n", deep(*n, &format!("{}[T]", name)));
        }
        s + "}"
    };
    accepted(&limits(&[(126, "Leaf")]));
    rejected(&limits(&[(127, "Leaf")]), "функция g › 1", too_deep);
    for name in ["Leaf", "Twin"] {
        accepted(&limits(&[(0, "Leaf"), (126, name)]));
        rejected(
            &limits(&[(0, "Leaf"), (127, name)]),
            "функция g › 2",
            too_deep,
        );
    }
    // глубина у каждого ответа своя, даже если рядом нашёлся глубокий
    accepted(&format!(
        "struct Wrap[T] {{ x: T }}\n\nstruct Small {{ }}\n\ninterface I {{ }}\n\nimpl I for i64 {{ }}\n\nimpl I for Small {{ }}\n\nimpl[T: I] I for Wrap[T] {{ }}\n\ninterface Both[A] {{ }}\n\nimpl[A: I, B: I] Both[A] for (A, B) {{ }}\n\nfunc f[T: I]() {{ }}\n\nfunc g[A, T: Both[A]]() {{ }}\n\ntest \"t\" {{\n  call g[{deep}, ({deep}, Small)]()\n  call f[{wrapped}]()\n}}",
        deep = deep(100, "i64"),
        wrapped = deep(60, "Small"),
    ));
    // глубина отрицательного ответа помнится тоже: на большей глубине ответа уже нет
    let own = |depths: &[usize]| {
        let mut s = "struct Wrap[T] { x: T }\n\nstruct Own { }\n\nimpl[T: std.Copy] std.Copy for Wrap[T] { }\n".to_string();
        for (k, n) in depths.iter().enumerate() {
            let ty = format!("{}Own{}", "Wrap[".repeat(*n), "]".repeat(*n));
            s += &format!("\nfunc f{}(x: {} take) {{\n  drop x\n}}\n", k, ty);
        }
        s
    };
    accepted(&own(&[100, 128]));
    rejected(&own(&[129]), "функция f0 › 1", too_deep);
    rejected(&own(&[100, 160]), "функция f1 › 1", too_deep);
    // поиск, который растёт без конца, и поиск, который требует сам себя
    rejected(
        "struct Wrap[T] { x: T }\n\ninterface I[X] { }\n\nimpl[X, T: I[Wrap[X]]] I[X] for T { }\n\nfunc f[T: I[i64]]() { }\n\ntest \"t\" {\n  call f[i64]()\n}",
        "тест «t» › 1",
        too_deep,
    );
    rejected(
        "interface I { }\n\ninterface J { }\n\nimpl[T: J] I for T { }\n\nimpl[T: I] J for T { }\n\nfunc f[T: I]() { }\n\ntest \"t\" {\n  call f[i64]()\n}",
        "тест «t» › 1",
        "требует сам себя (E0275)",
    );
    // простота — тоже поиск: на вопрос «простой ли тип» без ответа нельзя сказать «нет», даже
    // когда значение перемещают
    rejected(
        "interface J: std.Copy { }\n\ninterface M: std.Copy { }\n\nimpl[T: M] J for T { }\n\nimpl[T: J] M for T { }\n\nstruct W[T] { x: T }\n\nimpl[T: J] std.Copy for W[T] { }\n\nfunc f(x: W[i64] take) -> W[i64] {\n  return move x\n}",
        "функция f",
        "требует сам себя (E0275)",
    );
    // и названа инструкция, которая искала, хотя сама она не отвергнута
    rejected(
        "interface J: std.Copy { }\n\ninterface M: std.Copy { }\n\nimpl[T: M] J for T { }\n\nimpl[T: J] M for T { }\n\nstruct W[T] { x: T }\n\nimpl[T: J] std.Copy for W[T] { }\n\nfunc f() {\n  local x: i64\n  local y: W[i64]\n  local z: i64\n}",
        "функция f › 2",
        "требует сам себя (E0275)",
    );
}

/// Работа поиска и подстановки ограничена размером модуля: что само по себе экспоненциально или
/// строит типы без счёта, кончается отказом, а не временем и памятью.
#[test]
fn work_is_bounded_by_the_size_of_the_module() {
    let out_of_steps = "не хватило шагов";
    // поиск: на каждом уровне — два разных вопроса
    let search = |depth: usize| {
        let ty = format!("{}u8{}", "W[".repeat(depth), "]".repeat(depth));
        format!("struct W[T] {{ x: T }}\n\ninterface I[X] {{ }}\n\nimpl[X, T: I[(X, i64)] and I[(i64, X)]] I[X] for W[T] {{ }}\n\nimpl[X] I[X] for u8 {{ }}\n\nfunc f[T: I[bool]]() {{ }}\n\ntest \"t\" {{\n  call f[{}]()\n}}", ty)
    };
    accepted(&search(8));
    rejected(&search(60), "тест «t» › 1", out_of_steps);
    // требуемые интерфейсы: у каждого — два разных. Тела у метода нет: отказ — за заголовок
    let supers = |depth: usize| {
        let mut s = "interface I0[X] { }\n".to_string();
        for i in 1..=depth {
            s += &format!(
                "\ninterface I{0}[X]: I{1}[(X, i64)] and I{1}[(i64, X)] {{ }}\n",
                i,
                i - 1
            );
        }
        s + &format!(
            "\ninterface J {{\n  func m[T: I{}[u8] and std.Eq](self: Self, x: T) uses ((T as std.Eq).eq)\n}}",
            depth
        )
    };
    accepted(&supers(8));
    rejected(&supers(40), "интерфейс J, метод m", out_of_steps);
    // тип шириной `n`, построенный `n` раз: узел стоит столько, сколько у него частей
    let wide = |n: usize| {
        let list = |f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
        let mut s = format!("struct W[{}] {{ {} }}\n\ninterface I[X] {{ }}\n\nimpl[X, T] I[X] for T {{ }}\n\nfunc f[T: I[W[T, {}]]]() {{ }}\n",
            list(&|k| format!("T{}", k)),
            list(&|k| format!("x{0}: T{0}", k)),
            vec!["i64"; n - 1].join(", ")
        );
        for k in 0..n {
            s += &format!(
                "\nstruct S{0} {{ x: i64 }}\n\nfunc g{0}() {{\n  call f[S{0}]()\n}}\n",
                k
            );
        }
        s
    };
    accepted(&wide(100));
    rejected(&wide(3500), "функция g", out_of_steps);
    // сверка заголовков: каждая реализация для любого типа — с каждой для своего, а их типы
    // широкие
    let heads = |n: usize| {
        let mut s = "interface I[X] { }\n".to_string();
        for k in 0..n {
            s += &format!("\nstruct K{0} {{ }}\n\nimpl I[u8] for (K{0}{1}) {{ }}\n\nimpl[T] I[K{0}] for T {{ }}\n", k, ", i64".repeat(30));
        }
        s
    };
    accepted(&heads(100));
    rejected(&heads(700), "реализация I[K", out_of_steps);
    // требования: у каждого из 60 уровней типа свои 100 служб, и тип с другим листом складывает
    // их заново
    let sets = |types: usize| {
        let mut s = "struct P[T, U] { x: T, y: U }\n\nimpl[T: std.Eq uses (LIST), U: std.Eq] std.Eq for P[T, U] {\n  func eq(self: P[T, U], other: P[T, U]) -> bool uses ((T as std.Eq).eq, (U as std.Eq).eq) {\n    return const true\n  }\n}\n".to_string();
        let own = |k: usize| {
            (0..100)
                .map(|n| format!("s{k}_{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        for k in 0..60 {
            s += &format!("\nstruct Z{k} {{ x: i64 }}\n\nimpl std.Eq for Z{k} {{\n  func eq(self: Z{k}, other: Z{k}) -> bool uses ({}) {{\n    return const true\n  }}\n}}\n", own(k));
        }
        let all = (0..60).map(own).collect::<Vec<_>>().join(", ");
        s += "\nfunc f[T: std.Eq uses (LIST)]() { }\n\ntest \"t\" {\n";
        for n in 0..types {
            let ty = (0..60).fold(format!("Array[i64, {n}]"), |t, k| format!("P[{t}, Z{k}]"));
            s += &format!("  call f[{ty}]()\n");
        }
        (s + "}").replace("LIST", &all)
    };
    accepted(&sets(2));
    rejected(&sets(20), "тест «t» › ", out_of_steps);
    // указатель: заголовок шириной `n` — у каждого из `n` методов, а `Self` — у `n` аргументов
    let list = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
    let bytes = |n: usize| vec!["u8"; n].join(", ");
    let methods = |n: usize| {
        let all: String = (0..n).map(|k| format!("  func m{}() {{ }}\n", k)).collect();
        format!(
            "struct X[T] {{ x: T }}\n\nimpl X[({})] {{\n{}}}",
            bytes(n),
            all
        )
    };
    accepted(&methods(100));
    let short = methods(760);
    rejected(&short, "собственные методы X[(u8", out_of_steps);
    // шаги даёт каждый узел записи: с ними этот же модуль проходит
    let many = 8000;
    for filler in [
        format!("func filler(x: ({})) {{ }}", bytes(many)),
        format!(
            "interface J {{ }}\n\nfunc filler[T: {}]() {{ }}",
            vec!["J"; many].join(" and ")
        ),
        format!("func filler() uses ({}) {{ }}", vec!["s"; many].join(", ")),
    ] {
        accepted(&format!("{}\n\n{}", short, filler));
    }
    let selves = |n: usize| {
        format!(
            "interface I[{}] {{ }}\n\nimpl I[{}] for ({}) {{ }}",
            list(n, &|k| format!("A{}", k)),
            vec!["Self"; n].join(", "),
            bytes(n)
        )
    };
    accepted(&selves(100));
    rejected(&selves(1200), "реализация I[Self", out_of_steps);
    // запреты: каждая из `n` переменных в требованиях — с каждой из `n` в запретах, у каждого из
    // `calls` методов
    let bans = |n: usize, calls: usize| {
        let (uses, without) = (
            list(n, &|k| format!("E{}", k)),
            list(n, &|k| format!("F{}", k)),
        );
        let params = list(2 * n, &|k| match k.checked_sub(n) {
            None => format!("uses E{}", k),
            Some(k) => format!("uses F{}", k),
        });
        let args = list(2 * n, &|k| match k.checked_sub(n) {
            None => format!("uses (E{})", k),
            Some(k) => format!("uses (F{})", k),
        });
        let methods: String = (0..calls)
            .map(|k| format!("  func g{k}() uses ({uses}) without ({without}) {{\n    await call f[{args}]()\n  }}\n"))
            .collect();
        format!("func f[{params}]() uses ({uses}) without ({without}) {{ }}\n\nstruct R[{params}] {{ x: i64 }}\n\nimpl[{params}] R[{args}] {{\n{methods}}}")
    };
    accepted(&bans(100, 3));
    // инструкции дают шаги тоже — тому, что проверяется после них
    let short = bans(1150, 1);
    rejected(&short, "g0 › 1", out_of_steps);
    let args = |f: &dyn Fn(usize) -> String| list(1000, f);
    for (nop, call, times) in [
        (
            "func nop() { }".to_string(),
            "  call nop()\n".to_string(),
            20_000,
        ),
        // и их аргументы
        (
            format!("func nop({}) {{ }}", args(&|k| format!("a{}: u8", k))),
            format!("  call nop({})\n", args(&|_| "const 1".to_string())),
            20,
        ),
    ] {
        let filler = call.repeat(times);
        accepted(&format!("{short}\n\n{nop}\n\nfunc filler() {{\n{filler}}}"));
    }
    rejected(&bans(1600, 1), "g0 › 1", out_of_steps);
    rejected(&bans(600, 12), "g", out_of_steps);
    // один набор из `n` служб — против запретов `n` реализаций, у каждой своего
    let apart = |n: usize| {
        let impls: String = (0..n)
            .map(|k| format!("interface I{k} {{ }}\n\nimpl[uses E without (w{k})] I{k} for R[uses (E)] {{ }}\n\n"))
            .collect();
        let bounds: Vec<String> = (0..n).map(|k| format!("I{}", k)).collect();
        format!(
            "struct R[uses E] {{ x: i64 }}\n\n{impls}func all[T: {}]() {{ }}\n\nfunc ask() {{\n  call all[R[uses ({})]]()\n}}",
            bounds.join(" and "),
            list(n, &|k| format!("s{}", k))
        )
    };
    accepted(&apart(100));
    rejected(&apart(1600), "функция ask › 1", out_of_steps);
    // `n` непересекающихся заголовков, у которых строение подходит друг к другу и к искомому:
    // сверяются все пары, а на каждый вопрос — все реализации, и подходит последняя. Начало у
    // заголовков одинаковое и длинное. С разными концами поиск их тоже проходит, но отбрасывает
    // сам. Всё то же — и когда части заголовка собраны в кортеж
    let alike = |n: usize, same: usize, asks: usize, kind: &str| {
        let start = vec!["i64"; same].join(", ");
        let pairs = |f: &dyn Fn(usize) -> [String; 2]| {
            let all: Vec<String> = (0..n).flat_map(f).collect();
            all.join(", ")
        };
        let mut s = format!(
            "struct W[T] {{ x: T }}\n\ninterface I[{}] {{ }}\n",
            match kind {
                "кортеж" => "X".to_string(),
                _ => list(same + 2 * n + 1, &|k| format!("X{}", k)),
            }
        );
        let head = |args: String| match kind {
            "кортеж" => format!("I[({})]", args),
            _ => format!("I[{}]", args),
        };
        for j in 0..n {
            let args = pairs(&|k| match k.cmp(&j) {
                std::cmp::Ordering::Less => ["i64".to_string(), "u8".to_string()],
                std::cmp::Ordering::Equal => ["T".to_string(), "T".to_string()],
                std::cmp::Ordering::Greater => [format!("A{}", k), format!("B{}", k)],
            });
            let free: String = (j + 1..n).map(|k| format!(", A{k}, B{k}")).collect();
            let end = match kind {
                "концы" => format!("Array[u8, {}]", j),
                _ => "i64".to_string(),
            };
            let head = head(format!("{start}, {args}, {end}"));
            s += &format!("\nimpl[S, T{free}] {head} for W[S] {{ }}\n");
        }
        let args = pairs(&|_| ["i64".to_string(), "u8".to_string()]);
        let sought = head(format!("{start}, {args}, i64"));
        s += &format!("\nimpl[S] {sought} for S {{ }}\n\nfunc need[T: {sought}]() {{ }}\n");
        for k in 0..asks {
            s += &format!(
                "\nstruct K{0} {{ }}\n\nfunc ask{0}() {{\n  call need[W[K{0}]]()\n}}\n",
                k
            );
        }
        s
    };
    accepted(&alike(10, 100, 10, ""));
    rejected(&alike(30, 300, 300, ""), "функция ask", out_of_steps);
    rejected(&alike(50, 1000, 0, ""), "реализация I[i64", out_of_steps);
    accepted(&alike(10, 1, 10, "концы"));
    rejected(&alike(40, 1, 1200, "концы"), "функция ask", out_of_steps);
    accepted(&alike(20, 400, 30, "кортеж"));
    rejected(&alike(20, 400, 300, "кортеж"), "функция ask", out_of_steps);
    // набор из `n` служб вместо переменной, которая стоит в типе `n` раз
    let sets = |n: usize| {
        format!(
            "struct A[{}] {{ x: i64 }}\n\ninterface I[X] {{ }}\n\nimpl[X, T] I[X] for T {{ }}\n\nfunc need[uses E, T: I[A[{}]]]() {{ }}\n\nfunc ask() {{\n  call need[uses ({}), i64]()\n}}",
            list(n, &|k| format!("uses E{}", k)),
            vec!["uses (E)"; n].join(", "),
            list(n, &|k| format!("s{}", k))
        )
    };
    accepted(&sets(100));
    rejected(&sets(1300), "функция ask › 1", out_of_steps);
    // и наоборот: переменная стоит в наборе с `n` службами, а подставляют в него `n` раз
    let mixed = |n: usize| {
        let mut s = format!(
            "struct R[uses E] {{ x: i64 }}\n\ninterface I[X] {{ }}\n\nimpl[X, T] I[X] for T {{ }}\n\nfunc need[T: I[R[uses (E, {})]], uses E]() {{ }}\n",
            list(n, &|k| format!("s{}", k))
        );
        for k in 0..n {
            s += &format!(
                "\nstruct K{0} {{ }}\n\nfunc ask{0}() {{\n  call need[K{0}, uses ()]()\n}}\n",
                k
            );
        }
        s
    };
    accepted(&mixed(100));
    rejected(&mixed(1700), "функция ask", out_of_steps);
    // граница метода интерфейса — у каждой реализации
    let boundary = |n: usize| {
        let impls: String = (0..n)
            .map(|k| {
                format!(
                    "struct P{k} {{ }}\n\nimpl I for P{k} {{\n  func m(self: Self) {{ }}\n}}\n\n"
                )
            })
            .collect();
        format!(
            "interface I {{\n  func m(self: Self) uses ({})\n}}\n\n{impls}",
            list(n, &|k| format!("s{}", k))
        )
    };
    accepted(&boundary(100));
    rejected(&boundary(1600), "реализация I для P", out_of_steps);
    // требования вызываемого — в каждом теле, где его зовут, и для каждого набора запретов
    let shared = |bodies: usize, calls: usize, n: usize| {
        let uses = list(n, &|k| format!("s{}", k));
        let calls: String = (0..calls)
            .map(|k| format!("  call f[uses (w{})]()\n", k))
            .collect();
        let bodies: String = (0..bodies)
            .map(|k| format!("func g{k}() uses ({uses}) {{\n{calls}}}\n\n"))
            .collect();
        format!("func f[uses E]() uses ({uses}) without (E) {{ }}\n\n{bodies}")
    };
    accepted(&shared(3, 50, 100));
    rejected(&shared(12, 250, 800), "функция g", out_of_steps);
    // требования и запреты вызываемого сверяются один раз, сколько бы тестов его ни звало
    let services = |n: usize| {
        let all = list(n, &|k| format!("s{}", k));
        let tests: String = (0..n)
            .map(|k| format!("\ntest \"t{}\" {{\n  call f()\n}}\n", k))
            .collect();
        format!("func f() uses ({all}) {{ }}\n{tests}")
    };
    accepted(&services(1300));
    // повтор в списке — ограничений, требуемых, служб — работы реализациям и вызовам не добавляет
    let repeats = |n: usize| {
        let (bounds, uses) = (vec!["J[i64]"; n].join(" and "), vec!["s"; n].join(", "));
        let impls: String = (0..n)
            .map(|k| format!("struct P{k} {{ }}\n\nimpl I for P{k} {{\n  func m[T: J[i64]](self: Self) uses (s) {{ }}\n}}\n\nimpl K for P{k} {{ }}\n\nfunc g{k}() uses (s) {{\n  call f[P{k}]()\n}}\n\n"))
            .collect();
        format!("interface J[X] {{ }}\n\nimpl[X, T] J[X] for T {{ }}\n\ninterface I {{\n  func m[T: {bounds}](self: Self) uses ({uses})\n}}\n\ninterface K: {bounds} {{ }}\n\nfunc f[T: {bounds}]() uses ({uses}) {{ }}\n\n{impls}")
    };
    accepted(&repeats(1500));
    // требуемые — цепочкой: у одного типа каждый проверяется один раз, а аргументы, которые
    // растут с каждым шагом, строятся из уже построенных
    let ladder = |n: usize| {
        let mut s = "struct P { }\n\ninterface I0 { }\n\nimpl I0 for P { }\n".to_string();
        for k in 1..n {
            s += &format!(
                "\ninterface I{0}: I{1} {{ }}\n\nimpl I{0} for P {{ }}\n",
                k,
                k - 1
            );
        }
        s
    };
    accepted(&ladder(2000));
    let growing = |n: usize| {
        let mut s = "struct P { }\n\nstruct W[T] { x: T }\n\ninterface I0[X] { }\n\nimpl[X] I0[X] for P { }\n".to_string();
        for k in 1..n {
            s += &format!(
                "\ninterface I{0}[X]: I{1}[W[W[W[X]]]] {{ }}\n\nimpl[X] I{0}[X] for P {{ }}\n",
                k,
                k - 1
            );
        }
        s
    };
    accepted(&growing(200));
    // а у параметров они у каждого свои
    let params = |n: usize| {
        let mut s = "interface I0 { }\n".to_string();
        for k in 1..n {
            s += &format!("\ninterface I{}: I{} {{ }}\n", k, k - 1);
        }
        for k in 0..n {
            s += &format!("\nfunc g{}[T: I{}](x: T take) {{\n  drop x\n}}\n", k, n - 1);
        }
        s
    };
    accepted(&params(100));
    rejected(&params(1500), "функция g", out_of_steps);
    // тип из вложенных массивов строится у каждого вызова заново, хотя выходит тот же
    let arrays = |depth: usize, calls: usize| {
        let ty = |inner: &str| {
            format!(
                "{}{}{}",
                "Array[".repeat(depth),
                inner,
                ", 1]".repeat(depth)
            )
        };
        let calls: String = (0..calls)
            .map(|k| format!("  call f[u8, uses (w{})](borrow x)\n", k))
            .collect();
        format!(
            "func f[T, uses E](x: {}) without (E) {{ }}\n\nfunc g(x: {}) {{\n{}}}",
            ty("T"),
            ty("u8"),
            calls
        )
    };
    accepted(&arrays(100, 100));
    rejected(&arrays(300, 12_000), "функция g", out_of_steps);
    // простота перечисления с `n` вариантами у `n` типов
    let copies = |n: usize| {
        let variants = list(n, &|k| format!("V{}", k));
        let impls: String = (0..n)
            .map(|k| format!("struct P{k} {{ }}\n\nimpl std.Copy for P{k} {{ }}\n\nimpl std.Copy for E[P{k}] {{ }}\n\n"))
            .collect();
        format!("enum E[T] {{ {variants}, W(T) }}\n\n{impls}")
    };
    accepted(&copies(100));
    rejected(&copies(1600), "реализация std.Copy для E[P", out_of_steps);
    // вопрос — шаг, и когда ответ известен: у каждого из `n` интерфейсов — те же `n` ограничений
    let bounds = |n: usize| {
        let all: String = (0..n)
            .map(|k| {
                format!(
                    "interface B{k} {{ }}\n\nimpl[T] B{k} for T {{ }}\n\ninterface I{k} {{ }}\n\n"
                )
            })
            .collect();
        let need: Vec<String> = (0..n).map(|k| format!("B{}", k)).collect();
        let need = need.join(" and ");
        let impls: String = (0..n)
            .map(|k| format!("impl[T: {need}] I{k} for T {{ }}\n\nfunc need{k}[T: I{k}]() {{ }}\n\nfunc ask{k}() {{\n  call need{k}[i64]()\n}}\n\n"))
            .collect();
        all + &impls
    };
    let m = module(&bounds(60));
    assert_eq!(verify(&m), Ok(()));
    // каждый вызов спрашивает обо всех 60: это 3600 шагов, а без них хватило бы и 1400
    let e = verify_with_steps(&m, 3000).expect_err("шагов не хватает");
    assert!(e.message.contains(out_of_steps), "{}", e.message);
}

/// Проверка не кончается на первом, что подошло или уже пройдено: дальше может быть и то, что
/// отвергнет модуль, и то, что его примет.
#[test]
fn nothing_after_the_first_answer_is_skipped() {
    // первый кандидат с подходящим строением не подошёл, второй — подошёл
    accepted("struct P { }\n\ninterface J[X] { }\n\nimpl[T] J[(i64, T, T)] for P { }\n\nimpl[T] J[(T, u8, i64)] for P { }\n\nfunc f[T: J[(i64, u8, i64)]]() { }\n\ntest \"t\" {\n  call f[P]()\n}");
    // `A` требуют двое, а за вторым разом ещё остаётся `X`
    accepted("interface A { }\n\ninterface X { }\n\ninterface B: A { }\n\ninterface C: A { }\n\ninterface D: X and B and C { }\n\nfunc need[T: X]() { }\n\nfunc f[T: D]() {\n  call need[T]()\n}");
    let copy = "func need[T: std.Copy]() { }\n\nstruct Own { }\n\n";
    let bound = "interface K { }\n\nstruct B[T: K] { x: T }\n\n";
    for (text, at, message) in [
        // часть после простой, и вложенный кортеж — не первой и не последней частью
        (
            format!("{copy}func f() {{\n  call need[(i64, (Own, i64))]()\n}}"),
            "функция f › 1",
            "(E0277)",
        ),
        (
            format!("{copy}func f() {{\n  call need[((i64, i64), Own)]()\n}}"),
            "функция f › 1",
            "(E0277)",
        ),
        (
            format!("{copy}enum E {{ A(i64), B(Own) }}\n\nimpl std.Copy for E {{ }}"),
            "реализация std.Copy для E",
            "значение варианта B типа Own не простое (E0204)",
        ),
        // тип после набора требований, параметр после того, у которого ограничений нет
        (
            format!("{bound}struct Q[uses E, T] {{ x: T }}\n\nfunc f(x: Q[uses (), B[i64]]) {{ }}"),
            "функция f",
            "тип B[i64]: ограничение T: K не выполнено для i64 (E0277)",
        ),
        (
            "interface K { }\n\ninterface J[X: K] { }\n\nfunc f[T, U: J[i64]]() { }".to_string(),
            "функция f",
            "параметр U: интерфейс J[i64]: ограничение X: K не выполнено для i64 (E0277)",
        ),
        // круг, в который первый тип только ведёт, и круг за тем, что пройдено раньше
        (
            "struct A { b: B }\n\nstruct B { c: C }\n\nstruct C { b: B }".to_string(),
            "тип B",
            "содержит сам себя без косвенности",
        ),
        (
            "struct A { b: B }\n\nstruct B { }\n\nstruct C { d: D }\n\nstruct D { c: C }"
                .to_string(),
            "тип C",
            "содержит сам себя без косвенности",
        ),
        (
            "interface A: B { }\n\ninterface B { }\n\ninterface C: D { }\n\ninterface D: C { }"
                .to_string(),
            "интерфейс C",
            "требует сам себя",
        ),
    ] {
        rejected(&text, at, message);
    }
}

/// Два заголовка сверяются за время по их размеру, как бы ни были связаны переменные.
#[test]
fn heads_are_compared_in_linear_time() {
    let list = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
    // переменные ведут друг в друга по кругам длины 300 и 301: перебор пар занял бы 90 300 шагов
    let w = |n: usize, t: &str| format!("{}{}{}", "W[".repeat(n), t, "]".repeat(n));
    let circles = format!(
        "struct X {{ }}\n\nstruct W[T] {{ x: T }}\n\ninterface I[A, B, C, D, E] {{ }}\n\nimpl[T, S] I[T, T, T, S, S] for X {{ }}\n\nimpl[U, V] I[V, U, {}, V, {}] for X {{ }}",
        w(300, "U"),
        w(301, "V")
    );
    accepted(&circles);
    assert_eq!(verify_with_steps(&module(&circles), 10_000), Ok(()));
    // все переменные равны одной: у каждой следующей путь к ней был бы длиннее
    let equal = |n: usize| {
        format!(
            "struct X {{ }}\n\ninterface I[A] {{ }}\n\nimpl[{}] I[({})] for X {{ }}\n\nimpl[T] I[({})] for X {{ }}",
            list(n, &|k| format!("U{}", k)),
            list(n, &|k| format!("U{}", k)),
            vec!["T"; n].join(", ")
        )
    };
    rejected(&equal(2000), "реализация I[(T", "(E0119)");
    // каждая — пара следующих: путей в таком типе 2^60, а частей 60
    let pairs = format!(
        "struct X {{ }}\n\ninterface I[A, B] {{ }}\n\nimpl[{}] I[({}), ({})] for X {{ }}\n\nimpl[{}] I[({}), ({})] for X {{ }}",
        list(61, &|k| format!("T{}", k)),
        list(60, &|k| format!("T{}", k)),
        list(61, &|k| format!("T{}", k)),
        list(61, &|k| format!("U{}", k)),
        list(60, &|k| format!("(U{0}, U{0})", k + 1)),
        list(61, &|k| format!("U{}", k))
    );
    rejected(&pairs, "реализация I[((U1", "(E0119)");
}

/// Слова отказа ограничены, какими бы ни были имена и типы: место повторяется у каждого метода, а
/// построенный тип бывает огромным.
#[test]
fn the_words_of_a_refusal_are_bounded() {
    let list = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
    let long = "N".repeat(50_000);
    let bytes = vec!["u8"; 50_000].join(", ");
    let services = list(5000, &|k| format!("s{}", k));
    let cases = [
        // имя интерфейса, перечисления, типа, аргумента и службы
        format!("interface {long} {{\n  func m(self: Self) -> i64 {{ }}\n}}"),
        format!("enum {long} {{ A(x: i64, x: i64) }}"),
        format!("struct {long} {{ }}\n\nfunc f(x: {long}) -> i64 {{\n  return copy x\n}}"),
        format!("func f[{long}](x: {long}) -> i64 {{\n  return copy x\n}}"),
        format!("func f() uses ({long}) {{ }}\n\nfunc g() {{\n  call f()\n}}"),
        // широкий тип — в сообщении, в месте и в имени вызываемого
        format!("func f(x: ({bytes})) -> i64 {{\n  return copy x\n}}"),
        format!("struct W[T] {{ x: T }}\n\nimpl W[({bytes})] {{\n  func m() -> i64 {{ }}\n}}"),
        format!("interface I {{ }}\n\nfunc f[T: I]() {{ }}\n\nfunc g() {{\n  call f[({bytes})]()\n}}"),
        format!("struct W[T] {{ x: T }}\n\nfunc f(x: W[({bytes}), u8]) {{ }}"),
        format!("struct W[T] {{ x: T }}\n\ntest \"t\" {{\n  x: W[({bytes})] = make W[({bytes})]()\n}}"),
        // набор требований — в аргументе типа
        format!("struct R[uses E] {{ x: i64 }}\n\nfunc f(x: R[uses ({services})]) -> i64 {{\n  return copy x\n}}"),
        format!("struct R[uses E without (s7)] {{ x: i64 }}\n\nfunc f(x: R[uses ({services})]) {{ }}"),
    ];
    for text in cases {
        let e = verify(&module(&text)).expect_err("отвергнут");
        let size = (e.at.chars().count(), e.message.chars().count());
        let start: String = text.chars().take(80).collect();
        assert!(size.0 < 1000 && size.1 < 3000, "{:?}\n{}…", size, start);
        assert!(e.at.contains('…') || e.message.contains('…'), "{}…", start);
    }
    // многоточие стоит на месте пропущенного — элементов, аргументов, пунктов
    let wide = vec!["u8"; 300].join(", ");
    let params = list(300, &|k| format!("T{}", k));
    let fields = list(300, &|k| format!("x{0}: T{0}", k));
    let cut = [
        (String::new(), format!("({wide})"), "u8, `…`) там"),
        (
            format!("struct V[{params}] {{ {fields} }}\n\n"),
            format!("V[{wide}]"),
            "u8, `…`] там",
        ),
        (
            "struct R[uses E] { x: i64 }\n\n".to_string(),
            format!("R[uses ({services})]"),
            ", `…`)] там",
        ),
    ];
    // записанное обрывается на 200-м знаке — знаке, а не байте, — и дальше не пишется ничего
    let name = "Ж".repeat(60);
    let text = format!(
        "struct {name} {{ }}\n\nstruct W[T] {{ x: T }}\n\nimpl W[({name}, {name}, {name}, {name})] {{\n  func m() -> i64 {{ }}\n}}"
    );
    let place = format!("метод (W[({name}, {name}, {name}, {}…).m", "Ж".repeat(11));
    rejected(&text, &place, "конец тела достижим");
    for (decl, ty, end) in cut {
        let text = format!("{decl}func f(x: {ty}) -> i64 {{\n  return copy x\n}}");
        rejected(&text, "функция f › 1", end);
    }
}

/// На каком бы шаге работа ни оборвалась, вердикт тот же, что без предела, или «не хватило шагов»:
/// недосчитанное не становится ни ответом, ни другой ошибкой.
#[test]
fn no_shortage_of_steps_changes_the_verdict() {
    // тело проверяется после всех объявлений и заметило бы нехватку за них — поэтому в первой
    // половине тел нет вовсе
    let decls = "
struct P { x: i64 }

struct W[T] { x: T }

struct Q[T: Same] { x: T }

struct R[uses E] { x: i64 }

interface Same { }

interface Low: std.Copy { }

interface High: Low { }

impl[T: High] Low for T { }

impl[uses E without (log)] Same for R[uses (E)] { }

impl[A: Same] Same for (A, i64) { }
";
    let code = "
func same[T: Same](x: T) { }

func eq[T: std.Eq](x: T) uses ((T as std.Eq).eq) { }

impl[uses E without (log, suspend)] std.Eq for R[uses (E)] {
  func eq(self: R[uses (E)], other: R[uses (E)]) -> bool uses (E) {
    return const true
  }
}
";
    // неверное — в конце модуля: что проверяется последним, то последним и обрывается
    let bare = [
        ("impl High for P { }", false),
        ("impl std.Copy for P { }\n\nimpl High for P { }", true),
        (
            "impl[T: std.Copy] std.Copy for W[T] { }\n\nimpl[T: Low] High for W[T] { }",
            true,
        ),
        (
            "impl[T: std.Copy] std.Copy for W[T] { }\n\nimpl[T: Same] High for W[T] { }",
            false,
        ),
        ("impl[T] std.Copy for W[T] { }", false),
        (
            "impl[T: std.Copy] std.Copy for W[T] { }\n\nimpl std.Copy for W[P] { }",
            false,
        ),
        ("struct Last { x: Q[W[P]] }", false),
        ("struct Last { x: Q[R[uses (log)]] }", false),
        ("struct Last { x: Q[(R[uses (net)], i64)] }", true),
        ("interface B: Same { }\n\nimpl[T] B for (T, i64) { }", false),
        (
            "interface B {\n  func m(self: Self, x: Q[(P, i64)])\n}",
            false,
        ),
        (
            "interface B[T: Same] { }\n\ninterface C[T: High]: B[T] { }",
            false,
        ),
        (
            "interface B[T: Same] { }\n\ninterface C: B[(R[uses (net)], i64)] { }",
            true,
        ),
        // границы: у требуемого интерфейса, одна из другой и через другой параметр
        (
            "interface L: std.Eq uses (log) { }\n\ninterface M[T: std.Eq uses (log, net)] { }\n\ninterface N[T: L]: M[T] { }\n\nimpl L for i64 { }",
            true,
        ),
        (
            "interface L: std.Eq uses (log) { }\n\ninterface M[T: std.Eq uses (net)] { }\n\ninterface N[T: L]: M[T] { }",
            false,
        ),
        (
            "struct S[T: std.Eq uses (log)] { x: T }\n\nstruct Last[T: std.Eq uses ((U as std.Eq).eq), U: std.Eq uses (log)] { x: S[T], y: U }",
            true,
        ),
        (
            "struct S[T: std.Eq uses (log)] { x: T }\n\nstruct Last[T: std.Eq uses ((U as std.Eq).eq), U: std.Eq uses (net)] { x: S[T], y: U }",
            false,
        ),
    ];
    let full = [
        (
            "interface B {
  func m[T: std.Eq](self: Self, x: T) uses ((T as std.Eq).eq) without (log)
}

impl B for P {
  func m[T: std.Eq](self: P, x: T) uses ((T as std.Eq).eq, net) without (log) { }
}",
            false,
        ),
        ("test \"t\" {\n  local a: Q[(R[uses (net)], i64)]\n}", true),
        ("test \"t\" {\n  local a: Q[(R[uses (log)], i64)]\n}", false),
        (
            "func f(x: (R[uses (net)], i64)) uses (net) {\n  call eq[(R[uses (net)], i64)](borrow x)\n}",
            true,
        ),
        (
            "func f(x: (R[uses (net)], i64)) {\n  call eq[(R[uses (net)], i64)](borrow x)\n}",
            false,
        ),
        (
            "func f(x: ((P, i64), i64)) {\n  call same[((P, i64), i64)](borrow x)\n}",
            false,
        ),
        (
            "func f(x: W[W[W[i64]]] take) {\n  y: W[W[W[i64]]] = move x\n  drop y\n}",
            true,
        ),
        (
            "func most[T: std.Eq uses (net)](x: T) { }\n\nfunc f(x: (R[uses (net)], i64)) {\n  call most[(R[uses (net)], i64)](borrow x)\n}",
            true,
        ),
        (
            "func most[T: std.Eq uses (net)](x: T) { }\n\nfunc f(x: (R[uses (net, fs)], i64)) {\n  call most[(R[uses (net, fs)], i64)](borrow x)\n}",
            false,
        ),
        (
            "impl[T: std.Copy and std.Eq uses ()] std.Copy for W[T] { }\n\nfunc f(x: W[i64]) -> W[i64] {\n  return copy x\n}",
            true,
        ),
        (
            "impl[T: std.Copy and std.Eq uses ()] std.Copy for W[T] { }\n\nfunc f(x: W[R[uses (net)]]) -> W[R[uses (net)]] {\n  return copy x\n}",
            false,
        ),
    ];
    let bare = bare.map(|(end, ok)| (format!("{}\n{}", decls, end), ok));
    let full = full.map(|(end, ok)| (format!("{}{}\n{}", decls, code, end), ok));
    for (text, ok) in bare.iter().chain(&full) {
        let m = module(text);
        let verdict = verify(&m);
        assert_eq!(verdict.is_ok(), *ok, "{:?}\n{}", verdict, text);
        let mut steps = 0;
        loop {
            match verify_with_steps(&m, steps) {
                r if r == verdict => break,
                Err(e) if e.message.contains("не хватило шагов") => steps += 1,
                r => panic!(
                    "шагов {}: {:?}, а без предела {:?}\n{}",
                    steps, r, verdict, text
                ),
            }
        }
        assert!(steps > 0, "{}", text);
    }
}

/// `Eq` и `Ord` у кортежей и массивов — по элементам, как простота; у `()`, дробных и `bool`
/// порядка нет.
#[test]
fn tuples_and_arrays_compare_by_parts() {
    let base = "
struct P { x: i64 }

impl std.Eq for P {
  func eq(self: P, other: P) -> bool uses (crash, log) {
    t0: i64 = add.i64(copy self.x, const 1)
    t1: i64 = add.i64(copy other.x, const 1)
    t2: bool = eq.i64(copy t0, copy t1)
    return copy t2
  }
}

func same[T: std.Eq](a: T, b: T) -> bool uses ((T as std.Eq).eq) {
  t0: (T, T) = call pair[T](borrow a)
  t1: bool = call ((T, T) as std.Eq).eq(borrow t0, borrow t0)
  drop t0
  return copy t1
}

func pair[T: std.Eq](a: T) -> (T, T) without (crash) {
  loop L0 [held:] { }
}

func least[T: std.Ord](a: T, b: T) -> std.Order uses ((T as std.Ord).cmp) {
  t0: std.Order = call (T as std.Ord).cmp(borrow a, borrow b)
  return copy t0
}

func use_p(a: (P, i64), b: (P, i64)) -> bool uses (log, crash) {
  t0: bool = call ((P, i64) as std.Eq).eq(borrow a, borrow b)
  return copy t0
}

func check(b: bool) uses (crash) {
  if b { } else {
    crash \"нет\"
  } [held:]
}

test \"t\" {
  a: (i64, (u8, char)) = tuple(const 1, copy t9)
  b: (i64, (u8, char)) = tuple(const 1, copy t8)
  t0: std.Order = call least[(i64, (u8, char))](copy a, copy b)
  switch t0 {
    case Less { }
    else {
      crash \"порядок\"
    }
  } [held: t8, t9, x, y]
  t1: bool = call (Array[(u8, char), 2] as std.Eq).eq(copy x, copy y)
  t2: bool = not.bool(copy t1)
  call check(copy t2)
  p: P = make P(x: const 1)
  q: P = make P(x: const 1)
  v: (P, i64) = tuple(move p, const 3)
  w: (P, i64) = tuple(move q, const 3)
  t3: bool = call use_p(borrow v, borrow w)
  call check(copy t3)
  drop v
  drop w
}
"
    .replace(
        "  a: (i64, (u8, char)) =",
        "  t9: (u8, char) = tuple(const 2, const 'a')\n  t8: (u8, char) = tuple(const 2, const 'b')\n  x: Array[(u8, char), 2] = array(copy t9, copy t9)\n  y: Array[(u8, char), 2] = array(copy t9, copy t8)\n  a: (i64, (u8, char)) =",
    );
    spoils(
        &base,
        &[
            (
                "call least[(i64, (u8, char))](copy a, copy b)",
                "call least[(i64, (u8, bool))](copy a, copy b)",
                "тест «t» › 7",
                "ограничение T: std.Ord не выполнено для (i64, (u8, bool)) (E0277)",
            ),
            (
                "call least[(i64, (u8, char))](copy a, copy b)",
                "call least[()](const (), const ())",
                "тест «t» › 7",
                "ограничение T: std.Ord не выполнено для () (E0277)",
            ),
            (
                "call (Array[(u8, char), 2] as std.Eq).eq",
                "call (Array[(f32, char), 2] as std.Eq).eq",
                "тест «t» › 9",
                "Array[(f32, char), 2] не реализует std.Eq (E0277)",
            ),
            (
                "call (Array[(u8, char), 2] as std.Eq).eq",
                "call (Array[(u8, char), 2] as std.Eq).ne",
                "тест «t» › 9",
                "у интерфейса std.Eq нет метода ne",
            ),
            // требования — объединение требований элементов
            (
                "func use_p(a: (P, i64), b: (P, i64)) -> bool uses (log, crash) {",
                "func use_p(a: (P, i64), b: (P, i64)) -> bool uses (crash) {",
                "функция use_p › 1",
                "вызов ((P, i64) as std.Eq).eq требует log, а в требованиях функции этого нет",
            ),
            (
                "func same[T: std.Eq](a: T, b: T) -> bool uses ((T as std.Eq).eq) {",
                "func same[T: std.Eq](a: T, b: T) -> bool {",
                "функция same › 2",
                "требует (T as std.Eq).eq, а в требованиях функции этого нет",
            ),
        ],
    );
}

// ───────── правило 6: требования ─────────

const REQS: &str = "
struct P { x: i64 }

struct Pair[T] { a: T, b: T }

struct Router[uses E] { hits: u64 }

interface Store {
  func save(self: Self, k: i64) uses (fs)
  func size(self: Self) -> i64 without (crash, net)
  func both(self: Self) uses (fs, crash) {
    t0: i64 = call (Self as Store).size(borrow self)
    call (Self as Store).save(borrow self, copy t0)
  }
}

impl Store for P {
  func save(self: P, k: i64) uses (crash) {
    t0: i64 = add.i64(copy k, const 1)
  }
  func size(self: P) -> i64 {
    return const 1
  }
}

impl std.Eq for P {
  func eq(self: P, other: P) -> bool uses (log) {
    call note()
    return const true
  }
}

impl[T: std.Eq] std.Eq for Pair[T] {
  func eq(self: Pair[T], other: Pair[T]) -> bool uses ((T as std.Eq).eq) {
    t0: bool = call (T as std.Eq).eq(borrow self.a, borrow other.a)
    return copy t0
  }
}

func note() uses (log) { }

func save_all[T: Store](x: T) uses (fs, crash) {
  call (T as Store).both(borrow x)
}

func known(x: P) uses (crash) {
  call (P as Store).save(borrow x, const 1)
}

func eq2[T: std.Eq](a: Pair[T]) -> bool uses ((T as std.Eq).eq) {
  t0: bool = call (Pair[T] as std.Eq).eq(borrow a, borrow a)
  return copy t0
}

func eq_p(a: Pair[P]) -> bool uses (log) {
  t0: bool = call eq2[P](borrow a)
  return copy t0
}

func run[uses E](r: Router[uses (E)]) uses (E) { }

func calm[uses E without (suspend)](r: Router[uses (E)]) uses (E) { }

func quiet[T: std.Eq, uses E](a: T, r: Router[uses (E)]) uses ((T as std.Eq).eq, E) without (log, net) {
  t0: bool = call (T as std.Eq).eq(borrow a, borrow a)
  await call run[uses (E)](borrow r)
}

func quieter[T: std.Eq, uses E](a: T, r: Router[uses (E)]) uses ((T as std.Eq).eq, E) without (log, net) {
  await call quiet[T, uses (E)](borrow a, borrow r)
}

func sleep() uses (suspend) { }

func nap() uses (suspend, fs) {
  await call sleep()
}

func wide() -> i64 uses (crash, fs, extra) {
  return const 1
}

func small(x: u8, a: Array[i64, 2]) -> u16 without (crash) {
  t0: u16 = conv.u8.u16(copy x)
  t1: f64 = conv.i64.f64(const 3)
  t2: f64 = div.f64(copy t1, const 0.0)
  return copy t0
}

test \"t\" {
  p: P = make P(x: const 1)
  call save_all[P](borrow p)
  call known(borrow p)
  r: Router[uses (fs)] = make Router[uses (fs)](hits: const 0)
  call run[uses (fs)](borrow r)
  call calm[uses (fs)](borrow r)
  call quieter[i64, uses (fs)](const 1, borrow r)
  drop r
  drop p
  await call nap()
}
";

#[test]
fn requirements_are_checked() {
    spoils(
        REQS,
        &[
            // требования поднимаются (7.13)
            (
                "func save_all[T: Store](x: T) uses (fs, crash)",
                "func save_all[T: Store](x: T) uses (crash)",
                "функция save_all › 1",
                "вызов (T as Store).both требует fs, а в требованиях функции этого нет",
            ),
            (
                "func save_all[T: Store](x: T) uses (fs, crash)",
                "func save_all[T: Store](x: T) uses (fs)",
                "функция save_all › 1",
                "вызов (T as Store).both требует crash",
            ),
            (
                "  func eq(self: P, other: P) -> bool uses (log) {",
                "  func eq(self: P, other: P) -> bool {",
                "метод (P as std.Eq).eq › 1",
                "вызов note требует log",
            ),
            (
                "func nap() uses (suspend, fs) {",
                "func nap() uses (fs) {",
                "функция nap › 1",
                "вызов sleep требует suspend",
            ),
            (
                "func quieter[T: std.Eq, uses E](a: T, r: Router[uses (E)]) uses ((T as std.Eq).eq, E)",
                "func quieter[T: std.Eq, uses E](a: T, r: Router[uses (E)]) uses ((T as std.Eq).eq)",
                "функция quieter › 1",
                "требует E, а в требованиях функции этого нет",
            ),
            // у параметра пункт остаётся, у известного типа раскрывается
            (
                "func eq2[T: std.Eq](a: Pair[T]) -> bool uses ((T as std.Eq).eq) {",
                "func eq2[T: std.Eq](a: Pair[T]) -> bool {",
                "функция eq2 › 1",
                "вызов (Pair[T] as std.Eq).eq требует (T as std.Eq).eq",
            ),
            (
                "func eq_p(a: Pair[P]) -> bool uses (log) {",
                "func eq_p(a: Pair[P]) -> bool {",
                "функция eq_p › 1",
                "вызов eq2[P] требует log",
            ),
            (
                "func eq_p(a: Pair[P]) -> bool uses (log) {",
                "func eq_p(a: Pair[P]) -> bool uses ((P as std.Eq).eq) {",
                "функция eq_p",
                "тип известен, и вместо пункта пишут требования найденного метода",
            ),
            // пункт (T as I).m — у языкового интерфейса, у его метода и при выполненном T: I
            (
                "func save_all[T: Store](x: T) uses (fs, crash)",
                "func save_all[T: Store](x: T) uses (fs, crash, (T as Store).both)",
                "функция save_all",
                "так пишут только требования языкового интерфейса",
            ),
            (
                "-> bool uses ((T as std.Eq).eq) {\n  t0: bool = call (Pair[T]",
                "-> bool uses ((T as std.Eq).ne) {\n  t0: bool = call (Pair[T]",
                "функция eq2",
                "у интерфейса std.Eq нет метода ne",
            ),
            (
                "-> bool uses ((T as std.Eq).eq) {\n  t0: bool = call (Pair[T]",
                "-> bool uses ((T as std.Ord).cmp, (T as std.Eq).eq) {\n  t0: bool = call (Pair[T]",
                "функция eq2",
                "из ограничений не следует, что T реализует std.Ord (E0277)",
            ),
            (
                "call run[uses (fs)](borrow r)",
                "call run[uses ((i64 as std.Eq).eq)](borrow r)",
                "тест «t» › 5",
                "требования метода пишут только в uses и without функции",
            ),
            // граница интерфейса (7.17): crash ею не ограничен, пока метод его не запретил
            (
                "  func save(self: P, k: i64) uses (crash) {",
                "  func save(self: P, k: i64) uses (crash, net) {",
                "реализация Store для P, метод save",
                "требование net за границей интерфейса",
            ),
            (
                "  func size(self: P) -> i64 {",
                "  func size(self: P) -> i64 uses (crash) {",
                "реализация Store для P, метод size",
                "требование crash",
            ),
            // запреты идут вниз (7.19)
            (
                "uses (crash, fs, extra) {",
                "uses (crash, fs, extra) without (net, fs) {",
                "функция wide",
                "fs и в требованиях uses, и в запретах without",
            ),
            (
                "call quieter[i64, uses (fs)](const 1, borrow r)",
                "call quieter[P, uses (fs)](borrow p, borrow r)",
                "тест «t» › 7",
                "требование log встречает запрет log",
            ),
            (
                "without (log, net) {\n  await call quiet",
                "without (net) {\n  await call quiet",
                "функция quieter › 1",
                "встречает запрет log",
            ),
            (
                "without (log, net) {\n  await call quiet",
                "{\n  await call quiet",
                "функция quieter › 1",
                "встречает запрет",
            ),
            // await у переменной требований и у приостановки (12.72)
            (
                "  await call run[uses (E)](borrow r)\n",
                "  call run[uses (E)](borrow r)\n",
                "функция quiet › 2",
                "вызов run[uses (E)] без await, а среди его требований E (12.72)",
            ),
            (
                "  await call sleep()\n",
                "  call sleep()\n",
                "функция nap › 1",
                "вызов sleep без await, а среди его требований suspend (12.72)",
            ),
            // запрет приостановки у самой переменной
            (
                "func calm[uses E without (suspend)](r: Router[uses (E)]) uses (E) { }",
                "func calm[uses E without (suspend)](r: Router[uses (E)]) uses (E) { }\n\nfunc bad[uses E](r: Router[uses (E)]) uses (E) {\n  await call calm[uses (E)](borrow r)\n}",
                "функция bad › 1",
                "uses (E) для E: E встречает запрет suspend",
            ),
            // метод языкового интерфейса не приостанавливается: у == нет места для await
            (
                "  func eq(self: P, other: P) -> bool uses (log) {",
                "  func eq(self: P, other: P) -> bool uses (log, suspend) {",
                "реализация std.Eq для P, метод eq",
                "требование suspend: метод языкового интерфейса не приостанавливается",
            ),
            // место возможной аварии
            (
                "  func save(self: P, k: i64) uses (crash) {",
                "  func save(self: P, k: i64) {",
                "метод (P as Store).save › 1",
                "add.i64: здесь возможна авария, а в требованиях функции нет crash",
            ),
            (
                "  t0: u16 = conv.u8.u16(copy x)\n",
                "  t9: i64 = copy a[0]\n  t0: u16 = conv.u8.u16(copy x)\n",
                "функция small › 1",
                "элемент массива a[0]: здесь возможна авария",
            ),
            (
                "  t0: u16 = conv.u8.u16(copy x)\n",
                "  t9: i8 = conv.u8.i8(copy x)\n  t0: u16 = conv.u8.u16(copy x)\n",
                "функция small › 1",
                "conv.u8.i8: здесь возможна авария",
            ),
            (
                "  return copy t0\n}\n\ntest",
                "  crash \"нет\"\n}\n\ntest",
                "функция small › 4",
                "crash: здесь возможна авария",
            ),
        ],
    );
}

#[test]
fn prohibitions_hold_for_every_argument() {
    // запрет метода реализации, которого у метода интерфейса нет, вызов через интерфейс не увидит
    rejected(
        "
struct P { }

interface I {
  func m[uses E](self: Self) uses (E)
}

impl I for P {
  func m[uses F](self: P) uses (F) without (net) { }
}
",
        "реализация I для P, метод m",
        "требование F встречает запрет net при каких-то аргументах",
    );
    rejected(
        "struct P { }\n\ninterface I {\n  func m[uses E](self: Self) uses (E)\n}\n\nimpl I for P {\n  func m[uses F](self: P) uses (F) without (suspend) { }\n}",
        "реализация I для P, метод m",
        "требование F встречает запрет suspend при каких-то аргументах",
    );
    rejected(
        "struct R[uses E] { }\n\nimpl[uses E without (suspend)] std.Eq for R[uses (E)] {\n  func eq(self: R[uses (E)], other: R[uses (E)]) -> bool uses (E) without (net) {\n    return const true\n  }\n}",
        "реализация std.Eq для R[uses (E)], метод eq",
        "требование E встречает запрет net при каких-то аргументах",
    );
    // а если он есть и там, его проверяет каждый вызов
    let ok = "
struct P { }

interface I {
  func m[uses E](self: Self) uses (E) without (net)
}

impl I for P {
  func m[uses F](self: P) uses (F) without (net) { }
}

func f[T: I, uses E](x: T) uses (E, crash) without (net) {
  await call (T as I).m[uses (E)](borrow x)
}

test \"t\" {
  p: P = make P()
  call f[P, uses (fs)](borrow p)
  call (P as I).m[uses (fs)](borrow p)
  drop p
}
";
    spoils(
        ok,
        &[
            (
                "call (P as I).m[uses (fs)]",
                "call (P as I).m[uses (fs, net)]",
                "тест «t» › 3",
                "требование net встречает запрет net",
            ),
            (
                "uses (E, crash) without (net) {",
                "uses (E, crash) {",
                "функция f › 1",
                "требование E встречает запрет net",
            ),
        ],
    );
    // запретом бывает и переменная: в её набор может попасть всё, что ей самой не запрещено
    spoils(
        "
func quiet[uses F]() uses (net) without (F) { }

func apart[uses G without (net)]() uses (net) {
  call quiet[uses (G)]()
}

func both[uses G]() uses (net) without (G) {
  call quiet[uses (G)]()
}

test \"t\" {
  call apart[uses (fs)]()
  call both[uses (fs)]()
}
",
        &[
            (
                "apart[uses G without (net)]",
                "apart[uses G]",
                "функция apart › 1",
                "требование net встречает запрет G",
            ),
            (
                "uses (net) without (G) {",
                "uses (net) {",
                "функция both › 1",
                "требование net встречает запрет G",
            ),
            (
                "call both[uses (fs)]()",
                "call both[uses (net)]()",
                "тест «t» › 2",
                "требование net встречает запрет net",
            ),
        ],
    );
    // требования чужого eq за границей интерфейса программы: их не видно при вызове через него
    rejected(
        "
struct Pair[T] { a: T, b: T }

interface Same {
  func same(self: Self) -> bool
}

impl[T: std.Eq] Same for Pair[T] {
  func same(self: Pair[T]) -> bool uses ((T as std.Eq).eq) {
    t0: bool = call (T as std.Eq).eq(borrow self.a, borrow self.b)
    return copy t0
  }
}
",
        "реализация Same для Pair[T], метод same",
        "требование (T as std.Eq).eq за границей интерфейса",
    );
    // переменная с запретом и набор без запретов
    accepted(
        "
struct Router[uses E without (suspend)] { hits: u64 }

func f[uses E without (suspend, net)](r: Router[uses (E)]) uses (E) without (net) {
  call g[uses (E)]()
}

func g[uses F without (suspend)]() uses (F) { }
",
    );
    rejected(
        "struct Router[uses E without (suspend)] { hits: u64 }\n\nfunc f[uses E](r: Router[uses (E)]) { }",
        "функция f",
        "тип Router[uses (E)]: uses (E) для E: E встречает запрет suspend",
    );
}

/// Реализация подходит, только если выполнены и запреты её переменных требований: иначе `T: std.Eq`
/// получил бы метод, который приостанавливается, а вызов через `T` написан без `await`.
#[test]
fn an_impl_applies_only_within_its_prohibitions() {
    spoils(
        "
struct R[uses E] { x: i64 }

impl[uses E without (suspend)] std.Eq for R[uses (E)] {
  func eq(self: R[uses (E)], other: R[uses (E)]) -> bool uses (E) {
    t: bool = eq.i64(copy self.x, copy other.x)
    return copy t
  }
}

func same[T: std.Eq](x: T) -> bool uses ((T as std.Eq).eq) {
  t: bool = call (T as std.Eq).eq(borrow x, borrow x)
  return copy t
}

func inner[uses F without (suspend, net)](r: R[uses (F)]) -> bool uses (F) {
  t: bool = call same[R[uses (F)]](borrow r)
  return copy t
}

func go(r: R[uses (fs)]) -> bool uses (fs) {
  t: bool = call same[R[uses (fs)]](borrow r)
  return copy t
}

test \"t\" {
  r: R[uses (fs)] = make R[uses (fs)](x: const 1)
  t0: bool = call go(borrow r)
  t1: bool = call inner[uses (fs)](borrow r)
  drop r
}
",
        &[
            (
                "func go(r: R[uses (fs)]) -> bool uses (fs) {\n  t: bool = call same[R[uses (fs)]](borrow r)",
                "func go(r: R[uses (suspend)]) -> bool uses (suspend) {\n  t: bool = await call same[R[uses (suspend)]](borrow r)",
                "функция go › 1",
                "вызов same[R[uses (suspend)]]: ограничение T: std.Eq не выполнено для R[uses (suspend)] (E0277)",
            ),
            (
                "func go(r: R[uses (fs)]) -> bool uses (fs) {\n  t: bool = call same[R[uses (fs)]](borrow r)",
                "func go(r: R[uses (suspend)]) -> bool uses (suspend) {\n  t: bool = await call (R[uses (suspend)] as std.Eq).eq(borrow r, borrow r)",
                "функция go › 1",
                "R[uses (suspend)] не реализует std.Eq (E0277)",
            ),
            (
                "inner[uses F without (suspend, net)]",
                "inner[uses F without (net)]",
                "функция inner › 1",
                "ограничение T: std.Eq не выполнено для R[uses (F)] (E0277)",
            ),
        ],
    );
    // простой тип — тоже только в пределах запретов: здесь одна переменная запрещена другой
    let copies = |a: &str, b: &str| {
        format!(
            "struct R[uses E, uses F] {{ x: i64 }}\n\nimpl[uses E, uses F without (E)] std.Copy for R[uses (E), uses (F)] {{ }}\n\nfunc f(r: R[{a}, {b}]) -> R[{a}, {b}] {{\n  return copy r\n}}"
        )
    };
    accepted(&copies("uses (net)", "uses (fs)"));
    accepted(&copies("uses (net)", "uses ()"));
    rejected(
        &copies("uses (net)", "uses (fs, net)"),
        "функция f › 1",
        "copy r: тип R[uses (net), uses (net, fs)] не простой",
    );
}

// ───────── граница требований у ограничения ─────────

/// `Same` сравнивает два значения `T`, а о сравнении в его обещании ни слова. `Log` сравнивает
/// себя через `fs`, `Num` может дать аварию, а у `i64` не бывает ни того, ни другого.
const SAME: &str = "
interface Same {
  func same(self: Self) -> bool
}

struct Pair[T] { a: T, b: T }

impl[T: std.Eq uses (crash)] Same for Pair[T] {
  func same(self: Pair[T]) -> bool uses ((T as std.Eq).eq) {
    t: bool = call (T as std.Eq).eq(borrow self.a, borrow self.b)
    return copy t
  }
}

struct Log { n: i64 }

impl std.Eq for Log {
  func eq(self: Log, other: Log) -> bool uses (fs) {
    t: bool = eq.i64(copy self.n, copy other.n)
    return copy t
  }
}

struct Num { n: i64 }

impl std.Eq for Num {
  func eq(self: Num, other: Num) -> bool uses (crash) {
    d: i64 = sub.i64(copy self.n, copy other.n)
    t: bool = eq.i64(copy d, const 0)
    return copy t
  }
}

func ask[S: Same](s: S) -> bool uses (crash) {
  t: bool = call (S as Same).same(borrow s)
  return copy t
}
";

/// Обобщённая реализация подходит только тем аргументам, чьи требования укладываются в обещание
/// интерфейса: условие записано границей у ограничения. У известного типа оно проверяется сразу,
/// у параметра — поднимается в сигнатуру вызывающей функции.
#[test]
fn an_impl_applies_only_where_requirements_fit_the_promise() {
    let base = format!(
        "{SAME}
func up[A: std.Eq uses (crash)](p: Pair[A]) -> bool uses ((A as std.Eq).eq, crash) {{
  t: bool = call (Pair[A] as Same).same(borrow p)
  u: bool = call ask[Pair[A]](borrow p)
  return copy t
}}

test \"t\" {{
  p: Pair[i64] = make Pair[i64](a: const 1, b: const 1)
  t0: bool = call (Pair[i64] as Same).same(borrow p)
  t1: bool = call ask[Pair[i64]](borrow p)
  t2: bool = call up[i64](borrow p)
  drop p
  n: Num = make Num(n: const 1)
  m: Num = make Num(n: const 1)
  q: Pair[Num] = make Pair[Num](a: move n, b: move m)
  t3: bool = call up[Num](borrow q)
  drop q
  i: Log = make Log(n: const 1)
  t4: bool = call (Log as std.Eq).eq(borrow i, borrow i)
  drop i
}}
"
    );
    spoils(
        &base,
        &[
            // без границы требования метода не видны при вызове через интерфейс
            (
                "impl[T: std.Eq uses (crash)] Same",
                "impl[T: std.Eq] Same",
                "реализация Same для Pair[T], метод same",
                "требование (T as std.Eq).eq за границей интерфейса",
            ),
            (
                "impl[T: std.Eq uses (crash)] Same",
                "impl[T: std.Eq uses (crash, fs)] Same",
                "реализация Same для Pair[T], метод same",
                "требование (T as std.Eq).eq за границей интерфейса",
            ),
            // а с ней тип, который в неё не укладывается, интерфейса не реализует
            (
                "impl[T: std.Eq uses (crash)] Same",
                "impl[T: std.Eq uses ()] Same",
                "функция up › 1",
                "Pair[A] не реализует Same (E0277)",
            ),
            (
                "  i: Log = make Log(n: const 1)\n",
                "  i: Log = make Log(n: const 1)\n  local w: Pair[Log]\n  t5: bool = call (Pair[Log] as Same).same(borrow w)\n",
                "тест «t» › 13",
                "Pair[Log] не реализует Same (E0277)",
            ),
            (
                "  i: Log = make Log(n: const 1)\n",
                "  i: Log = make Log(n: const 1)\n  local w: Pair[Log]\n  t5: bool = call ask[Pair[Log]](borrow w)\n",
                "тест «t» › 13",
                "ограничение S: Same не выполнено для Pair[Log] (E0277)",
            ),
            // условие поднимается к вызывающей функции и сверяется у её вызовов
            (
                "func up[A: std.Eq uses (crash)]",
                "func up[A: std.Eq]",
                "функция up › 1",
                "Pair[A] не реализует Same (E0277)",
            ),
            (
                "  i: Log = make Log(n: const 1)\n",
                "  i: Log = make Log(n: const 1)\n  local w: Pair[Log]\n  t5: bool = call up[Log](borrow w)\n",
                "тест «t» › 13",
                "ограничение A: (Log as std.Eq).eq требует fs, а граница — uses (crash)",
            ),
            // метод, который обещает обойтись без аварии, и от T требует того же
            (
                "  func same(self: Self) -> bool\n",
                "  func same(self: Self) -> bool without (crash)\n",
                "реализация Same для Pair[T], метод same",
                "требование (T as std.Eq).eq встречает запрет crash",
            ),
        ],
    );
    // уже граница вызывающей — шире то, что ей обещано
    accepted(
        &base
            .replace(
                "func up[A: std.Eq uses (crash)]",
                "func up[A: std.Eq uses ()]",
            )
            .replace("  t3: bool = call up[Num](borrow q)\n", ""),
    );
    // без аварии: `i64` подходит, а `Num` — нет
    let calm = SAME
        .replace("-> bool\n}", "-> bool without (crash)\n}")
        .replace("impl[T: std.Eq uses (crash)]", "impl[T: std.Eq uses ()]");
    let call = |t: &str| {
        format!("{calm}\nfunc f(p: Pair[{t}]) -> bool {{\n  t: bool = call (Pair[{t}] as Same).same(borrow p)\n  return copy t\n}}")
    };
    accepted(&call("i64"));
    rejected(
        &call("Num"),
        "функция f › 1",
        "Pair[Num] не реализует Same (E0277)",
    );
}

/// Граница — знание о параметре: из неё следует, что его методам нужно не больше записанного.
/// Одна ведёт к другой, но круг ничего не доказывает.
#[test]
fn limits_follow_from_each_other() {
    let up = |generics: &str| {
        format!(
            "{SAME}\nfunc up[{generics}](p: Pair[A]) -> bool uses ((A as std.Eq).eq, crash) {{\n  t: bool = call (Pair[A] as Same).same(borrow p)\n  return copy t\n}}"
        )
    };
    let no = |generics: &str| {
        rejected(
            &up(generics),
            "функция up › 1",
            "Pair[A] не реализует Same (E0277)",
        )
    };
    let method = |t: &str| format!("({t} as std.Eq).eq");
    // через границу другого параметра — и через две
    accepted(&up(&format!(
        "A: std.Eq uses ({}), B: std.Eq uses (crash)",
        method("B")
    )));
    accepted(&up(&format!(
        "A: std.Eq uses ({}, crash), B: std.Eq uses ({}), C: std.Eq uses ()",
        method("B"),
        method("C")
    )));
    no(&format!("A: std.Eq uses ({}), B: std.Eq", method("B")));
    no(&format!(
        "A: std.Eq uses ({}), B: std.Eq uses (fs)",
        method("B")
    ));
    // нужны все пункты границы, а границ хватает одной
    no(&format!(
        "A: std.Eq uses ({}, {}), B: std.Eq uses (crash), C: std.Eq",
        method("B"),
        method("C")
    ));
    accepted(&up("A: std.Eq uses (fs) and std.Eq uses (crash)"));
    accepted(&up("A: std.Eq uses (crash) and std.Eq uses (fs)"));
    accepted(&up(&format!(
        "A: std.Eq uses ({}) and std.Eq uses ({}), B: std.Eq, C: std.Eq uses (crash)",
        method("B"),
        method("C")
    )));
    no(&format!(
        "A: std.Eq uses ({}) and std.Eq uses ({}), B: std.Eq, C: std.Eq",
        method("B"),
        method("C")
    ));
    // круг
    no(&format!(
        "A: std.Eq uses ({}), B: std.Eq uses ({})",
        method("B"),
        method("A")
    ));
    no(&format!("A: std.Eq uses ({})", method("A")));
    accepted(&up(&format!(
        "A: std.Eq uses ({}), B: std.Eq uses ({}) and std.Eq uses (crash)",
        method("B"),
        method("A")
    )));
    // граница — у методов своего интерфейса: об `eq` граница `std.Ord` не говорит ничего
    no("A: std.Ord uses (crash)");
    accepted(&up("A: std.Ord uses (fs) and std.Eq uses (crash)"));
    // переменная — тоже пункт: её набор известен только у вызова
    no("A: std.Eq uses (E), uses E");
    no("A: std.Eq uses (E), uses E without (fs)");
}

/// У каждой из нескольких границ своё обещание: аргумент обязан уложиться во все. Переменные и
/// методы других параметров в границе раскрываются у вызова.
#[test]
fn arguments_fit_every_limit() {
    let base = format!(
        "{SAME}
func both[A: std.Eq uses (crash) and std.Eq uses (crash, fs)](a: A) {{ }}

func given[A: std.Eq uses (E), uses E](a: A) {{ }}

func than[A: std.Eq uses ((B as std.Eq).eq), B: std.Eq](a: A, b: B) {{ }}

func from[A: std.From[B] uses (crash), B](a: A, b: B) {{ }}

struct Meters {{ n: i64 }}

impl std.From[i64] for Meters {{
  func from(value: i64 take) -> Meters {{
    m: Meters = make Meters(n: copy value)
    return move m
  }}
}}

impl std.From[u8] for Meters {{
  func from(value: u8 take) -> Meters uses (fs) {{
    m: Meters = make Meters(n: const 0)
    return move m
  }}
}}

test \"t\" {{
  l: Log = make Log(n: const 1)
  n: Num = make Num(n: const 1)
  e: Meters = make Meters(n: const 1)
  call both[Num](borrow n)
  call given[Log, uses (fs)](borrow l)
  call given[Num, uses (fs, crash)](borrow n)
  call than[Log, Log](borrow l, borrow l)
  call than[i64, Num](const 1, borrow n)
  call than[(Log, i64), Array[Log, 2]](borrow pair, borrow two)
  call from[Meters, i64](borrow e, const 1)
  drop e
  drop n
  drop l
  drop pair
  drop two
}}
"
    );
    let base = base.replace(
        "  call both[Num](borrow n)\n",
        "  l1: Log = make Log(n: const 1)\n  l2: Log = make Log(n: const 1)\n  l3: Log = make Log(n: const 1)\n  pair: (Log, i64) = tuple(move l1, const 1)\n  two: Array[Log, 2] = array(move l2, move l3)\n  call both[Num](borrow n)\n",
    );
    spoils(
        &base,
        &[
            (
                "call both[Num](borrow n)",
                "call both[Log](borrow l)",
                "тест «t» › 9",
                "ограничение A: (Log as std.Eq).eq требует fs, а граница — uses (crash)",
            ),
            (
                "call given[Log, uses (fs)]",
                "call given[Log, uses (crash)]",
                "тест «t» › 10",
                "ограничение A: (Log as std.Eq).eq требует fs, а граница — uses (crash)",
            ),
            (
                "call given[Num, uses (fs, crash)]",
                "call given[Num, uses ()]",
                "тест «t» › 11",
                "ограничение A: (Num as std.Eq).eq требует crash, а граница — uses ()",
            ),
            (
                "call than[Log, Log](borrow l, borrow l)",
                "call than[Log, Num](borrow l, borrow n)",
                "тест «t» › 12",
                "ограничение A: (Log as std.Eq).eq требует fs, а граница — uses ((Num as std.Eq).eq)",
            ),
            (
                "call than[(Log, i64), Array[Log, 2]](borrow pair, borrow two)",
                "call than[(Log, i64), i64](borrow pair, const 1)",
                "тест «t» › 14",
                "ограничение A: ((Log, i64) as std.Eq).eq требует fs, а граница — uses ((i64 as std.Eq).eq)",
            ),
            (
                "call from[Meters, i64](borrow e, const 1)",
                "call from[Meters, u8](borrow e, const 1)",
                "тест «t» › 15",
                "ограничение A: (Meters as std.From[u8]).from требует fs, а граница — uses (crash)",
            ),
        ],
    );
}

/// Граница у требуемого интерфейса: её держит каждый, кто интерфейс реализует, — и на неё
/// опирается тело по умолчанию и всякий, кому дан этот интерфейс.
#[test]
fn required_interfaces_may_be_limited() {
    let base = format!(
        "{SAME}
func ask_two[A: std.Eq uses (crash)](a: A, b: A) -> bool uses ((A as std.Eq).eq) {{
  t: bool = call (A as std.Eq).eq(borrow a, borrow b)
  return copy t
}}

interface Mark: std.Eq uses (crash) {{
  func marked(self: Self) -> bool uses ((Self as std.Eq).eq) {{
    t: bool = call ask_two[Self](borrow self, borrow self)
    return copy t
  }}
}}

impl Mark for Num {{ }}

impl[T: std.Eq uses (crash)] std.Eq for Pair[T] {{
  func eq(self: Pair[T], other: Pair[T]) -> bool uses ((T as std.Eq).eq) {{
    t: bool = call (T as std.Eq).eq(borrow self.a, borrow other.a)
    return copy t
  }}
}}

impl[T: std.Eq uses (crash)] Mark for Pair[T] {{ }}

interface Deep: Mark {{ }}

func by_mark[M: Deep](p: Pair[M]) -> bool uses ((M as std.Eq).eq, crash) {{
  t: bool = call (Pair[M] as Same).same(borrow p)
  return copy t
}}

struct Only[T: std.Eq uses (crash)] {{ x: T }}

interface Holds[X: std.Eq uses (crash)] {{ }}

impl[X: std.Eq uses ()] Holds[X] for i64 {{ }}

func holds[H: Holds[X], X: std.Eq uses (crash)](h: H, x: Only[X]) {{ }}

test \"t\" {{
  n: Num = make Num(n: const 1)
  t0: bool = call (Num as Mark).marked(borrow n)
  drop n
  o: Only[i64] = make Only[i64](x: const 1)
  call holds[i64, i64](const 1, borrow o)
  drop o
}}
"
    );
    spoils(
        &base,
        &[
            (
                "impl Mark for Num { }",
                "impl Mark for Log { }",
                "реализация Mark для Log",
                "(Log as std.Eq).eq требует fs, а граница — uses (crash); её требует Mark",
            ),
            (
                "interface Mark: std.Eq uses (crash) {",
                "interface Mark: std.Eq {",
                "функция by_mark › 1",
                "Pair[M] не реализует Same (E0277)",
            ),
            (
                "impl[T: std.Eq uses (crash)] Mark for Pair[T] { }",
                "impl[T: std.Eq] Mark for Pair[T] { }",
                "реализация Mark для Pair[T]",
                "Pair[T] не реализует std.Eq, а его требует Mark (E0277)",
            ),
            (
                "interface Deep: Mark { }",
                "interface Deep: std.Eq { }",
                "функция by_mark › 1",
                "Pair[M] не реализует Same (E0277)",
            ),
            // тип и интерфейс с границей у параметра
            (
                "  o: Only[i64] = make Only[i64](x: const 1)\n",
                "  local w: Only[Log]\n  o: Only[i64] = make Only[i64](x: const 1)\n",
                "тест «t» › 4",
                "тип Only[Log]: ограничение T: (Log as std.Eq).eq требует fs, а граница — uses (crash)",
            ),
            (
                "impl[X: std.Eq uses ()] Holds[X] for i64 { }",
                "impl[X: std.Eq] Holds[X] for i64 { }",
                "реализация Holds[X] для i64",
                "интерфейс Holds[X]: ограничение X: (X as std.Eq).eq требует (X as std.Eq).eq, а граница — uses (crash)",
            ),
            (
                "func holds[H: Holds[X], X: std.Eq uses (crash)](h: H, x: Only[X]) { }",
                "func holds[H: Holds[X], X: std.Eq uses (fs)](h: H, x: Only[X]) { }",
                "функция holds",
                "параметр H: интерфейс Holds[X]: ограничение X: (X as std.Eq).eq требует",
            ),
        ],
    );
}

/// Граница у требуемого интерфейса говорит о его параметрах, и у вызова они подставлены; а сама
/// граница не отнимает того, чего интерфейс требует.
#[test]
fn limits_of_required_interfaces_are_substituted() {
    let base = "
interface Near[X: std.Eq]: std.Eq uses ((X as std.Eq).eq) { }

struct Log { n: i64 }

impl std.Eq for Log {
  func eq(self: Log, other: Log) -> bool uses (fs) {
    return const true
  }
}

impl Near[Log] for Log { }

func calm[T: std.Eq uses (crash)]() { }

func by[T: Near[U], U: std.Eq uses (crash)]() {
  call calm[T]()
}

func ordered[T: std.Ord uses (crash)](a: T, b: T) -> bool uses ((T as std.Eq).eq) {
  t: bool = call (T as std.Eq).eq(borrow a, borrow b)
  return copy t
}
";
    spoils(
        base,
        &[
            (
                "impl Near[Log] for Log { }",
                "impl Near[i64] for Log { }",
                "реализация Near[i64] для Log",
                "(Log as std.Eq).eq требует fs, а граница — uses ((i64 as std.Eq).eq); её требует Near[i64]",
            ),
            (
                "func by[T: Near[U], U: std.Eq uses (crash)]() {",
                "func by[T: Near[U], U: std.Eq uses (fs)]() {",
                "функция by › 1",
                "ограничение T: (T as std.Eq).eq требует (T as std.Eq).eq, а граница — uses (crash)",
            ),
        ],
    );
}

/// Тело по умолчанию опирается на границу у требуемого интерфейса: `Self` иначе неизвестен.
#[test]
fn default_bodies_rely_on_required_limits() {
    let text = |sup: &str| {
        format!(
            "func ask[A: std.Eq uses (crash)](a: A) {{ }}\n\ninterface Mark: {sup} {{\n  func mark(self: Self) uses ((Self as std.Eq).eq) {{\n    call ask[Self](borrow self)\n  }}\n}}"
        )
    };
    accepted(&text("std.Eq uses (crash)"));
    accepted(&text("std.Eq uses ()"));
    for sup in ["std.Eq", "std.Eq uses (crash, fs)"] {
        rejected(
            &text(sup),
            "метод (Self as Mark).mark › 1",
            "ограничение A: (Self as std.Eq).eq требует (Self as std.Eq).eq, а граница — uses (crash)",
        );
    }
}

/// Запрет и граница: метод параметра не встречает того, чего в границе нет.
#[test]
fn limits_keep_prohibitions_apart() {
    let base = "
func quiet[A: std.Eq uses (log)](a: A) -> bool uses ((A as std.Eq).eq) without (fs, crash) {
  t: bool = call (A as std.Eq).eq(borrow a, borrow a)
  return copy t
}

func up[A: std.Eq uses ((B as std.Eq).eq), B: std.Eq uses (log)](a: A) -> bool uses ((A as std.Eq).eq) {
  t: bool = call quiet[A](borrow a)
  return copy t
}

test \"t\" {
  t: bool = call up[i64, u8](const 1)
}
";
    spoils(
        base,
        &[(
            "B: std.Eq uses (log)](a: A)",
            "B: std.Eq uses (log, net)](a: A)",
            "функция up › 1",
            "ограничение A: (A as std.Eq).eq требует (A as std.Eq).eq, а граница — uses (log)",
        )],
    );
    // вызывающей хватает и своей границы — пока в ней нет запрещённого
    let free = base.replace("func quiet[A: std.Eq uses (log)]", "func quiet[A: std.Eq]");
    accepted(&free);
    rejected(
        &free.replace("B: std.Eq uses (log)", "B: std.Eq uses (log, crash)"),
        "функция up › 1",
        "требование (A as std.Eq).eq встречает запрет crash",
    );
    // а то, что в границе есть, запрет встречает
    rejected(
        &free
            .replace(
                "A: std.Eq uses ((B as std.Eq).eq), B: std.Eq uses (log)",
                "A: std.Eq uses (log, net), B: std.Eq",
            )
            .replace("without (fs, crash)", "without (fs, net)"),
        "функция up › 1",
        "требование (A as std.Eq).eq встречает запрет net",
    );
}

/// Метод реализации повторяет и границы у своих параметров.
#[test]
fn an_impl_method_repeats_the_limits_of_its_interface() {
    let base = "
struct P { }

interface Find[X: std.Eq] {
  func find[A: std.Eq uses ((X as std.Eq).eq, crash), uses E](self: Self, a: A) -> bool uses (E, (X as std.Eq).eq)
}

impl Find[i64] for P {
  func find[B: std.Eq uses (crash), uses F](self: P, a: B) -> bool uses ((B as std.Eq).eq) {
    t: bool = call (B as std.Eq).eq(borrow a, borrow a)
    return copy t
  }
}

test \"t\" {
  p: P = make P()
  t: bool = call (P as Find[i64]).find[u8, uses (fs)](borrow p, const 1)
  drop p
}
";
    let other = "ограничения параметра B не те, что у интерфейса";
    let at = "реализация Find[i64] для P, метод find";
    spoils(
        base,
        &[
            ("find[B: std.Eq uses (crash),", "find[B: std.Eq,", at, other),
            (
                "find[B: std.Eq uses (crash),",
                "find[B: std.Eq uses (),",
                at,
                other,
            ),
            (
                "find[B: std.Eq uses (crash),",
                "find[B: std.Eq uses (crash) and std.Eq uses (fs),",
                at,
                other,
            ),
            (
                "uses ((X as std.Eq).eq, crash), uses E]",
                "uses ((X as std.Eq).eq), uses E]",
                at,
                other,
            ),
        ],
    );
}

/// Где граница бывает и из чего состоит.
#[test]
fn limits_are_written_only_at_language_interfaces() {
    let f = |bound: &str| {
        format!("interface Own {{ func m(self: Self) }}\n\nfunc f[T: {bound}, U: std.Eq, uses E](t: T) {{ }}")
    };
    for good in [
        "std.Eq uses ()",
        "std.Eq uses (crash, fs, E, (U as std.Eq).eq, (T as std.Eq).eq)",
        "std.Ord uses (crash) and std.Eq uses (fs)",
        "std.From[U] uses ((U as std.Eq).eq)",
        "Own and std.Eq uses (crash) and std.Copy",
    ] {
        accepted(&f(good));
    }
    for (bad, message) in [
        (
            "Own uses (crash)",
            "Own: граница требований бывает только у языкового интерфейса с методами",
        ),
        (
            "std.Copy uses ()",
            "std.Copy: граница требований бывает только у языкового интерфейса с методами",
        ),
        (
            "std.Eq uses ((i64 as std.Eq).eq)",
            "граница std.Eq: (i64 as std.Eq).eq: тип известен",
        ),
        (
            "std.Eq uses ((U as Own).m)",
            "граница std.Eq: (U as Own).m: так пишут только требования языкового интерфейса",
        ),
        (
            "std.Eq uses ((U as std.Ord).cmp)",
            "параметр T: граница std.Eq: (U as std.Ord).cmp: из ограничений не следует, что U реализует std.Ord (E0277)",
        ),
        // сверяется каждый пункт, где бы он ни стоял
        (
            "std.Eq uses (crash, (U as std.Eq).eq, fs, (U as std.Ord).cmp)",
            "параметр T: граница std.Eq: (U as std.Ord).cmp: из ограничений не следует, что U реализует std.Ord (E0277)",
        ),
        (
            "std.Eq uses (E, (U as std.Ord).cmp, (U as std.Eq).eq)",
            "параметр T: граница std.Eq: (U as std.Ord).cmp: из ограничений не следует, что U реализует std.Ord (E0277)",
        ),
    ] {
        rejected(&f(bad), "функция f", message);
    }
    // то же у требуемого интерфейса
    rejected(
        "interface I[X]: std.Eq uses ((X as std.Eq).eq) { }",
        "интерфейс I",
        "требуемый интерфейс: граница std.Eq: (X as std.Eq).eq: из ограничений не следует, что X реализует std.Eq (E0277)",
    );
    rejected(
        "interface J { func m(self: Self) }\n\ninterface I: J uses () { }",
        "интерфейс I",
        "требуемый интерфейс: J: граница требований бывает только у языкового интерфейса с методами",
    );
}

/// Простота, которая зависит от границы, одинакова у проверщика и у интерпретатора: значение
/// без неё перемещают и уничтожают.
#[test]
fn copy_may_depend_on_a_limit() {
    let base = "
struct Pair[T] { a: T, b: T }

impl[T: std.Copy and std.Eq uses (crash)] std.Copy for Pair[T] { }

struct Log { n: i64 }

impl std.Copy for Log { }

impl std.Eq for Log {
  func eq(self: Log, other: Log) -> bool uses (fs) {
    return const true
  }
}

func same[T: std.Copy and std.Eq uses (crash)](p: Pair[T]) -> Pair[T] {
  return copy p
}

test \"t\" {
  l: Log = make Log(n: const 1)
  p: Pair[Log] = make Pair[Log](a: copy l, b: copy l)
  q: Pair[Log] = move p
  drop q
  i: Pair[i64] = make Pair[i64](a: const 1, b: const 1)
  j: Pair[i64] = call same[i64](copy i)
  k: Pair[i64] = copy i
}
";
    spoils(
        base,
        &[
            (
                "  q: Pair[Log] = move p\n",
                "  q: Pair[Log] = copy p\n",
                "тест «t» › 3",
                "copy p: тип Pair[Log] не простой",
            ),
            ("  drop q\n", "", "тест «t»", "q"),
            (
                "func same[T: std.Copy and std.Eq uses (crash)]",
                "func same[T: std.Copy and std.Eq]",
                "функция same › 1",
                "copy p: тип Pair[T] не простой",
            ),
        ],
    );
    // что уничтожить при отмене, решает интерпретатор — и отвечает так же
    let m = module(&format!(
        "{base}
func stop() uses (suspend) {{ }}

func main() uses (suspend) {{
  l: Log = make Log(n: const 1)
  p: Pair[Log] = make Pair[Log](a: copy l, b: copy l)
  i: Pair[i64] = make Pair[i64](a: const 1, b: const 1)
  await call stop()
  drop p
}}
"
    ));
    assert_eq!(verify(&m), Ok(()));
    assert_eq!(
        interp::call_cancelled_at(&m, "main", vec![], 1, Limits::default()),
        Err(Stop::Cancelled(vec!["main: drop p".to_string()]))
    );
}

/// Проверка границы — часть поиска: у него тот же предел глубины и тот же запрет на круг.
#[test]
fn limits_are_part_of_the_search() {
    // `Mark` у `Box[T]` спрашивает о сравнении `T`, а оно — о `Mark` у `T`: по два уровня на Box
    let text = |n: usize| {
        let ty = format!("{}i64{}", "Box[".repeat(n), "]".repeat(n));
        format!(
            "struct Box[T] {{ x: T }}\n\ninterface Mark: std.Eq {{ }}\n\nimpl Mark for i64 {{ }}\n\nimpl[T: Mark and std.Eq uses (crash)] Mark for Box[T] {{ }}\n\nimpl[T: Mark] std.Eq for Box[T] {{\n  func eq(self: Box[T], other: Box[T]) -> bool uses ((T as std.Eq).eq) {{\n    t: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)\n    return copy t\n  }}\n}}\n\nfunc f[T: Mark]() {{ }}\n\ntest \"t\" {{\n  call f[{ty}]()\n}}"
        )
    };
    accepted(&text(1));
    accepted(&text(100));
    rejected(&text(300), "тест «t» › 1", "глубже 128 реализаций (E0275)");
}

/// Раскрытый пункт помнит и глубину: сколько бы раз и с какой бы стороны до него ни дошли, предел
/// срабатывает на том же вопросе.
#[test]
fn opened_requirements_keep_their_depth() {
    let too_deep = "глубже 128 реализаций (E0275)";
    let deep = |n: usize, inner: &str| format!("{}{}{}", "Wrap[".repeat(n), inner, "]".repeat(n));
    let far = deep(100, "i64");
    // `From` у `B` нужен `From` у `A`, и наоборот, а реализация `From` у `A` — на 102 уровня
    let far_first = format!(
        "func far(v: V[B, {far}] take) uses (a, b) {{\n  x: A = call (A as std.From[V[B, {far}]]).from(move v)\n  drop x\n}}"
    );
    let near_first = "func near(v: V[A, i64] take) uses (a, b) {\n  x: B = call (B as std.From[V[A, i64]]).from(move v)\n  drop x\n}";
    let inner_first = format!(
        "func inner(v: V[C, {far}] take) uses (a, b) {{\n  x: C = call (C as std.From[V[C, {far}]]).from(move v)\n  drop x\n}}"
    );
    let base = |before: &str, first: &str, n: usize, last: &str| {
        format!(
            "struct Wrap[T] {{ x: T }}

interface Mark {{ }}

impl Mark for i64 {{ }}

impl[T: Mark] Mark for Wrap[T] {{ }}

struct V[T, X] {{ t: T, x: X }}

struct A {{ }}

struct B {{ }}

struct C {{ }}

interface KA: std.From[V[A, i64]] {{ }}

interface KB: std.From[V[B, {far}]] {{ }}

interface KC: std.From[V[C, {far}]] {{ }}

impl KA for B {{ }}

impl KB for A {{ }}

impl KC for C {{ }}

impl[T: KA, X: Mark] std.From[V[T, X]] for A {{
  func from(value: V[T, X] take) -> A uses ((T as std.From[V[A, i64]]).from, a) {{
    drop value
    x: A = make A()
    return move x
  }}
}}

impl[T: KB, X: Mark] std.From[V[T, X]] for B {{
  func from(value: V[T, X] take) -> B uses ((T as std.From[V[B, {far}]]).from, b) {{
    drop value
    x: B = make B()
    return move x
  }}
}}

impl[X: Mark] std.From[V[C, X]] for C {{
  func from(value: V[C, X] take) -> C uses (a, b) {{
    drop value
    x: C = make C()
    return move x
  }}
}}

struct Box[T] {{ x: std.Option[T] }}

impl[T: KC] std.From[V[A, i64]] for Box[T] {{
  func from(value: V[A, i64] take) -> Box[T] uses ((T as std.From[V[C, {far}]]).from) {{
    drop value
    no: std.Option[T] = make std.Option[T].None
    x: Box[T] = make Box[T](x: move no)
    return move x
  }}
}}

struct Leaf[T] {{ x: T }}

impl[T: std.From[V[A, i64]] uses (a, b)] Mark for Leaf[T] {{ }}

struct Twin[T] {{ x: T }}

impl[T: std.From[V[A, i64]] uses (a, b)] Mark for Twin[T] {{ }}

func f[T: Mark]() {{ }}

{before}

test \"t\" {{
  {first}
  call f[{}]()
}}",
            deep(n, last),
        )
    };
    // у `Box[C]` круга нет, а до реализации на 102 уровня столько же
    for inner in ["B", "Box[C]"] {
        let [leaf, twin] = ["Leaf", "Twin"].map(|of| format!("{of}[{inner}]"));
        for last in [&leaf, &twin] {
            for before in ["", &far_first, near_first, &inner_first] {
                for first in [
                    "local x: i64",
                    &format!("call f[{leaf}]()"),
                    &format!("call f[{twin}]()"),
                ] {
                    accepted(&base(before, first, 25, last));
                    rejected(&base(before, first, 26, last), "тест «t» › 2", too_deep);
                }
            }
        }
    }
}

/// Требования методов по умолчанию бывают по кругу: `a` требует того же, что `b`, а `b` — того
/// же, что `a`. Итог — всё, что достижимо.
#[test]
fn requirements_of_default_methods_may_be_circular() {
    let prelude = ir_text::prelude().expect("прелюдия читается");
    let extra = module(
        "
interface `std.Loop` {
  func a(self: Self) uses ((Self as `std.Loop`).b) {
    call (Self as `std.Loop`).b(borrow self)
  }
  func b(self: Self) uses ((Self as `std.Loop`).a, log) {
    call (Self as `std.Loop`).a(borrow self)
  }
}

impl `std.Loop` for i64 { }

func f(x: i64) uses (log) {
  call (i64 as `std.Loop`).a(copy x)
}
",
    );
    let mut m = prelude.clone();
    m.decls.extend(extra.decls);
    assert_eq!(verify_prelude(&m), Ok(()));
    if let Some(Decl::Func(f)) = m.decls.last_mut() {
        f.uses.clear();
    }
    assert!(
        matches!(verify_prelude(&m), Err(e) if e.message.contains("требует log, а в требованиях функции этого нет"))
    );
}

/// В пункте `(U as std.From[T]).from` подставляются и тип, и аргументы интерфейса: метод у `From[u8]`
/// и у `From[i64]` разный.
#[test]
fn requirements_depend_on_the_arguments_of_the_interface() {
    let text = |from: &str, uses: &str| {
        format!(
            "struct Meters {{ n: i64 }}

impl std.From[u8] for Meters {{
  func from(value: u8 take) -> Meters uses (fs) {{
    m: Meters = make Meters(n: const 0)
    return move m
  }}
}}

impl std.From[i64] for Meters {{
  func from(value: i64 take) -> Meters uses (net) {{
    m: Meters = make Meters(n: const 0)
    return move m
  }}
}}

func turn[U: std.From[T], T](x: T take) -> U uses ((U as std.From[T]).from) {{
  u: U = call (U as std.From[T]).from(move x)
  return move u
}}

func quiet() uses ({uses}) {{
  m: Meters = call turn[Meters, {from}](const 1)
  drop m
}}"
        )
    };
    for (from, own, other) in [("u8", "fs", "net"), ("i64", "net", "fs")] {
        accepted(&text(from, own));
        let why = format!("требует {}, а в требованиях функции этого нет", own);
        rejected(&text(from, other), "функция quiet › 1", &why);
    }
}

/// Значение, из которого делается `N{k}`: `V{k}[N{j}, …, i64]` для всех `j` из `next[k]`.
fn source_of(next: &[Vec<usize>], k: usize) -> String {
    let parts: String = next[k].iter().map(|j| format!("N{j}, ")).collect();
    format!("V{k}[{parts}i64]")
}

/// Методы, которые нужны друг другу: `from` у `N{k}` требует `from` у `N{j}` для всех `j` из
/// `next[k]` и свои службы — `own(k)`.
fn linked_methods(next: &[Vec<usize>], own: &dyn Fn(usize) -> Vec<String>) -> String {
    let mut text = String::new();
    for (k, near) in next.iter().enumerate() {
        let params = (0..near.len()).map(|p| format!("T{p}"));
        let params: Vec<String> = params.chain(["X".to_string()]).collect();
        let all = params.join(", ");
        let fields = params.iter().map(|p| format!("{}: {p}", p.to_lowercase()));
        let near = near.iter().enumerate();
        let bounds: String = near.clone().map(|(p, j)| format!("T{p}: K{j}, ")).collect();
        let needs = near.map(|(p, j)| {
            let from = source_of(next, *j);
            format!("(T{p} as std.From[{from}]).from")
        });
        // свои службы — то раньше методов, то позже, то между ними
        let mut uses: Vec<String> = needs.collect();
        let at = k % (uses.len() + 1);
        uses.splice(at..at, own(k));
        text += &format!(
            "struct N{k} {{ }}

struct V{k}[{all}] {{ {} }}

interface K{k}: std.From[{}] {{ }}

impl K{k} for N{k} {{ }}

impl[{bounds}X] std.From[V{k}[{all}]] for N{k} {{
  func from(value: V{k}[{all}] take) -> N{k} uses ({}) {{
    drop value
    n: N{k} = make N{k}()
    return move n
  }}
}}

",
            fields.collect::<Vec<_>>().join(", "),
            source_of(next, k),
            uses.join(", "),
        );
    }
    text
}

/// Для каждого из `ks` — функция, которая делает `N{k}`, с требованиями `uses(k)`, функция с такой
/// границей у `from` и её вызов из теста.
fn asked_methods(next: &[Vec<usize>], ks: &[usize], uses: &dyn Fn(usize) -> Vec<String>) -> String {
    let (mut funcs, mut calls) = (String::new(), String::new());
    for k in ks {
        let (v, uses) = (source_of(next, *k), uses(*k).join(", "));
        funcs += &format!(
            "func f{k}(v: {v} take) uses ({uses}) {{
  n: N{k} = call (N{k} as std.From[{v}]).from(move v)
  drop n
}}

func most{k}[T: std.From[{v}] uses ({uses})]() {{ }}

"
        );
        calls += &format!("  call most{k}[N{k}]()\n");
    }
    format!("{funcs}test \"t\" {{\n{calls}}}\n")
}

/// Требования метода — всё, чего он достигает через методы других реализаций: прямо, через общих
/// знакомых и по кругу, — в каком бы порядке ни стояли пункты и с какой бы функции ни начали. Так
/// их собирает и интерпретатор, когда сверяет границу.
#[test]
fn requirements_are_gathered_from_everything_reachable() {
    const N: usize = 6;
    let mut seed = 1_u64;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    let (mut circles, mut met) = (0, 0);
    for _ in 0..120 {
        // половина графов без кругов: там чаще сходятся пути
        let (from, often) = [(0, 4), (1, 2)][random(2)];
        let next: Vec<Vec<usize>> = (0..N)
            .map(|k| {
                let near = k * from + from..N;
                near.filter(|_| random(often) == 0).collect()
            })
            .collect();
        // своих служб — одна или столько, что набор всего достижимого больше записи
        let own = [1, 40][random(2)];
        let services = |k: usize| (0..own).map(move |n| format!("s{k}_{n}"));
        let text = linked_methods(&next, &|k| services(k).collect());
        let mut reach = [[false; N]; N];
        for (k, reach) in reach.iter_mut().enumerate() {
            let mut work = vec![k];
            while let Some(j) = work.pop() {
                if !std::mem::replace(&mut reach[j], true) {
                    work.extend(&next[j]);
                }
            }
        }
        circles += (0..N)
            .filter(|k| next[*k].iter().any(|j| j != k && reach[*j][*k]))
            .count();
        met += (0..N)
            .filter(|j| (0..N).filter(|k| k != j && next[*k].contains(j)).count() > 1)
            .count();
        // начиная с любого; у `bad` нет службы `lost`
        let first = random(N);
        let order: Vec<usize> = (0..N).map(|k| (k + first) % N).collect();
        let program = |bad: usize, lost: &str| {
            let uses = |k: usize| {
                let uses = (0..N).filter(|j| reach[k][*j]).flat_map(services);
                uses.filter(|s| k != bad || s != lost).collect()
            };
            format!("{text}{}", asked_methods(&next, &order, &uses))
        };
        let run = |text: &str| {
            let r = interp::run_tests(&module(text), Limits::default()).expect("исполняется");
            r[0].stop.clone()
        };
        let text = program(N, "");
        accepted(&text);
        assert_eq!(run(&text), None, "{}", text);
        for (bad, reach) in reach.iter().enumerate() {
            let near: Vec<usize> = (0..N).filter(|j| reach[*j]).collect();
            let lost = format!("s{}_{}", near[random(near.len())], random(own));
            let text = program(bad, &lost);
            rejected(
                &text,
                &format!("функция f{bad} › 1"),
                &format!("требует {lost}, а в требованиях функции этого нет"),
            );
            match run(&text) {
                Some(Stop::InvalidIr(why))
                    if why.contains(&format!("требует {lost}, а граница")) => {}
                stop => panic!("{:?}\n{}", stop, text),
            }
        }
    }
    assert!(circles > 100 && met > 100, "{} и {}", circles, met);
}

/// Наименьшее число шагов, которого хватает; больше 2^22 быть не должно.
fn least_steps(enough: impl Fn(u64) -> bool) -> u64 {
    let (mut less, mut steps) = (0, 1 << 22);
    assert!(enough(steps), "и 2^22 шагов мало");
    while less + 1 < steps {
        let middle = (less + steps) / 2;
        match enough(middle) {
            true => steps = middle,
            false => less = middle,
        }
    }
    steps
}

fn steps_to_accept(text: &str) -> u64 {
    let m = module(text);
    least_steps(|steps| match verify_with_steps(&m, steps) {
        Ok(()) => true,
        Err(e) if e.message.contains("не хватило шагов") => false,
        Err(e) => panic!("{}", e.message),
    })
}

fn steps_to_run(text: &str) -> u64 {
    let m = module(text);
    least_steps(|steps| {
        let limits = Limits { steps, depth: 10 };
        let results = interp::run_tests(&m, limits).expect("исполняется");
        match &results[0].stop {
            None => true,
            Some(Stop::OutOfSteps) => false,
            stop => panic!("{:?}", stop),
        }
    })
}

/// Раскрытые требования помнит каждый метод, а шагов уходит не больше, чем растёт запись: наборы
/// всех методов по дороге складывались бы в квадрат, как и повторный обход, если их не помнить.
#[test]
fn linked_methods_take_steps_in_proportion() {
    let own = |k: usize| vec![format!("s{k}")];
    // цепочка: один вопрос, у каждого своя служба; каждому нужен следующий — или два следующих
    let chain = |n: usize, links: usize| {
        let next: Vec<Vec<usize>> = (0..n).map(|k| (k + 1..n).take(links).collect()).collect();
        let all = |_| (0..n).flat_map(own).collect();
        linked_methods(&next, &own) + &asked_methods(&next, &[0], &all)
    };
    // одну цепочку спрашивают из разных мест, а служба одна на всех
    let common = |n: usize| {
        let chain = (0..n).map(|k| (k + 1..n).take(1).collect());
        let next: Vec<Vec<usize>> = chain.chain((0..n).map(|_| vec![0])).collect();
        let log = |_| vec!["log".to_string()];
        let asked: Vec<usize> = (n..2 * n).collect();
        linked_methods(&next, &log) + &asked_methods(&next, &asked, &log)
    };
    // каждому нужен ещё один метод, и у того много своих служб
    let broad = |n: usize| {
        let n = n / 10;
        let chain = (0..n).map(|k| (k + 1..n).take(1).chain([n + k]).collect());
        let next: Vec<Vec<usize>> = chain.chain((0..n).map(|_| Vec::new())).collect();
        let many = |k: usize| match k < n {
            true => Vec::new(),
            false => (0..500).map(|i| format!("s{k}_{i}")).collect(),
        };
        let all = |_| (n..2 * n).flat_map(many).collect();
        linked_methods(&next, &many) + &asked_methods(&next, &[0], &all)
    };
    let forms: [(&str, &dyn Fn(usize) -> String); 4] = [
        ("цепочка", &|n| chain(n, 1)),
        ("лестница", &|n| chain(n, 2)),
        ("общая цепочка", &common),
        ("много служб", &broad),
    ];
    for (name, text) in forms {
        let (short, long) = (text(100), text(200));
        let (few, many) = (steps_to_accept(&short), steps_to_accept(&long));
        assert!(many < 21 * few / 10, "{}: {} и {}", name, few, many);
        let (few, many) = (steps_to_run(&short), steps_to_run(&long));
        assert!(many < 21 * few / 10, "{}: {} и {}", name, few, many);
    }
}

/// Граница не делает проверку дороже, чем само ограничение: что требуют методы `W[X]`, сверяется
/// по уже раскрытому у `X`. Без этого шаги росли бы как квадрат вложенности, и верные модули
/// отвергал бы бюджет.
#[test]
fn limits_of_nested_types_take_steps_in_proportion() {
    let names: Vec<String> = (0..200).map(|k| format!("s{k}")).collect();
    let services = names.join(", ");
    let wide = format!(" uses ({})", services);
    let cross = " uses ((T as std.Eq).eq)";
    // граница у `Eq`; у `Ord` — через `eq` того же параметра. Службы `Z` записаны у него, а набор
    // кортежа собирается из частей и больше его записи
    for (eq, ord, leaf) in [
        (" uses ()", "", "u8"),
        (&wide, "", "Z"),
        (&wide, "", "(Y0, Y1, Y2, Y3)"),
        ("", cross, "u8"),
    ] {
        let text = |eq: &str, ord: &str, depth: usize| {
            let mut text = format!(
                "struct Z {{ x: i64 }}

impl std.Eq for Z {{
  func eq(self: Z, other: Z) -> bool uses ({services}) {{
    return const true
  }}
}}

struct W[T, U] {{ x: T, y: U }}

impl[T: std.Eq{eq}, U: std.Eq{eq}] std.Eq for W[T, U] {{
  func eq(self: W[T, U], other: W[T, U]) -> bool uses ((T as std.Eq).eq, (U as std.Eq).eq) {{
    t: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)
    u: bool = call (U as std.Eq).eq(borrow self.y, borrow other.y)
    return copy u
  }}
}}
"
            );
            for (k, own) in names.chunks(50).enumerate() {
                let own = own.join(", ");
                text += &format!(
                    "
struct Y{k} {{ x: i64 }}

impl std.Eq for Y{k} {{
  func eq(self: Y{k}, other: Y{k}) -> bool uses ({own}) {{
    return const true
  }}
}}
"
                );
            }
            if leaf == "u8" && eq.is_empty() {
                text += &format!(
                    "
impl[T: std.Ord{ord}, U: std.Ord] std.Ord for W[T, U] {{
  func cmp(self: W[T, U], other: W[T, U]) -> std.Order uses ((T as std.Eq).eq) {{
    t: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)
    o: std.Order = make std.Order.Equal
    return copy o
  }}
}}
"
                );
            }
            let bound = if ord.is_empty() {
                format!("std.Eq{eq}")
            } else {
                format!("std.Ord{ord}")
            };
            text += &format!("\nfunc g[T: {bound}]() {{ }}\n\ntest \"t\" {{\n");
            for k in 0..20 {
                let (open, close) = ("W[".repeat(depth), format!(", {leaf}]").repeat(depth));
                text += &format!("  call g[{open}Array[{leaf}, {k}]{close}]()\n");
            }
            text + "}"
        };
        // 20 типов на 25, 50 и 100 уровней
        let cost = |depth| steps_to_accept(&text(eq, ord, depth));
        let (short, long) = (cost(50) - cost(25), cost(100) - cost(50));
        assert!(long < 21 * short / 10, "{} и {}", short, long);
        // столько шагов и даёт узел записи: сколько бы таких типов ни было, бюджета хватит
        if ord.is_empty() {
            assert!(short <= 16 * 20 * 25 * 2, "{}", short);
        }
    }
}

/// Функция без `crash` в требованиях не даёт аварии: проверщик не пропускает ни одного места, а
/// «может дать аварию» — не лишнее слово: у каждой такой операции есть операнды с аварией.
#[test]
fn crash_table_matches_the_interpreter() {
    use nulixc::interp::{eval_conv, eval_op, Value};
    let samples = |s: Scalar| -> Vec<Value> {
        match s.int_range() {
            Some((lo, hi)) => [
                lo,
                lo + 1,
                -1,
                0,
                1,
                2,
                7,
                64,
                0x7F,
                0xD800,
                0x11_0000,
                hi - 1,
                hi,
            ]
            .into_iter()
            .filter(|n| lo <= *n && *n <= hi)
            .map(|n| Value::Int(s, n))
            .collect(),
            None => match s {
                Scalar::F32 => [0.0, -1.5, 1e10, f32::MAX, f32::NAN, f32::INFINITY]
                    .into_iter()
                    .map(Value::F32)
                    .collect(),
                Scalar::F64 => [0.0, -1.5, 1e300, f64::MIN, f64::NAN, f64::INFINITY]
                    .into_iter()
                    .map(Value::F64)
                    .collect(),
                Scalar::Bool => vec![Value::Bool(false), Value::Bool(true)],
                _ => ['\0', 'a', '\u{FFFF}', '\u{10FFFF}']
                    .into_iter()
                    .map(Value::Char)
                    .collect(),
            },
        }
    };
    let mut seen = [0, 0];
    for ty in SCALARS {
        for op in OPS {
            let mut crashed = false;
            let mut allowed = false;
            let shift = matches!(op, Op::Shl | Op::Shr);
            for a in samples(ty) {
                let seconds = match op.arity() {
                    1 => vec![None],
                    _ if shift => samples(Scalar::I64).into_iter().map(Some).collect(),
                    _ => samples(ty).into_iter().map(Some).collect(),
                };
                for b in seconds {
                    let args: Vec<Value> = [Some(a.clone()), b].into_iter().flatten().collect();
                    match eval_op(op, ty, &args) {
                        Err(Stop::Crash(_)) => (crashed, allowed) = (true, true),
                        Err(Stop::InvalidIr(_)) => {}
                        _ => allowed = true,
                    }
                }
            }
            if allowed {
                assert_eq!(op.can_crash(ty), crashed, "{}.{}", op.name(), ty.name());
                seen[usize::from(crashed)] += 1;
            }
        }
        for to in SCALARS {
            let results: Vec<_> = samples(ty).iter().map(|v| eval_conv(ty, to, v)).collect();
            if results.iter().any(|r| matches!(r, Err(Stop::InvalidIr(_)))) {
                continue;
            }
            let crashed = results.iter().any(|r| r.is_err());
            assert_eq!(
                conv_can_crash(ty, to),
                crashed,
                "conv.{}.{}",
                ty.name(),
                to.name()
            );
            seen[usize::from(crashed)] += 1;
        }
    }
    assert!(seen[0] > 100 && seen[1] > 100, "{:?}", seen);
}

// ───────── порчи корпуса ─────────

const GENERICS: &str = include_str!("ir/generics.ir");

/// Место в модуле, которое порча меняет.
enum Site<'a> {
    /// Требования функции или метода с телом.
    Uses(&'a mut Vec<Req>),
    /// Ограничения параметра типа.
    Bounds(&'a mut Vec<Bound>),
    /// Граница требований у ограничения.
    Limit(&'a mut Option<Vec<Req>>),
    /// Аргументы обобщения вызова, `make` или записанного типа.
    Args(&'a mut Vec<GenArg>),
    Awaited(&'a mut bool),
    Operand(&'a mut Operand),
}

/// Обходит модуль по порядку записи; `f` получает место и где оно.
fn each(m: &mut Module, f: &mut dyn FnMut(&str, Site)) {
    for d in &mut m.decls {
        match d {
            Decl::Struct(s) => {
                let at = format!("запись {}", s.name);
                generics(&mut s.generics, &at, f);
                s.fields.iter_mut().for_each(|x| ty(&mut x.ty, &at, f));
            }
            Decl::Enum(e) => {
                let at = format!("перечисление {}", e.name);
                generics(&mut e.generics, &at, f);
                for v in &mut e.variants {
                    match &mut v.payload {
                        Payload::None => {}
                        Payload::One(t) => ty(t, &at, f),
                        Payload::Fields(fs) => fs.iter_mut().for_each(|x| ty(&mut x.ty, &at, f)),
                    }
                }
            }
            Decl::Func(g) => {
                let at = format!("функция {}", g.name);
                func(g, true, &at, f);
            }
            Decl::Test(t) => block(&mut t.body, &format!("тест «{}»", t.name), f),
            Decl::Interface(i) => {
                let at = format!("интерфейс {}", i.name);
                generics(&mut i.generics, &at, f);
                for b in &mut i.supers {
                    f(
                        &format!("{}, {}", at, b.iface.name),
                        Site::Limit(&mut b.uses),
                    );
                }
                for g in &mut i.methods {
                    let at = format!("{}, метод {}", at, g.func.name);
                    func(&mut g.func, g.default, &at, f);
                }
            }
            Decl::Impl(im) => {
                let of = match &im.for_type {
                    Type::Named(n, _) | Type::Param(n) => n,
                    _ => "встроенного типа",
                };
                let at = match &im.iface {
                    Some(i) => format!("реализация {} для {}", i.name, of),
                    None => format!("собственные методы {}", of),
                };
                generics(&mut im.generics, &at, f);
                for g in &mut im.methods {
                    let at = format!("{}, метод {}", at, g.name);
                    func(g, true, &at, f);
                }
            }
        }
    }

    fn generics(gs: &mut [Generic], at: &str, f: &mut dyn FnMut(&str, Site)) {
        for g in gs {
            if let Generic::Type { name, bounds } = g {
                let at = format!("{}, параметр {}", at, name);
                f(&at, Site::Bounds(bounds));
                for b in bounds {
                    f(&at, Site::Limit(&mut b.uses));
                    args(&mut b.iface.args, &at, f);
                }
            }
        }
    }
    fn args(gs: &mut Vec<GenArg>, at: &str, f: &mut dyn FnMut(&str, Site)) {
        if !gs.is_empty() {
            f(at, Site::Args(gs));
        }
        for g in gs {
            if let GenArg::Type(t) = g {
                ty(t, at, f);
            }
        }
    }
    fn ty(t: &mut Type, at: &str, f: &mut dyn FnMut(&str, Site)) {
        match t {
            Type::Tuple(ts) => ts.iter_mut().for_each(|t| ty(t, at, f)),
            Type::Array(t, _) => ty(t, at, f),
            Type::Named(_, gs) => args(gs, at, f),
            _ => {}
        }
    }
    fn func(g: &mut Func, body: bool, at: &str, f: &mut dyn FnMut(&str, Site)) {
        generics(&mut g.generics, at, f);
        g.params.iter_mut().for_each(|p| ty(&mut p.ty, at, f));
        ty(&mut g.result, at, f);
        if body {
            f(at, Site::Uses(&mut g.uses));
        }
        block(&mut g.body, at, f);
    }
    fn callee(c: &mut Callee, at: &str, f: &mut dyn FnMut(&str, Site)) {
        match c {
            Callee::Func { args: gs, .. } => args(gs, at, f),
            Callee::Inherent {
                ty: t, args: gs, ..
            } => {
                ty(t, at, f);
                args(gs, at, f);
            }
            Callee::Iface {
                ty: t,
                iface,
                args: gs,
                ..
            } => {
                ty(t, at, f);
                args(&mut iface.args, at, f);
                args(gs, at, f);
            }
        }
    }
    fn rhs(r: &mut Rhs, at: &str, f: &mut dyn FnMut(&str, Site)) {
        let ops: Vec<&mut Operand> = match r {
            Rhs::Use(o) | Rhs::Conv { arg: o, .. } => vec![o],
            Rhs::Op { args, .. } | Rhs::Tuple(args) | Rhs::Array(args) => args.iter_mut().collect(),
            Rhs::Call {
                callee: c,
                args,
                awaited,
            } => {
                callee(c, at, f);
                f(at, Site::Awaited(awaited));
                args.iter_mut().collect()
            }
            Rhs::Make {
                targs, args: xs, ..
            } => {
                args(targs, at, f);
                xs.iter_mut().flatten().map(|x| &mut x.value).collect()
            }
        };
        ops.into_iter().for_each(|o| f(at, Site::Operand(o)));
    }
    fn block(b: &mut Block, at: &str, f: &mut dyn FnMut(&str, Site)) {
        for (k, s) in b.stmts.iter_mut().enumerate() {
            let at = format!("{} › {}", at, k + 1);
            match s {
                Stmt::Local { ty: t, .. } => ty(t, &at, f),
                Stmt::Define { ty: t, value, .. } => {
                    ty(t, &at, f);
                    rhs(value, &at, f);
                }
                Stmt::Assign { value, .. } => rhs(value, &at, f),
                Stmt::Call {
                    callee: c,
                    args,
                    awaited,
                } => {
                    callee(c, &at, f);
                    f(&at, Site::Awaited(awaited));
                    args.iter_mut().for_each(|o| f(&at, Site::Operand(o)));
                }
                Stmt::Return(Some(o)) => f(&at, Site::Operand(o)),
                Stmt::If {
                    then, otherwise, ..
                } => {
                    block(then, &at, f);
                    block(otherwise, &at, f);
                }
                Stmt::Switch {
                    cases, otherwise, ..
                } => {
                    cases.iter_mut().for_each(|c| block(&mut c.body, &at, f));
                    otherwise.iter_mut().for_each(|b| block(b, &at, f));
                }
                Stmt::Loop { body, .. } => block(body, &at, f),
                _ => {}
            }
        }
    }
}

/// Портит модуль по одному месту: `change` меняет место, если порча к нему относится, и
/// называет её. Возвращает число порч и те, после которых проверщик модуль принял.
fn spoil_each(m: &Module, change: &dyn Fn(Site, usize) -> Option<String>) -> (usize, Vec<String>) {
    let (mut total, mut passed) = (0, Vec::new());
    let mut sites = 0;
    each(&mut m.clone(), &mut |_, _| sites += 1);
    for site in 0..sites {
        for variant in 0.. {
            let mut spoiled = m.clone();
            let mut k = 0;
            let mut what = None;
            each(&mut spoiled, &mut |at, s| {
                if k == site {
                    what = change(s, variant).map(|w| format!("{}: {}", at, w));
                }
                k += 1;
            });
            let Some(what) = what else {
                break;
            };
            total += 1;
            if verify(&spoiled).is_ok() {
                passed.push(what);
            }
        }
    }
    (total, passed)
}

/// Тип, которого в корпусе нет.
fn alien() -> Type {
    Type::Array(Box::new(Type::Unit), 7)
}

#[test]
fn every_single_spoil_of_generic_ir_is_rejected() {
    let base = parse(GENERICS).expect("generics.ir читается");
    assert_eq!(verify(&base), Ok(()));
    // интерфейс, которого никто не реализует
    let mut m = base.clone();
    m.decls.extend(module("interface Nobody { }").decls);
    assert_eq!(verify(&m), Ok(()));
    let nobody = Bound {
        iface: IfaceRef {
            name: "Nobody".to_string(),
            args: Vec::new(),
        },
        uses: None,
    };

    // пропущенный пункт требований, в том числе `crash`; у четырёх функций тело его не просит
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Uses(u) if k < u.len() => Some(format!("без {:?}", u.remove(k))),
        _ => None,
    });
    assert_eq!(total, 33);
    assert_eq!(
        passed,
        [
            "функция wait: без Var(\"E\")",
            "функция quick: без Var(\"F\")",
            "реализация std.Eq для Note, метод eq: без Name(\"fs\")",
            "функция tick: без Name(\"suspend\")",
        ]
    );

    // пропущенный `await`
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Awaited(a) if *a && k == 0 => {
            *a = false;
            Some("без await".to_string())
        }
        _ => None,
    });
    assert_eq!((total, passed.len()), (7, 0));

    // чужой аргумент типа и лишний пункт в наборе — в каждом записанном типе, `make` и вызове
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Args(gs) if k < gs.len() => {
            let was = format!("{:?}", gs[k]);
            match &mut gs[k] {
                GenArg::Type(t) => *t = alien(),
                GenArg::Reqs(r) => r.push(Req::Name("alien".to_string())),
            }
            Some(format!("аргумент {} вместо {}", k, was))
        }
        _ => None,
    });
    assert_eq!((total, passed.len()), (283, 0), "{:#?}", passed);

    // недостающее ограничение; три ограничения лишь сужают применение, и без них IR верен
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Bounds(b) if k < b.len() => Some(format!("без {}", b.remove(k).iface.name)),
        _ => None,
    });
    assert_eq!(total, 18);
    assert_eq!(
        passed,
        [
            "интерфейс Conv, параметр X: без std.From",
            "реализация Tag для Wrap, параметр T: без Holds",
            "собственные методы Wrap, параметр T: без Holds",
        ]
    );

    // граница у ограничения: без неё, без одного пункта и с лишним. Более узкая граница лишь
    // сужает применение, если аргументы корпуса в неё укладываются
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Limit(limit) => {
            let items = limit.as_mut()?;
            if k < items.len() {
                let gone = match items.remove(k) {
                    Req::Method { .. } => "(U as std.Eq).eq",
                    _ => "crash",
                };
                return Some(format!("граница без {}", gone));
            }
            match k - items.len() {
                0 => {
                    items.push(Req::Name("alien".to_string()));
                    Some("граница с лишним".to_string())
                }
                1 => {
                    *limit = None;
                    Some("без границы".to_string())
                }
                _ => None,
            }
        }
        _ => None,
    });
    assert_eq!(total, 12);
    assert_eq!(
        passed,
        [
            "функция matched, параметр T: граница без (U as std.Eq).eq",
            "функция matched, параметр U: граница без crash",
            "интерфейс Even, std.Eq: граница без crash",
        ]
    );

    // лишнее ограничение: параметры всех объявлений корпуса получают аргументы в его тестах
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Bounds(b) if k == 0 => {
            b.push(nobody.clone());
            Some("лишнее Nobody".to_string())
        }
        _ => None,
    });
    assert_eq!((total, passed.len()), (36, 0), "{:#?}", passed);

    // недостающий требуемый интерфейс
    let mut total = 0;
    for k in 0..base.decls.len() {
        let mut spoiled = base.clone();
        while let Decl::Interface(i) = &mut spoiled.decls[k] {
            let Some(sup) = i.supers.pop() else {
                break;
            };
            total += 1;
            assert!(verify(&spoiled).is_err(), "без {}", sup.iface.name);
        }
    }
    assert_eq!(total, 3);

    // копия вместо перемещения; у `dup` кортеж из двух `T: std.Copy` простой
    let (total, passed) = spoil_each(&m, &|s, k| match s {
        Site::Operand(o) if k == 0 => match o {
            Operand::Move(p) => {
                let p = p.clone();
                *o = Operand::Copy(p.clone());
                Some(format!("copy {}", p.base))
            }
            _ => None,
        },
        _ => None,
    });
    assert_eq!(total, 87);
    assert_eq!(passed, ["функция dup › 2: copy t0"]);

    // объявления: каждое нужно, а реализация, записанная дважды, пересекается сама с собой
    let mut passed = Vec::new();
    for k in 0..base.decls.len() {
        let name = match &base.decls[k] {
            Decl::Impl(im) => match &im.for_type {
                Type::Named(n, _) => format!("реализация для {}", n),
                t => format!("реализация для {:?}", t),
            },
            Decl::Func(f) => format!("функция {}", f.name),
            Decl::Struct(s) => format!("запись {}", s.name),
            Decl::Enum(e) => format!("перечисление {}", e.name),
            Decl::Interface(i) => format!("интерфейс {}", i.name),
            Decl::Test(_) => continue,
        };
        let mut without = base.clone();
        let removed = without.decls.remove(k);
        if verify(&without).is_ok() {
            passed.push(format!("без: {}", name));
        }
        let mut twice = base.clone();
        twice.decls.push(removed);
        if verify(&twice).is_ok() {
            passed.push(format!("дважды: {}", name));
        }
        // каждый метод реализации нужен, кроме заменяющего тело по умолчанию
        let methods = match &base.decls[k] {
            Decl::Impl(im) => im.methods.len(),
            _ => 0,
        };
        for j in 0..methods {
            let mut without = base.clone();
            if let Decl::Impl(im) = &mut without.decls[k] {
                let f = im.methods.remove(j);
                if verify(&without).is_ok() {
                    passed.push(format!("без метода {}: {}", f.name, name));
                }
            }
        }
    }
    assert_eq!(passed, ["без метода double_area: реализация для Square"]);
}
