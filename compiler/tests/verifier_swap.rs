//! Восемнадцать программ для инструкции `swap` проверщика IR. Из комплекта повторной проверки
//! внешнего рецензента (28 ноября 2026): он написал их после появления `swap` в проверщике и
//! интерпретаторе.
//!
//! Для каждой записано: принимает ли проверщик и — для отвергнутых — какая причина названа в его
//! сообщении. Тест проверяет также главное свойство: проверщик не вправе принять то, что
//! интерпретатор находит неверным; а у каждой отвергнутой здесь программы интерпретатор действительно
//! находит неверный IR (то есть отказы проверщика обоснованы, а не перестраховка).
//!
//! Что проверяют программы: обмен двух целых значений (s01–s03, s11), попытки обмена с неполным,
//! пустым или перемещённым значением (s05, s06, s16), несовпадающие типы (s04, s14), запись в
//! параметр для чтения и в параметр `mut` (s07, s08), гашение факта об известном варианте после
//! обмена (s09, s10, s13, s18), обмен элемента массива с переменной-номером (s12), обмен в цикле
//! (s15) и содержимого варианта (s17).
//!
//! Запуск (из каталога `compiler/`):
//!     cargo test --test verifier_swap -- --nocapture

use nulixc::interp::{self, Limits, Stop};
use nulixc::ir_text::parse;
use nulixc::lower::infer_crash;
use nulixc::verify::verify;

const PRE: &str = r##"ir 1

struct Token { id: i64 }
struct Pair { a: Token, b: Token }
struct Wrap { p: Pair, n: i64 }
enum E2 { A(Token), B(Token), C }
enum D { L(i64), R(i64) }

impl std.Copy for D { }
"##;

struct Case {
    name: &'static str,
    body: &'static str,
    accepted: bool,
    reason: &'static str,
}
const S01: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  swap t1, t2
  drop t1
  drop t2
}
test "t" { call f() }
"##;
const S02: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  swap t1, t1
  drop t1
}
test "t" { call f() }
"##;
const S03: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  swap p.a, p.b
  drop p
}
test "t" { call f() }
"##;
const S04: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  swap p, p.a
  drop p
}
test "t" { call f() }
"##;
const S05: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  t3: Token = make Token(id: const 3)
  t4: Token = make Token(id: const 4)
  q: Pair = make Pair(a: move t3, b: move t4)
  x: Token = move p.a
  swap p, q
  drop x
  drop p
  drop q
}
test "t" { call f() }
"##;
const S06: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  drop t1
  swap t1, t2
  drop t2
}
test "t" { call f() }
"##;
const S07: &str = r##"
func g(p: Pair) {
  t3: Token = make Token(id: const 3)
  swap p.a, t3
  drop t3
}
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  call g(borrow p)
  drop p
}
test "t" { call f() }
"##;
const S08: &str = r##"
func g(p: Pair mut) {
  t3: Token = make Token(id: const 3)
  swap p.a, t3
  drop t3
}
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  call g(borrow mut p)
  drop p
}
test "t" { call f() }
"##;
const S09: &str = r##"
func f() {
  d0: D = make D.L(const 1)
  d1: D = make D.R(const 2)
  switch d0 {
    case L {
      swap d0, d1
      x: i64 = copy d0.L.0
    }
    case R { }
  } [held:]
}
test "t" { call f() }
"##;
const S10: &str = r##"
func f() {
  d0: D = make D.L(const 1)
  d1: D = make D.R(const 2)
  switch d1 {
    case R {
      swap d0, d1
      x: i64 = copy d1.R.0
    }
    case L { }
  } [held:]
}
test "t" { call f() }
"##;
const S11: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  arr: Array[Token, 2] = array(move t1, move t2)
  i: i64 = const 0
  j: i64 = const 1
  swap arr[i], arr[j]
  drop arr
}
test "t" { call f() }
"##;
const S12: &str = r##"
func f() {
  arr: Array[i64, 3] = array(const 10, const 20, const 30)
  i: i64 = const 1
  swap arr[i], i
  x: i64 = copy arr[1]
  y: i64 = copy i
}
test "t" { call f() }
"##;
const S13: &str = r##"
func f() {
  d0: D = make D.L(const 1)
  d1: D = make D.R(const 2)
  arr: Array[D, 2] = array(copy d0, copy d1)
  i: i64 = const 0
  j: i64 = const 1
  switch arr[i] {
    case L {
      swap arr[i], arr[j]
      x: i64 = copy arr[i].L.0
    }
    case R { }
  } [held:]
}
test "t" { call f() }
"##;
const S14: &str = r##"
func f() {
  a: i64 = const 1
  b: u64 = const 2
  swap a, b
}
test "t" { call f() }
"##;
const S15: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  i: i64 = const 0
  loop W [held: t1, t2, i] {
    swap t1, t2
    i = add.i64(copy i, const 1)
    c: bool = ge.i64(copy i, const 3)
    if c { break W } else { } [held: t1, t2, i]
  } [held: t1, t2, i]
  drop t1
  drop t2
}
test "t" { call f() }
"##;
const S16: &str = r##"
func f() {
  t1: Token = make Token(id: const 1)
  t2: Token = make Token(id: const 2)
  p: Pair = make Pair(a: move t1, b: move t2)
  q: Pair = move p
  t3: Token = make Token(id: const 3)
  swap p.a, t3
  drop q
  drop t3
}
test "t" { call f() }
"##;
const S17: &str = r##"
func f() {
  tk: Token = make Token(id: const 1)
  e: E2 = make E2.A(move tk)
  t2: Token = make Token(id: const 2)
  switch e {
    case A {
      swap e.A.0, t2
    }
    case B { drop e  e = make E2.C }
    case C { }
  } [held: e, t2]
  drop e
  drop t2
}
test "t" { call f() }
"##;
const S18: &str = r##"
func f() {
  tk: Token = make Token(id: const 1)
  e: E2 = make E2.A(move tk)
  tk2: Token = make Token(id: const 2)
  e2: E2 = make E2.B(move tk2)
  switch e {
    case A {
      swap e, e2
      u: Token = move e.A.0
      drop u
    }
    case B { }
    case C { }
  } [held: e, e2]
  drop e
  drop e2
}
test "t" { call f() }
"##;

fn cases() -> Vec<Case> {
    let c = |name, body, accepted, reason| Case {
        name,
        body,
        accepted,
        reason,
    };
    vec![
        c("s01_swap_two_tokens", S01, true, ""),
        c("s02_swap_same_place", S02, true, ""),
        c("s03_swap_disjoint_fields", S03, true, ""),
        c(
            "s04_swap_part_with_whole_type_mismatch",
            S04,
            false,
            "типы Pair и Token разные",
        ),
        c(
            "s05_swap_after_partial_move",
            S05,
            false,
            "в p нет значения целиком",
        ),
        c(
            "s06_swap_one_empty_place",
            S06,
            false,
            "в t1 нет значения целиком",
        ),
        c(
            "s07_swap_into_readonly_param",
            S07,
            false,
            "p — параметр для чтения",
        ),
        c("s08_swap_into_mut_param_part_ok", S08, true, ""),
        c(
            "s09_variant_fact_after_swap",
            S09,
            false,
            "вариант в d0 здесь неизвестен",
        ),
        c(
            "s10_variant_fact_of_other_place_after_swap",
            S10,
            false,
            "вариант в d1 здесь неизвестен",
        ),
        c("s11_swap_array_elements_noncopy", S11, true, ""),
        c("s12_swap_element_with_index_variable", S12, true, ""),
        c(
            "s13_variant_fact_through_index_swap",
            S13,
            false,
            "вариант в arr[i] здесь неизвестен",
        ),
        c(
            "s14_swap_type_mismatch",
            S14,
            false,
            "типы i64 и u64 разные",
        ),
        c("s15_swap_in_loop_keeps_ownership", S15, true, ""),
        c(
            "s16_swap_part_whose_whole_was_moved",
            S16,
            false,
            "в p.a нет значения целиком",
        ),
        c("s17_swap_enum_payload_in_known_variant", S17, true, ""),
        c(
            "s18_swap_then_use_old_variant_payload",
            S18,
            false,
            "вариант в e здесь неизвестен",
        ),
    ]
}

#[test]
fn swap_cases() {
    let mut problems: Vec<String> = Vec::new();
    println!(
        "{:<44} {:<12} {:<12}",
        "программа", "проверщик", "интерпретатор"
    );
    for c in cases() {
        let text = format!("{}{}", PRE, c.body);
        let mut m = match parse(&text) {
            Ok(m) => m,
            Err(e) => {
                problems.push(format!("{}: не читается: {:?}", c.name, e));
                continue;
            }
        };
        // о требованиях эти программы не говорят: `crash` дописан, как это делает перевод
        infer_crash(&mut m);
        let v = verify(&m);
        let invalid = match interp::run_tests(&m, Limits::default()) {
            Ok(rs) => rs
                .iter()
                .any(|r| matches!(r.stop, Some(Stop::InvalidIr(_)))),
            Err(Stop::InvalidIr(_)) => true,
            Err(_) => false,
        };
        println!(
            "{:<44} {:<12} {:<12}",
            c.name,
            if v.is_ok() {
                "принято"
            } else {
                "отвергнуто"
            },
            if invalid {
                "неверный IR"
            } else {
                "исполнено"
            }
        );
        if v.is_ok() && invalid {
            problems.push(format!(
                "{}: ДЫРА — принято, а интерпретатор находит неверный IR",
                c.name
            ));
        }
        if v.is_ok() != c.accepted {
            problems.push(format!(
                "{}: ожидалось «{}»",
                c.name,
                if c.accepted {
                    "принято"
                } else {
                    "отвергнуто"
                }
            ));
        }
        if !c.accepted && !invalid {
            problems.push(format!(
                "{}: отвергнуто, хотя интерпретатор неверного IR не находит",
                c.name
            ));
        }
        if let Err(e) = &v {
            if !c.reason.is_empty() && !e.message.contains(c.reason) {
                problems.push(format!("{}: причина другая: «{}»", c.name, e.message));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
