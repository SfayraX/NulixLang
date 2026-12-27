//! Перевод проверенного дерева в IR (`spec/core-ir.md`), сквозные тесты и командная строка.
//!
//! Каждый полученный IR обязан пройти проверщик. Здесь — смысл перевода: тесты программы
//! `tests/lower/semantics.nx` сверяют результаты исполнения с тем, что требует спецификация;
//! пример из `spec/ir-core.md`, раздел 4, переводится ровно в записанный там IR; команды
//! `nulixc run` и `nulixc test` проводят программу от текста до интерпретатора; перевод больших
//! и глубоких программ идёт почти линейно и не упирается в стек. Правильные программы тестов
//! проверки исходника переводятся там же (`tests/check.rs`, помощник `accepted`).

use nulixc::check::check;
use nulixc::interp::{self, Limits, Value};
use nulixc::ir::Module;
use nulixc::lower::lower;
use nulixc::parser::parse_file;
use nulixc::{ir_text, stack, verify};
use std::process::Command;

// ───────── помощники ─────────

/// Текст — в IR, который принял проверщик и который переживает запись и чтение.
fn compile(text: &str) -> Module {
    let text = text.to_string();
    let program = stack::run(move || {
        let file = match parse_file(&text) {
            Ok(f) => f,
            Err(e) => panic!("разбор, строка {}: {}\n{}", e.line, e.message, text),
        };
        match check(&file) {
            Ok(p) => p,
            Err(e) => panic!("проверка, строка {}: {}\n{}", e.line, e.message, text),
        }
    });
    let module = match lower(&program) {
        Ok(m) => m,
        Err(e) => panic!("перевод: {}", e.message),
    };
    if let Err(e) = verify::verify(&module) {
        panic!("проверщик отверг перевод: {}: {}", e.at, e.message);
    }
    module
}

fn run_tests(m: &Module) {
    let results = match interp::run_tests(m, Limits::default()) {
        Ok(r) => r,
        Err(stop) => panic!("модуль не исполняется: {:?}", stop),
    };
    assert!(!results.is_empty());
    for r in results {
        assert!(r.stop.is_none(), "тест {:?}: {:?}", r.name, r.stop);
    }
}

// ───────── смысл ─────────

#[test]
fn semantics_program_passes() {
    let m = compile(include_str!("lower/semantics.nx"));
    run_tests(&m);
    // текст IR читается обратно тем же модулем
    let text = ir_text::print(&m);
    assert_eq!(ir_text::parse(&text).ok(), Some(m));
}

#[test]
fn bounds_are_checked_where_the_place_is_used() {
    // решение архитектора 29 ноября 2026: значение элемента читается на своём месте, место для
    // представления берёт вызов, к месту, которое образец не читает, не обращаются, а
    // привязка-представление обращается к нему там, где её используют
    let m = compile(include_str!("lower/bounds.nx"));
    let results = interp::run_tests(&m, Limits::default()).expect("модуль исполняется");
    let got: Vec<(String, Option<String>)> = results
        .into_iter()
        .map(|r| {
            let stop = r.stop.map(|s| match s {
                interp::Stop::Crash(msg) => msg,
                other => format!("{:?}", other),
            });
            (r.name, stop)
        })
        .collect();
    let boom = Some("boom вызвана".to_string());
    let bounds = |i: u32, n: u32| Some(format!("выход за границы: индекс {}, длина {}", i, n));
    let want = vec![
        ("представление: вызов после boom", boom.clone()),
        ("mut: вызов после boom", boom.clone()),
        ("представление: return до вызова", None),
        ("простой элемент читается до boom", bounds(5, 1)),
        ("элемент временной читается до boom", bounds(5, 2)),
        ("элемент временной читается до return", bounds(5, 2)),
        (
            "составное присваивание читает значение раньше места",
            bounds(3, 3),
        ),
        ("образец _ к элементу не обращается", None),
        ("кортеж из _ к элементу не обращается", None),
        ("привязка копией читает элемент сразу", bounds(5, 2)),
        (
            "привязка-представление без использования к элементу не обращается",
            None,
        ),
        (
            "привязка-представление: к элементу обращается вызов, после boom",
            boom,
        ),
    ];
    let want: Vec<(String, Option<String>)> =
        want.into_iter().map(|(n, s)| (n.to_string(), s)).collect();
    assert_eq!(got, want);
}

#[test]
fn check_programs_pass() {
    for text in [
        include_str!("check/bodies.nx"),
        include_str!("check/match.nx"),
        include_str!("check/moves.nx"),
    ] {
        run_tests(&compile(text));
    }
}

/// Блок кода из документа по заголовку: первый блок с данным языком после текста `after`.
fn doc_block(doc: &str, after: &str, lang: &str) -> String {
    let at = doc.find(after).expect("в документе нет текста") + after.len();
    let open = format!("```{}\n", lang);
    let start = at + doc[at..].find(&open).expect("нет блока") + open.len();
    let end = start + doc[start..].find("```").expect("блок не закрыт");
    doc[start..end].to_string()
}

#[test]
fn ir_core_example_is_translated_as_written() {
    // spec/ir-core.md, раздел 4: исходник gcd и его IR
    let path = format!("{}/../spec/ir-core.md", env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(path).expect("не найден spec/ir-core.md");
    let source = doc_block(&doc, "## 4. Как это выглядит", "");
    let expected = doc_block(&doc, "## 4. Как это выглядит", "ir");
    let m = compile(&source);
    assert_eq!(ir_text::print(&m), expected);
    let gcd = |a: u64, b: u64| {
        let args = vec![
            Value::Int(nulixc::ir::Scalar::U64, a as i128),
            Value::Int(nulixc::ir::Scalar::U64, b as i128),
        ];
        interp::call(&m, "gcd", args, Limits::default())
    };
    assert_eq!(gcd(48, 36), Ok(Value::Int(nulixc::ir::Scalar::U64, 12)));
    assert_eq!(gcd(7, 0), Ok(Value::Int(nulixc::ir::Scalar::U64, 7)));
}

/// IR одной функции из перевода.
fn func_ir(text: &str, name: &str) -> String {
    let all = ir_text::print(&compile(text));
    let start = all
        .find(&format!("func {}(", name))
        .expect("нет функции в IR");
    let end = start + all[start..].find("\n}\n").expect("функция не закрыта") + 3;
    all[start..end].to_string()
}

const PRELUDE: &str = "struct T {
\tv: i64
}
func mk() -> T {
\tT(v: 0)
}
func eat(take t: T) {
}
func see(t: T) {
}
";

#[test]
fn value_moved_on_one_branch_is_dropped_on_the_other() {
    // spec/core-ir.md: непростое значение после слияния держится одинаково на всех путях
    let text = format!(
        "{}func f(c: bool) {{\n\tlet t = mk()\n\tif c {{\n\t\teat(t)\n\t}}\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f(c: bool) {
  t: T = call mk()
  if c {
    call eat(move t)
  } else {
    drop t
  } [held:]
}
"
    );
}

#[test]
fn place_emptied_by_a_loop_is_dropped_before_it() {
    // перемещённое в теле и не наполненное к следующему проходу уходит до цикла
    // (Body::loops из проверки владения)
    let text = format!(
        "{}func f(c: bool) {{\n\tvar t = mk()\n\twhile c {{\n\t\tt = mk()\n\t\teat(t)\n\t}}\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f(c: bool) {
  t: T = call mk()
  drop t
  loop L0 [held:] {
    if c { } else {
      break L0
    } [held:]
    t = call mk()
    call eat(move t)
  } [held:]
}
"
    );
}

#[test]
fn arguments_keep_source_order_in_a_call_with_mut() {
    // при `borrow mut` копия аргумента идёт во временную до вызова (правило 6), и перемещение
    // левее неё — тоже: иначе `n` читалось бы раньше, чем забирается `t`. Перемещение правее
    // последней копии остаётся в вызове (находка повторной проверки 30 ноября 2026)
    let text = format!(
        "{}func g(take a: T, n: i64, mut m: i64, take b: T) {{\n}}\nfunc f() {{\n\tlet t = mk()\n\tlet u = mk()\n\tvar n = 1\n\tg(t, n, mut n, u)\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f() {
  t: T = call mk()
  u: T = call mk()
  n: i64 = const 1
  t0: T = move t
  t1: i64 = copy n
  call g(move t0, copy t1, borrow mut n, move u)
}
"
    );
}

#[test]
fn match_with_guards_is_a_block_loop() {
    // условия ветвей проверяются по порядку; удачная ветвь выходит из цикла-блока, а
    // привязка ветви в условии — само сравниваемое и заводится, когда условие истинно
    let text = "func f(x: i64) -> i64 {
\tmatch x {
\t\tcase 0 { 10 }
\t\tcase n if n > 5 { n }
\t\telse { 0 }
\t}
}
";
    assert_eq!(
        func_ir(text, "f"),
        "func f(x: i64) -> i64 {
  local t0: i64
  loop L0 [held:] {
    switch x {
      case 0 {
        t0 = const 10
        break L0
      }
      else { }
    } [held:]
    t1: bool = gt.i64(copy x, const 5)
    if t1 {
      n: i64 = copy x
      t0 = copy n
      break L0
    } else { } [held:]
    t0 = const 0
    break L0
  } [held: t0]
  return copy t0
}
"
    );
}

#[test]
fn exits_forget_inner_names_and_drop_in_reverse() {
    // выход из цикла забывает имена его тела; return уничтожает в порядке, обратном объявлению
    // (10.4); цепочка из двух условий остаётся вложенными if (решение 10)
    let text = format!(
        "{}func f(c: bool, n: i64) -> i64 {{\n\tlet a = mk()\n\tlet b = mk()\n\tvar s = 0\n\tloop {{\n\t\tlet k = s + 1\n\t\tif k > n {{\n\t\t\tbreak\n\t\t}}\n\t\ts = k\n\t}}\n\tif c {{\n\t\treturn s\n\t}}\n\tsee(a)\n\tif n == 0 {{\n\t\t1\n\t}} else if n == 1 {{\n\t\t2\n\t}} else {{\n\t\ts\n\t}}\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f(c: bool, n: i64) -> i64 uses (crash) {
  a: T = call mk()
  b: T = call mk()
  s: i64 = const 0
  loop L0 [held: a, b, s] {
    k: i64 = add.i64(copy s, const 1)
    t0: bool = gt.i64(copy k, copy n)
    if t0 {
      break L0
    } else { } [held: a, b, s, k]
    s = copy k
  } [held: a, b, s]
  if c {
    drop b
    drop a
    return copy s
  } else { } [held: a, b, s]
  call see(borrow a)
  local t1: i64
  t2: bool = eq.i64(copy n, const 0)
  if t2 {
    t1 = const 1
  } else {
    t3: bool = eq.i64(copy n, const 1)
    if t3 {
      t1 = const 2
    } else {
      t1 = copy s
    } [held: a, b, s, t1]
  } [held: a, b, s, t1]
  drop b
  drop a
  return copy t1
}
"
    );
}

#[test]
fn alternatives_of_a_flat_match_copy_a_body_without_alternatives() {
    // в одном switch альтернативы получают по копии тела, если в нём нет своих альтернатив
    // (решение 4)
    let text = "enum Dir {
\tNorth
\tSouth
\tEast
\tWest
}
func f(d: Dir) -> i64 {
\tmatch d {
\t\tcase North, South { 1 }
\t\tcase East { 2 }
\t\tcase West { 3 }
\t}
}
";
    assert_eq!(
        func_ir(text, "f"),
        "func f(d: Dir) -> i64 {
  local t0: i64
  switch d {
    case North {
      t0 = const 1
    }
    case South {
      t0 = const 1
    }
    case East {
      t0 = const 2
    }
    case West {
      t0 = const 3
    }
  } [held: t0]
  return copy t0
}
"
    );
}

#[test]
fn simple_parts_are_forgotten_not_dropped() {
    // после слияния простое, что держалось только на одном пути, забывается, а не уничтожается
    // (правило 1 `spec/ir-core.md`)
    let text = format!(
        "{}struct P {{\n\ta: T\n\tn: i64\n}}\nfunc eat_p(take p: P) {{\n}}\nfunc f(c: bool) {{\n\tlet p = P(a: mk(), n: 1)\n\tif c {{\n\t\teat(p.a)\n\t}} else {{\n\t\teat_p(p)\n\t}}\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f(c: bool) {
  t0: T = call mk()
  p: P = make P(a: move t0, n: const 1)
  if c {
    call eat(move p.a)
  } else {
    call eat_p(move p)
  } [held:]
}
"
    );
}

#[test]
fn match_take_is_one_switch() {
    // без условий и вложенных образцов — один switch; привязки забирают свои части, остаток
    // уничтожается в начале каждой ветви (решение 9)
    let text = format!(
        "{}enum E {{\n\tA(T)\n\tB(x: T, n: i64)\n\tC\n}}\nfunc f(take e: E) -> i64 {{\n\tmatch take e {{\n\t\tcase A(t) {{\n\t\t\teat(t)\n\t\t\t0\n\t\t}}\n\t\tcase B(_, n) {{ n }}\n\t\tcase C {{ 1 }}\n\t}}\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "f"),
        "func f(e: E take) -> i64 {
  local t0: i64
  switch e {
    case A {
      t: T = move e.A.0
      drop e
      call eat(move t)
      t0 = const 0
    }
    case B {
      n: i64 = copy e.B.n
      drop e
      t0 = copy n
    }
    case C {
      drop e
      t0 = const 1
    }
  } [held: t0]
  return copy t0
}
"
    );
}

/// Прелюдия программ владения: записи с полями, передача и массив.
const SHAPES_PRELUDE: &str = "struct S {
\ta: T
\tb: T
\tn: i64
}
func mk_s() -> S {
\tS(a: mk(), b: mk(), n: 0)
}
func pass(take t: T) -> T {
\tt
}
func pair() -> Array[T, 2] {
\t[mk(), mk()]
}
";

/// Программы, где перевод уничтожает не в конце области: у слияния, перед циклом, у `continue`,
/// на обратной дуге и перед каждым `break`. Каждая переводится, проверщик принимает перевод, а
/// `f(true)` и `f(false)` исполняются без неверного IR.
const SHAPES: &[&str] = &[
    // поле забрано на одном пути: целое и части
    "func f(c: bool) {\n\tlet s = mk_s()\n\tif c {\n\t\teat(s.a)\n\t}\n\tsee(s.b)\n}\n",
    // поля забраны на обоих путях, но разные: части и части
    "func f(c: bool) {\n\tlet s = mk_s()\n\teat(s.b)\n\tif c {\n\t\teat(s.a)\n\t}\n\tlet k = s.n\n}\n",
    // у continue держится наполненное заново, а в начале прохода его нет
    "func f(c: bool) {\n\tvar t = mk()\n\tvar i = 0\n\tloop {\n\t\ti += 1\n\t\tt = mk()\n\t\tif i == 1 {\n\t\t\tcontinue\n\t\t}\n\t\teat(t)\n\t\tif i > 3 {\n\t\t\tbreak\n\t\t}\n\t}\n}\n",
    // то же на обратной дуге
    "func f(c: bool) {\n\tvar t = mk()\n\tvar i = 0\n\tloop {\n\t\ti += 1\n\t\tt = mk()\n\t\tif i == 2 {\n\t\t\teat(t)\n\t\t\tcontinue\n\t\t}\n\t\tif i > 3 {\n\t\t\tbreak\n\t\t}\n\t}\n}\n",
    // continue уходит из области тела
    "func f(c: bool) {\n\tvar i = 0\n\tloop {\n\t\ti += 1\n\t\tlet u = mk()\n\t\tif i < 3 {\n\t\t\tcontinue\n\t\t}\n\t\teat(u)\n\t\tbreak\n\t}\n}\n",
    // два break с разными уничтожениями
    "func f(c: bool) {\n\tlet t = mk()\n\tloop {\n\t\tif c {\n\t\t\tbreak\n\t\t}\n\t\tif not c {\n\t\t\teat(t)\n\t\t\tbreak\n\t\t}\n\t}\n}\n",
    // запись непростого элемента своего массива — обменом
    "func f(c: bool) {\n\tvar a = pair()\n\ta[0] = mk()\n\tsee(a[0])\n}\n",
    // правая часть забирает само место записи
    "func f(c: bool) {\n\tvar t = mk()\n\tt = pass(t)\n\tsee(t)\n}\n",
    // цикл оставляет пустым поле записи: оно, и только оно, уходит до цикла, а соседнее
    // поле тело читает
    "func f(c: bool) {\n\tvar s = mk_s()\n\tvar i = 0\n\tloop {\n\t\ti += 1\n\t\tsee(s.b)\n\t\ts.a = mk()\n\t\teat(s.a)\n\t\tif i > 2 {\n\t\t\tbreak\n\t\t}\n\t}\n}\n",
];

#[test]
fn values_are_dropped_where_paths_part() {
    for body in SHAPES {
        let text = format!("{}{}{}", PRELUDE, SHAPES_PRELUDE, body);
        let m = compile(&text);
        for c in [true, false] {
            let got = interp::call(&m, "f", vec![Value::Bool(c)], Limits::default());
            assert_eq!(got, Ok(Value::Unit), "{}", body);
        }
    }
}

#[test]
fn unbound_parts_are_dropped_at_once() {
    // несвязанное у match take и пропущенное в let (…) уничтожается сразу, в начале ветви и
    // в той же инструкции (решение 9 core-check.md); временная аргумента — та же переменная
    let text = format!(
        "{}enum E {{\n\tA(T)\n\tB\n}}\nfunc g(take e: E) -> i64 {{\n\tmatch take e {{\n\t\tcase A(t) {{\n\t\t\teat(t)\n\t\t\t0\n\t\t}}\n\t\telse {{ 1 }}\n\t}}\n}}\nfunc h(take p: (T, T)) {{\n\tlet (a, _) = p\n\tsee(mk())\n\teat(a)\n}}\n",
        PRELUDE
    );
    assert_eq!(
        func_ir(&text, "g"),
        "func g(e: E take) -> i64 {
  local t0: i64
  switch e {
    case A {
      t: T = move e.A.0
      drop e
      call eat(move t)
      t0 = const 0
    }
    else {
      drop e
      t0 = const 1
    }
  } [held: t0]
  return copy t0
}
"
    );
    assert_eq!(
        func_ir(&text, "h"),
        "func h(p: (T, T) take) {
  a: T = move p.0
  drop p
  t0: T = call mk()
  call see(borrow t0)
  drop t0
  call eat(move a)
}
"
    );
}

// ───────── командная строка ─────────

/// Пишет текст во временный файл и запускает `nulixc` с командой: код выхода, вывод, ошибки.
fn nulixc(command: &str, name: &str, text: &str) -> (i32, String, String) {
    let dir = std::env::temp_dir().join(format!("nulixc-lower-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("временный каталог");
    let path = dir.join(name);
    std::fs::write(&path, text).expect("запись файла");
    let out = Command::new(env!("CARGO_BIN_EXE_nulixc"))
        .arg(command)
        .arg(&path)
        .output()
        .expect("nulixc не запустился");
    let _ = std::fs::remove_file(&path);
    let stderr = String::from_utf8_lossy(&out.stderr).replace(&*path.to_string_lossy(), "Ф");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr,
    )
}

#[test]
fn test_command_runs_every_test() {
    let (code, out, err) = nulixc("test", "semantics.nx", include_str!("lower/semantics.nx"));
    assert_eq!((code, err.as_str()), (0, ""), "{}", out);
    assert!(
        out.starts_with("прошёл: аргументы слева направо\n"),
        "{}",
        out
    );
    // по строке «прошёл» на каждый тест программы
    let n = include_str!("lower/semantics.nx")
        .matches("\ntest \"")
        .count();
    let total = format!("тестов: {0}, прошли: {0}, не прошли: 0\n", n);
    assert!(n > 20 && out.ends_with(&total), "{}", out);
    // без сообщения у assert авария называет его строку
    let text = "test \"да\" {
\tassert 1 + 1 == 2
}
test \"нет\" {
\tassert 1 + 1 == 3, \"не сошлось\"
}
test \"переполнение\" {
\tlet x: i8 = 127
\tlet y = x + 1
}
test \"строка\" {
\tlet x = 1
\tassert x > 1
}
";
    let (code, out, _) = nulixc("test", "t.nx", text);
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "прошёл: да
не прошёл: нет — авария: не сошлось
не прошёл: переполнение — авария: переполнение: add.i8(127, 1)
не прошёл: строка — авария: assert в строке 13
тестов: 4, прошли: 1, не прошли: 3
"
    );
}

#[test]
fn run_command_executes_main() {
    let text =
        "func main() {\n\tvar i = 0\n\twhile i < 1000 {\n\t\ti += 1\n\t}\n\tassert i == 1000\n}\n";
    assert_eq!(
        nulixc("run", "m.nx", text),
        (0, String::new(), String::new())
    );
    let crash = "func main() {\n\tassert false, \"стоп\"\n}\n";
    assert_eq!(
        nulixc("run", "m.nx", crash),
        (1, String::new(), "Ф: авария: стоп\n".to_string())
    );
    let none = "func f() {\n}\n";
    assert_eq!(
        nulixc("run", "m.nx", none),
        (
            1,
            String::new(),
            "Ф: нет точки входа: func main() (12.94)\n".to_string()
        )
    );
    let wrong = "func main() -> i64 {\n\t0\n}\n";
    assert_eq!(
        nulixc("run", "m.nx", wrong).2,
        "Ф: точка входа шага 2 — func main() без параметров и результата (12.94)\n"
    );
}

#[test]
fn deep_recursion_in_nested_blocks_fits_the_stack() {
    // интерпретатор рекурсивен и по вызовам, и по вложенности блоков: глубину вызовов
    // ограничивает он сам (1000), а стека Rust должно хватать на неё при любой законной
    // вложенности; на стеке 64 МБ эта программа роняла nulixc (находка 8 второго ревью)
    let program = |depth: usize, calls: usize| {
        let mut text = String::from("func f(n: i64) -> i64 {\n\tvar r = 0\n");
        for k in 0..depth {
            text.push_str(&format!("{}if n >= 0 {{\n", "\t".repeat(k + 1)));
        }
        let tab = "\t".repeat(depth + 1);
        text.push_str(&format!(
            "{0}if n > 0 {{\n{0}\tr = f(n - 1) + 1\n{0}}}\n",
            tab
        ));
        for k in (0..depth).rev() {
            text.push_str(&format!("{}}}\n", "\t".repeat(k + 1)));
        }
        text.push_str(&format!(
            "\tr\n}}\ntest \"t\" {{\n\tassert f({0}) == {0}\n}}\n",
            calls
        ));
        text
    };
    let (code, out, err) = nulixc("test", "r.nx", &program(20, 990));
    assert_eq!((code, err.as_str()), (0, ""), "{}", out);
    assert!(
        out.ends_with("тестов: 1, прошли: 1, не прошли: 0\n"),
        "{}",
        out
    );
    // глубже предела — авария интерпретатора, а не падение
    let (code, out, _) = nulixc("test", "r.nx", &program(2, 1000));
    assert_eq!(code, 1);
    assert!(
        out.starts_with("не прошёл: t — авария: переполнение стека: глубина вызовов больше 1000"),
        "{}",
        out
    );
}

#[test]
fn interpreter_stack_follows_nesting() {
    // большой стек — только глубокой программе: под пределом адресного пространства
    // (ulimit -v) стек резервируется целиком и отнял бы место у кучи (находка третьего ревью)
    let limits = Limits::default();
    let shallow = compile("func f() -> i64 {\n\tif true {\n\t\t1\n\t} else {\n\t\t2\n\t}\n}\n");
    let small = interp::stack_for(&shallow, &limits);
    if cfg!(debug_assertions) {
        // уровень блока в отладочной сборке стоит около 10 КБ: 1000 вызовов неглубокой функции
        // требуют и так больше 64 МБ
        assert!(small < 256 << 20, "{}", small);
    } else {
        assert_eq!(small, stack::STACK_BYTES);
    }
    let mut text = String::from("func f(n: i64) -> i64 {\n\tvar r = 0\n");
    for k in 0..200 {
        text.push_str(&format!("{}if n >= 0 {{\n", "\t".repeat(k + 1)));
    }
    text.push_str(&format!("{}r = 1\n", "\t".repeat(201)));
    for k in (0..200).rev() {
        text.push_str(&format!("{}}}\n", "\t".repeat(k + 1)));
    }
    text.push_str("\tr\n}\n");
    let deep = interp::stack_for(&compile(&text), &limits);
    // 1000 вызовов на 200 с лишним уровней по 1,3 КБ — больше 256 МБ
    assert!(deep > 256 << 20, "{}", deep);
    assert!(deep <= stack::INTERP_STACK_MAX, "{}", deep);
}

#[test]
fn errors_name_the_file_and_line() {
    let text = "func main() {\n\tlet x: bool = 1\n}\n";
    let (code, _, err) = nulixc("run", "e.nx", text);
    assert_eq!(code, 1);
    assert!(err.starts_with("Ф:2: "), "{}", err);
    let (code, _, err) = nulixc("test", "e.nx", "func main( {\n");
    assert_eq!((code, err.as_str()), (1, "Ф:2: не закрыта скобка\n"));
    let out = Command::new(env!("CARGO_BIN_EXE_nulixc"))
        .arg("run")
        .output()
        .expect("nulixc не запустился");
    assert_eq!(out.status.code(), Some(2));
}

// ───────── размер и глубина ─────────

#[test]
fn translation_is_near_linear_when_ir_is() {
    // снимок ветви стоит столько, сколько в ней изменилось; у этих программ и IR растёт
    // линейно
    let n = 20_000;
    let mut many = format!("{}func f(c: bool) {{\n", PRELUDE);
    for k in 0..n {
        many.push_str(&format!(
            "\tlet x{} = mk()\n\tif c {{\n\t\teat(x{})\n\t}}\n",
            k, k
        ));
    }
    many.push_str("}\n");
    let mut wide = format!("{}enum Big {{\n", PRELUDE);
    for k in 0..n {
        wide.push_str(&format!("\tV{}(T)\n", k));
    }
    wide.push_str("}\nfunc f(take b: Big) {\n\tmatch take b {\n");
    for k in 0..n {
        wide.push_str(&format!(
            "\t\tcase V{}(t{}) {{\n\t\t\teat(t{})\n\t\t}}\n",
            k, k, k
        ));
    }
    wide.push_str("\t}\n}\n");
    let mut full = String::from("func f(x: u16) -> i64 {\n\tmatch x {\n");
    for k in 0..=u16::MAX {
        full.push_str(&format!("\t\tcase {} {{ 1 }}\n", k));
    }
    full.push_str("\t}\n}\n");
    let depth = 240;
    let mut deep = format!("{}func f(c: bool) {{\n", PRELUDE);
    for k in 0..depth {
        let tab = "\t".repeat(k + 1);
        deep.push_str(&format!(
            "{0}var t{1} = mk()\n{0}loop {{\n{0}\tt{1} = mk()\n",
            tab, k
        ));
    }
    for k in (0..depth).rev() {
        let tab = "\t".repeat(k + 1);
        deep.push_str(&format!(
            "{0}\teat(t{1})\n{0}\tif c {{\n{0}\t\tbreak\n{0}\t}}\n{0}}}\n",
            tab, k
        ));
    }
    deep.push_str("}\n");
    // параметры для чтения: их не ведут, и снимок состояния у каждого if от них не растёт
    let params: Vec<String> = (0..n).map(|k| format!("p{}: i64", k)).collect();
    let mut reads = format!("func f({}) -> i64 {{\n\tvar r = 0\n", params.join(", "));
    for k in 0..n {
        reads.push_str(&format!("\tif p{} > 0 {{\n\t\tr += 1\n\t}}\n", k));
    }
    reads.push_str("\tr\n}\n");
    // уход из областей просматривает меньшее из двух: имена покидаемых областей или то, что
    // держится
    let mut returns = format!("{}func f(c: i64) -> i64 {{\n", PRELUDE);
    for k in 0..n {
        returns.push_str(&format!("\tlet x{0} = mk()\n\teat(x{0})\n", k));
    }
    for k in 0..n {
        returns.push_str(&format!("\tif c == {0} {{\n\t\treturn {0}\n\t}}\n", k));
    }
    returns.push_str("\t-1\n}\n");
    // отложенные операнды одной инструкции просматриваются один раз
    let items: Vec<String> = (0..n).map(|k| format!("x + {}", k)).collect();
    let array = format!(
        "func f(x: i64) -> i64 {{\n\tlet a: Array[i64, {}] = [{}]\n\ta[0]\n}}\n",
        n,
        items.join(", ")
    );
    for text in [many, wide, full, deep, reads, returns, array] {
        let start = std::time::Instant::now();
        compile(&text);
        // с большим запасом: при копии всего состояния на каждой ветви время росло квадратично
        assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    }
}

/// Время одного перевода: без разбора, проверки исходника и проверщика IR.
fn lower_time(text: &str) -> std::time::Duration {
    let text = text.to_string();
    let program = stack::run(move || {
        let file = match parse_file(&text) {
            Ok(f) => f,
            Err(e) => panic!("разбор, строка {}: {}", e.line, e.message),
        };
        match check(&file) {
            Ok(p) => p,
            Err(e) => panic!("проверка, строка {}: {}", e.line, e.message),
        }
    });
    let start = std::time::Instant::now();
    if let Err(e) = lower(&program) {
        panic!("перевод: {}", e.message);
    }
    start.elapsed()
}

#[test]
fn branches_and_exits_cost_what_they_change() {
    // H простых имён держатся, затем N веток, break или continue: IR растёт как N + H, и
    // перевод тоже — ветвь и выход стоят того, что в них изменилось, а не всего, что держится.
    // Сравнение с теми же программами без имён не зависит от скорости машины; при копии
    // всего держания на каждой ветви перевод с именами был в сотни раз дольше.
    let shapes = |h: usize| {
        let n = 8000;
        let lets: String = (0..h).map(|k| format!("\tlet x{0} = {0}\n", k)).collect();
        let arms = |tabs: &str, body: &str| -> String {
            (0..n)
                .map(|k| format!("{0}case {1} {{\n{0}\t{2}\n{0}}}\n", tabs, k, body))
                .collect()
        };
        vec![
            format!(
                "func f(n: i64) -> i64 {{\n{}\tvar r = 0\n\tmatch n {{\n{}\t\telse {{\n\t\t}}\n\t}}\n\tr\n}}\n",
                lets,
                arms("\t\t", "r = 1")
            ),
            format!(
                "func f(n: i64) -> i64 {{\n{}\tloop {{\n\t\tmatch n {{\n{}\t\t\telse {{\n\t\t\t\tbreak\n\t\t\t}}\n\t\t}}\n\t}}\n\t0\n}}\n",
                lets,
                arms("\t\t\t", "break")
            ),
            format!(
                "func f(n: i64) -> i64 {{\n{}\tvar i = 0\n\twhile i < 3 {{\n\t\ti += 1\n\t\tmatch n {{\n{}\t\t\telse {{\n\t\t\t}}\n\t\t}}\n\t}}\n\ti\n}}\n",
                lets,
                arms("\t\t\t", "continue")
            ),
        ]
    };
    for (with, without) in shapes(2000).iter().zip(shapes(0)) {
        let a = lower_time(with);
        let b = lower_time(&without);
        assert!(
            a < b * 5 + std::time::Duration::from_secs(1),
            "с именами {:?}, без них {:?}",
            a,
            b
        );
    }
}

#[test]
fn long_paths_are_lowered_in_linear_time() {
    // место из n полей строится на месте, а не копией пути на каждом шаге: вчетверо длинный путь
    // переводится примерно вчетверо дольше, а при копии — в шестнадцать раз (на 8 000 полях шло
    // 24 с и брало 5 ГБ памяти). Сравнение с коротким путём не зависит от скорости машины.
    let path = |n: usize| {
        let mut text = format!("{}struct S0 {{\n\ta: T\n\tb: T\n}}\n", PRELUDE);
        for k in 1..=n {
            text.push_str(&format!("struct S{} {{\n\ta: S{}\n}}\n", k, k - 1));
        }
        text.push_str("func f(c: bool) {\n\tlet v0 = S0(a: mk(), b: mk())\n");
        for k in 1..=n {
            text.push_str(&format!("\tlet v{} = S{}(a: v{})\n", k, k, k - 1));
        }
        let place = format!("v{}{}", n, ".a".repeat(n));
        text.push_str(&format!(
            "\tif c {{\n\t\teat({0}.a)\n\t}}\n\teat({0}.b)\n}}\n",
            place
        ));
        text
    };
    let (short, long) = (lower_time(&path(2000)), lower_time(&path(8000)));
    assert!(
        long < short * 8 + std::time::Duration::from_millis(300),
        "2 000 полей — {:?}, 8 000 — {:?}",
        short,
        long
    );
    // цепочка записей без значений: `match` без ветвей спускается к `Never` циклом, а не
    // рекурсией, и место строится на месте
    let m = 50_000;
    let mut chain = String::new();
    for k in 0..m {
        chain.push_str(&format!("struct S{} {{\n\tn: S{}\n}}\n", k, k + 1));
    }
    chain.push_str(&format!(
        "struct S{} {{\n\tn: Never\n}}\nfunc f(s: S0) -> i64 {{\n\tmatch s {{\n\t}}\n}}\n",
        m
    ));
    let t = lower_time(&chain);
    assert!(t.as_secs() < 30, "{:?}", t);
}

#[test]
fn closed_scopes_compact_the_journal() {
    // временные каждой инструкции приходят и уходят в её области: закрытая область оставляет в
    // журнале держания только то, что изменила, и `break` не перебирает их. Без сжатия перевод
    // рос бы как число инструкций, умноженное на число `break`: вчетверо больше того и
    // другого — в шестнадцать раз дольше, а не вчетверо.
    let program = |n: usize| {
        let calls: String = (0..n).map(|_| "\t\tsee(mk())\n").collect();
        let arms: String = (0..n)
            .map(|k| format!("\t\t\tcase {} {{\n\t\t\t\tbreak\n\t\t\t}}\n", k))
            .collect();
        format!(
            "{}func f(n: i64) {{\n\tloop {{\n{}\t\tmatch n {{\n{}\t\t\telse {{\n\t\t\t\tbreak\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n",
            PRELUDE, calls, arms
        )
    };
    let (short, long) = (lower_time(&program(4000)), lower_time(&program(16000)));
    assert!(
        long < short * 8 + std::time::Duration::from_millis(300),
        "4 000 — {:?}, 16 000 — {:?}",
        short,
        long
    );
}

/// Наибольшая вложенность блоков IR в модуле.
fn ir_depth(m: &Module) -> usize {
    fn block(b: &nulixc::ir::Block) -> usize {
        b.stmts.iter().map(stmt).max().unwrap_or(0)
    }
    fn stmt(s: &nulixc::ir::Stmt) -> usize {
        use nulixc::ir::Stmt;
        match s {
            Stmt::If {
                then, otherwise, ..
            } => 1 + block(then).max(block(otherwise)),
            Stmt::Switch {
                cases, otherwise, ..
            } => {
                let inner = cases.iter().map(|c| block(&c.body));
                1 + inner.chain(otherwise.iter().map(block)).max().unwrap_or(0)
            }
            Stmt::Loop { body, .. } => 1 + block(body),
            _ => 0,
        }
    }
    m.decls
        .iter()
        .map(|d| match d {
            nulixc::ir::Decl::Func(f) => block(&f.body),
            nulixc::ir::Decl::Test(t) => block(&t.body),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// Сколько инструкций в IR модуля, вложенные считая.
fn ir_size(m: &Module) -> usize {
    fn block(b: &nulixc::ir::Block) -> usize {
        b.stmts.iter().map(stmt).sum()
    }
    fn stmt(s: &nulixc::ir::Stmt) -> usize {
        use nulixc::ir::Stmt;
        1 + match s {
            Stmt::If {
                then, otherwise, ..
            } => block(then) + block(otherwise),
            Stmt::Switch {
                cases, otherwise, ..
            } => {
                cases.iter().map(|c| block(&c.body)).sum::<usize>()
                    + otherwise.iter().map(block).sum::<usize>()
            }
            Stmt::Loop { body, .. } => block(body),
            _ => 0,
        }
    }
    m.decls
        .iter()
        .map(|d| match d {
            nulixc::ir::Decl::Func(f) => block(&f.body),
            nulixc::ir::Decl::Test(t) => block(&t.body),
            _ => 0,
        })
        .sum()
}

#[test]
fn ir_depth_follows_source_depth() {
    // предел вложенности IR зависит от того, насколько перевод углубляет исходник
    // (`spec/ir-core.md`): ширина образца и длина цепочки else if глубины не добавляют
    let n = 5000;
    let parts = vec!["bool"; n].join(", ");
    let trues = vec!["true"; n].join(", ");
    let literals = format!(
        "func f(t: ({})) -> i64 {{\n\tmatch t {{\n\t\tcase ({}) {{ 1 }}\n\t\telse {{ 0 }}\n\t}}\n}}\n",
        parts, trues
    );
    let opts = vec!["Opt"; n].join(", ");
    let somes: Vec<String> = (0..n).map(|k| format!("Some(a{})", k)).collect();
    let views = format!(
        "{}enum Opt {{\n\tNo\n\tSome(T)\n}}\nfunc f(t: ({})) -> i64 {{\n\tmatch t {{\n\t\tcase ({}) {{\n\t\t\tsee(a0)\n\t\t\tsee(a{})\n\t\t\t1\n\t\t}}\n\t\telse {{ 0 }}\n\t}}\n}}\n",
        PRELUDE,
        opts,
        somes.join(", "),
        n - 1
    );
    let mut chain = String::from("func f(x: i64) -> i64 {\n\tif x == 0 {\n\t\t0\n");
    for k in 1..n {
        chain.push_str(&format!("\t}} else if x == {0} {{\n\t\t{0}\n", k));
    }
    chain.push_str("\t} else {\n\t\t-1\n\t}\n}\n");
    for (text, most) in [(literals, 3), (views, 4), (chain, 2)] {
        let m = compile(&text);
        let depth = ir_depth(&m);
        assert!(depth <= most, "глубина IR {} больше {}", depth, most);
    }
}

#[test]
fn alternatives_share_one_body() {
    // у ветви из нескольких альтернатив без представлений тело одно: вложенные match с
    // альтернативами не множат IR с каждым уровнем
    let depth = 24;
    let mut text = String::from("enum E {\n\tA\n\tB\n\tC\n}\nfunc f(e: E) -> i64 {\n\tvar r = 0\n");
    for k in 0..depth {
        let tab = "\t".repeat(k + 1);
        text.push_str(&format!(
            "{0}match e {{\n{0}\tcase A, B {{\n{0}\t\tr += 1\n",
            tab
        ));
    }
    for k in (0..depth).rev() {
        let tab = "\t".repeat(k + 1);
        text.push_str(&format!("{0}\t}}\n{0}\tcase C {{ }}\n{0}}}\n", tab));
    }
    text.push_str("\tr\n}\n");
    let m = compile(&text);
    let size = ir_size(&m);
    assert!(size < 100 * depth, "инструкций IR: {}", size);
    let got = interp::call(
        &m,
        "f",
        vec![Value::Enum("E".to_string(), 1, Vec::new())],
        Limits::default(),
    );
    assert_eq!(got, Ok(Value::Int(nulixc::ir::Scalar::I64, depth as i128)));
}

#[test]
fn deep_programs_are_translated() {
    // у предела вложенности разборщика (256): вложенные if, match и выражения
    let n = 240;
    let mut ifs = String::from("func f(c: bool) -> i64 {\n\tvar x = 0\n");
    ifs.push_str(&"\tif c {\n\t\tx += 1\n".repeat(n));
    ifs.push_str(&"\t}\n".repeat(n));
    ifs.push_str("\tx\n}\n");
    let mut matches = String::from("func f(x: i64) -> i64 {\n");
    matches.push_str(&"\tmatch x {\n\t\tcase 0 {\n".repeat(n / 2));
    matches.push_str("\t\t\t1\n");
    matches.push_str(&"\t\t}\n\t\telse { 2 }\n\t}\n".repeat(n / 2));
    matches.push_str("}\n");
    let mut parens = String::from("func f(x: i64) -> i64 {\n\t");
    parens.push_str(&"(x + ".repeat(n));
    parens.push('1');
    parens.push_str(&")".repeat(n));
    parens.push_str("\n}\n");
    let calls = [
        (ifs, vec![Value::Bool(true)], n as i128),
        (matches, vec![Value::Int(nulixc::ir::Scalar::I64, 0)], 1),
        (
            parens,
            vec![Value::Int(nulixc::ir::Scalar::I64, 2)],
            2 * n as i128 + 1,
        ),
    ];
    for (text, args, want) in calls {
        let m = compile(&text);
        let got = interp::call(&m, "f", args, Limits::default());
        assert_eq!(got, Ok(Value::Int(nulixc::ir::Scalar::I64, want)));
    }
}
