//! Текстовая форма IR: запись и обратное чтение без потерь.
//!
//! Проверяется: канонические тексты и модуль прелюдии читаются и записываются обратно буква в
//! букву; примеры IR из `spec/ir-core.md` и `spec/core-interfaces.md` записаны в канонической
//! форме; имена шага 4 читаются по области видимости; случайные модули, в том числе с записями
//! шага 4, переживают запись и чтение без изменений; раскладка и комментарии на прочитанное не
//! влияют; неверный текст отвергается с номером строки.

use nulixc::ir::*;
use nulixc::ir_text::{parse, print};

/// Текст читается, и запись прочитанного совпадает с ним буква в букву.
fn canonical(text: &str) {
    let m = match parse(text) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}\n{}", e.line, e.message, text),
    };
    let again = print(&m);
    assert_eq!(again, text, "запись прочитанного отличается от текста");
    assert_eq!(parse(&again), Ok(m));
}

/// Все конструкции ядра шага 2.
const ALL_CONSTRUCTS: &str = r##"ir 1

struct Point { x: f64, y: f64 }

struct Pair { a: i64, b: i64 }

struct Empty { }

enum Shape { Circle(f64), Rect(w: f64, h: f64), Dot }

enum Dir { North, South }

enum Never { }

func gcd(a: u64, b: u64) -> u64 uses (crash) {
  x: u64 = copy a
  y: u64 = copy b
  loop L0 [held: x, y] {
    t0: bool = ne.u64(copy y, const 0)
    if t0 { } else {
      break L0
    } [held: x, y]
    r: u64 = rem.u64(copy x, copy y)
    x = copy y
    y = copy r
  } [held: x, y]
  return copy x
}

func area(s: Shape) -> f64 {
  switch s {
    case Circle {
      r: f64 = copy s.Circle.0
      t0: f64 = mul.f64(copy r, copy r)
      t1: f64 = mul.f64(const 3.141592653589793, copy t0)
      return copy t1
    }
    case Rect {
      t2: f64 = mul.f64(copy s.Rect.w, copy s.Rect.h)
      return copy t2
    }
    case Dot {
      return const 0.0
    }
  }
}

func fill(buf: Array[u8, 4] mut, v: u8) {
  i: i64 = const 0
  loop L1 [held: i] {
    t0: bool = lt.i64(copy i, const 4)
    if t0 { } else {
      break L1
    } [held: i]
    buf[i] = copy v
    i = add.i64(copy i, const 1)
    continue L1
  } [held: i]
  buf[0] = const 255
  return
}

func `swap`(p: Pair mut) {
  t0: i64 = copy p.a
  p.a = copy p.b
  p.b = copy t0
  swap p.a, p.b
}

func pack(p: Point take, d: Dir) -> (Point, Pair, Dir) {
  local q: Pair
  q = make Pair(a: const 1, b: const -2)
  q.b = neg.i64(copy q.a)
  call `swap`(borrow mut q)
  t0: (Point, Pair, Dir) = tuple(move p, copy q, copy d)
  return move t0
}

func shapes() -> Array[Shape, 3] {
  a: Shape = make Shape.Circle(const 1.5)
  b: Shape = make Shape.Rect(w: const 2.0, h: const 0.5)
  c: Shape = make Shape.Dot
  e: Empty = make Empty()
  drop e
  arr: Array[Shape, 3] = array(move a, move b, move c)
  return move arr
}

func note(b: bool) { }

func classify(x: i32, flag: bool, ch: char) -> f64 {
  t0: i64 = conv.i32.i64(copy x)
  t1: i64 = neg.i64(copy t0)
  t2: bool = not.bool(copy flag)
  t3: f64 = conv.i64.f64(copy t1)
  switch ch {
    case 'a' {
      call note(copy t2)
    }
    case '\n' {
      crash "перевод строки"
    }
    else { }
  } [held: t3]
  switch x {
    case -1 { }
    case 0 {
      t4: f64 = const -0.0
      return copy t4
    }
    else { }
  } [held: t3]
  switch flag {
    case true { }
    case false { }
  } [held: t3]
  return copy t3
}

func grid(g: Array[Array[i64, 2], 2]) -> i64 {
  t0: i64 = copy g[1][0]
  t1: (i64, i64) = tuple(copy t0, copy g[0][1])
  t2: ((i64, i64), ()) = tuple(copy t1, const ())
  return copy t2.0.1
}

test "gcd(12, 18) = 6" {
  t0: u64 = call gcd(const 12, const 18)
  t1: bool = eq.u64(copy t0, const 6)
  if t1 { } else {
    crash "assert"
  } [held:]
}
"##;

/// Имена в обратных кавычках, составные имена функций, экранирование в строках и символах.
const NAMES_AND_ESCAPES: &str = r##"ir 1

struct `struct` { `u8`: u8, имя: i64, `два слова`: bool, `1x`: char, `a.b`: f32 }

enum `held` { `true`, `case`(`struct`), Значение(`;`: i8) }

func `copy`.длина(self: `struct`, `move`: `held` take, xs: Array[i64, 3]) -> i64 uses (fs, net) {
  t0: i64 = copy self.имя
  t1: u8 = copy self.`u8`
  `case`: i64 = const 2
  `case` = const 1
  t2: i64 = copy xs[`case`]
  drop `move`
  switch t0 {
    case 1 { }
    else {
      crash "кавычка \" обратная черта \\ табуляция \t нуль \0 возврат \r звонок \u{7} конец"
    }
  } [held: t0]
  t3: char = const '\''
  t4: char = const '"'
  t5: char = const '\u{1b}'
  t6: char = const '🙂'
  return copy t0
}

func `Array`.`i64`(`borrow`: `Array`) {
  call `copy`.длина(borrow `borrow`)
}

test "" { }
"##;

/// Опыт шага 3 (`spec/ir-borrows.md`, раздел 3): ссылки, место через ссылку, `end`, заёмы в
/// состояниях, ссылка-результат `ref(a)`, `uses (suspend)` и `await call`.
const STEP3_EXPERIMENT: &str = r##"ir 1

struct Pair { a: i64, b: i64 }

func first(a: Array[i64, 4]) -> ref(a) i64 {
  r: ref i64 = borrow a[0]
  return copy r
}

func pick(a: Array[i64, 4] mut, i: i64) -> mut ref(a) i64 {
  m: mut ref i64 = borrow mut a[i]
  t0: i64 = copy *m
  t1: bool = gt.i64(copy t0, const 0)
  if t1 {
    return move m
  } else {
    end m
  } [held:]
  a[0] = const 1
  m2: mut ref i64 = borrow mut a[0]
  return move m2
}

func walk(a: Array[i64, 4]) -> i64 {
  r: ref Array[i64, 4] = borrow a
  i: i64 = const 0
  s: i64 = const 0
  loop L [held:] [loans: r = a] {
    t0: bool = lt.i64(copy i, const 4)
    if t0 { } else {
      break L
    } [held:] [loans: r = a]
    t1: i64 = copy *r[i]
    s = add.i64(copy s, copy t1)
    i = add.i64(copy i, const 1)
  } [held:] [loans: r = a]
  end r
  return copy s
}

func bump(p: Pair take, c: bool) -> i64 {
  m: mut ref i64 = borrow mut p.a
  if c {
    *m = const 5
  } else { } [held: p] [loans: m = mut p.a]
  end m
  t0: i64 = copy p.a
  drop p
  return copy t0
}

func tick() uses (suspend) { }

func await_read(p: Pair) -> i64 uses (suspend) {
  r: ref i64 = borrow p.a
  await call tick()
  t0: i64 = copy *r
  end r
  t1: i64 = copy p.b
  t2: i64 = add.i64(copy t0, copy t1)
  return copy t2
}

func use_first(a: Array[i64, 4] take) -> i64 {
  x: ref i64 = call first(borrow a)
  v: i64 = copy *x
  end x
  a[1] = copy v
  t0: i64 = copy a[1]
  drop a
  return copy t0
}

test "ожидание" {
  p: Pair = make Pair(a: const 1, b: const 2)
  t0: i64 = await call await_read(borrow p)
  drop p
}
"##;

/// Шаг 4 (`spec/core-interfaces.md`, раздел 4): параметры обобщения с ограничениями
/// и переменными требований, интерфейсы с требуемыми интерфейсами и реализациями по умолчанию,
/// реализации интерфейсов и собственные методы, аргументы обобщения у типов, вызовов и `make`,
/// вызовы `(T as I).m` и `(T).m`, требования и запреты, имена прелюдии `std.…`.
const STEP4: &str = r##"ir 1

struct Pair[T] { a: T, b: T }

impl[T: std.Eq] std.Eq for Pair[T] {
  func eq(self: Pair[T], other: Pair[T]) -> bool uses ((T as std.Eq).eq) {
    t0: bool = call (T as std.Eq).eq(borrow self.a, borrow other.a)
    if t0 {
      t1: bool = call (T as std.Eq).eq(borrow self.b, borrow other.b)
      return copy t1
    } else {
      return const false
    }
  }
}

impl[T] Pair[T] {
  func first(self: Pair[T] take) -> T {
    t0: T = move self.a
    drop self.b
    return move t0
  }
}

impl Pair[i64] {
  func sum(self: Pair[i64]) -> i64 uses (crash) {
    t0: i64 = add.i64(copy self.a, copy self.b)
    return copy t0
  }
}

impl std.Copy for (i64, bool) { }

interface Bigger[U]: std.Ord and std.From[U] {
  func big(self: Self) -> bool
  func bigger(self: Self, other: Self) -> bool uses ((Self as std.Ord).cmp) {
    t0: std.Order = call (Self as std.Ord).cmp(borrow self, borrow other)
    switch t0 {
      case Greater {
        return const true
      }
      else {
        return const false
      }
    }
  }
}

func max[T: std.Ord](a: T take, b: T take) -> T uses ((T as std.Ord).cmp) {
  t0: std.Order = call (T as std.Ord).cmp(borrow a, borrow b)
  switch t0 {
    case Less {
      drop a
      return move b
    }
    else {
      drop b
      return move a
    }
  }
}

func max3[T: std.Ord](a: T take, b: T take, c: T take) -> T uses ((T as std.Ord).cmp) {
  t0: T = call max[T](move a, move b)
  t1: T = call max[T](move t0, move c)
  return move t1
}

func convert[T: std.From[i64] and std.Copy](x: i64) -> T uses ((T as std.From[i64]).from) {
  t0: T = call (T as std.From[i64]).from(copy x)
  return copy t0
}

interface Same: std.Eq uses (crash) and std.Copy {
  func same(self: Self) -> bool uses ((Self as std.Eq).eq)
}

func alike[T: std.Eq uses (crash, E, (U as std.Ord).cmp) and std.Copy, U: std.Ord uses (), uses E](x: T, y: U) { }

struct Router[uses E] { hits: u64 }

func wait[uses E]() uses (E) { }

func quick[uses F without (suspend)]() uses (F) { }

func serve[uses E, uses F without (suspend)](r: Router[uses (E)] mut) uses (E, F, fs) without (crash) {
  await call wait[uses (E)]()
  call quick[uses (F)]()
  call quick[uses ()]()
}

test "обобщения" {
  p: Pair[i64] = make Pair[i64](a: const 1, b: const 2)
  q: Pair[i64] = make Pair[i64](a: const 1, b: const 2)
  t0: bool = call (Pair[i64] as std.Eq).eq(borrow p, borrow q)
  t1: i64 = call (Pair[i64]).sum(borrow p)
  t2: i64 = call max[i64](copy t1, const 3)
  t3: i64 = call (Pair[i64]).first(move p)
  o: std.Option[i64] = make std.Option[i64].Some(copy t3)
  n: std.Option[i64] = make std.Option[i64].None
  w: std.Order = make std.Order.Less
  x: i64 = call (i64 as std.From[i64]).from(copy t2)
  drop q
}
"##;

/// Шаг 4: имена в обратных кавычках там, где их читают по области видимости. Параметр типа
/// `` `std` `` — не приставка прелюдии, `` `crash` `` в требованиях — переменная, а `crash` —
/// свойство; у метода одно имя, хоть и с точкой; `and` — имя, а не слово формы; `std.Order` без
/// кавычек — тип прелюдии, даже рядом с параметром `` `std.Order` ``; параметр реализации виден
/// и после метода, который объявил параметр с тем же именем.
const STEP4_NAMES: &str = r##"ir 1

struct `std` { x: i64 }

struct `T x`[`Self`, `std`] { a: `Self`, b: `std` }

interface and { }

interface std.`два слова`[`uses`]: and and std.and {
  func `a.b`(self: Self, x: `uses`) -> std.`std`
}

func `std`.new[T: and and and uses (crash, `crash`, T, fs), uses `crash`, uses T](x: `std`, y: T take) -> `T x`[T, `std`] uses (crash, `crash`, T, fs) without (`std`) {
  t0: `T x`[T, `std`] = make `T x`[T, `std`](a: move y, b: move x)
  t1: bool = call (`std` as and).m(borrow t0)
  call (std.`std`).`m n`[uses (`crash`)]()
  return move t0
}

struct `T y`[`std.Order`] { a: std.Order, b: `std.Order` }

func g[`std.Eq`, T: std.Eq](x: `std.Eq`) { }

impl[T] X {
  func a[T]() { }
  func b(x: T) { }
}
"##;

#[test]
fn golden_texts_are_canonical() {
    canonical(ALL_CONSTRUCTS);
    canonical(NAMES_AND_ESCAPES);
    canonical(STEP3_EXPERIMENT);
    canonical(STEP4);
    canonical(STEP4_NAMES);
    canonical("ir 1\n");
}

/// Модуль прелюдии записан в канонической форме.
#[test]
fn prelude_is_canonical() {
    canonical(PRELUDE);
}

/// Шаг 4: имя читается по области видимости — параметр типа, переменная требований или
/// объявленное имя, — и прочитанное соответствует тексту.
#[test]
fn step4_names_are_read_by_scope() {
    let m = match parse(STEP4_NAMES) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}", e.line, e.message),
    };
    let Decl::Struct(s) = &m.decls[1] else {
        panic!("второе объявление — запись");
    };
    assert_eq!(s.fields[0].ty, Type::Param("Self".to_string()));
    assert_eq!(s.fields[1].ty, Type::Param("std".to_string()));
    let Decl::Interface(i) = &m.decls[3] else {
        panic!("четвёртое объявление — интерфейс");
    };
    assert_eq!(i.name, "std.два слова");
    let supers: Vec<&str> = i.supers.iter().map(|s| s.iface.name.as_str()).collect();
    assert_eq!(supers, ["and", "std.and"]);
    assert_eq!(i.methods[0].func.name, "a.b");
    assert!(!i.methods[0].default);
    assert_eq!(i.methods[0].func.params[0].ty, Type::SelfType);
    assert_eq!(
        i.methods[0].func.params[1].ty,
        Type::Param("uses".to_string())
    );
    assert_eq!(
        i.methods[0].func.result,
        Type::Named("std.std".to_string(), Vec::new())
    );
    let Decl::Func(f) = &m.decls[4] else {
        panic!("пятое объявление — функция");
    };
    assert_eq!(f.name, "std.new");
    assert_eq!(f.params[0].ty, Type::Named("std".to_string(), Vec::new()));
    assert_eq!(f.params[1].ty, Type::Param("T".to_string()));
    assert_eq!(
        f.uses,
        [
            Req::Crash,
            Req::Var("crash".to_string()),
            Req::Var("T".to_string()),
            Req::Name("fs".to_string()),
        ]
    );
    assert_eq!(f.without, [Req::Name("std".to_string())]);
    // граница — у последнего названного интерфейса, и имена в ней — той же области
    let Generic::Type { bounds, .. } = &f.generics[0] else {
        panic!("первый параметр — параметр типа");
    };
    assert_eq!(bounds.len(), 2);
    assert_eq!(bounds[0].uses, None);
    assert_eq!(bounds[1].uses.as_ref(), Some(&f.uses));
    // имя прелюдии параметром не бывает, даже если параметр назван так же
    let Decl::Struct(s) = &m.decls[5] else {
        panic!("шестое объявление — запись");
    };
    assert_eq!(
        s.fields[0].ty,
        Type::Named("std.Order".to_string(), Vec::new())
    );
    assert_eq!(s.fields[1].ty, Type::Param("std.Order".to_string()));
    let Decl::Func(g) = &m.decls[6] else {
        panic!("седьмое объявление — функция");
    };
    let Generic::Type { bounds, .. } = &g.generics[1] else {
        panic!("второй параметр — параметр типа");
    };
    assert_eq!(bounds[0].iface.name, "std.Eq");
    assert_eq!(g.params[0].ty, Type::Param("std.Eq".to_string()));
    // параметр метода с тем же именем, что у параметра реализации, снимается с концом метода,
    // а параметр реализации остаётся виден
    let Decl::Impl(im) = &m.decls[7] else {
        panic!("восьмое объявление — реализация");
    };
    assert_eq!(im.methods[1].params[0].ty, Type::Param("T".to_string()));
    // вне объявления параметры не видны: тот же текст — объявленный тип
    let outside = parse("ir 1\n\nfunc h(y: T) { }\n").unwrap();
    let Decl::Func(h) = &outside.decls[0] else {
        panic!("функция");
    };
    assert_eq!(h.params[0].ty, Type::Named("T".to_string(), Vec::new()));
}

/// Примеры IR в документах. Пример без заголовка `ir 1` — объявления модуля: заголовок
/// дописывается перед чтением.
#[test]
fn spec_examples_are_canonical() {
    for (file, least) in [("ir-core.md", 2), ("core-interfaces.md", 1)] {
        let path = format!("{}/../spec/{}", env!("CARGO_MANIFEST_DIR"), file);
        let doc = std::fs::read_to_string(&path).expect("не найден документ");
        let mut blocks = 0;
        let mut rest = doc.as_str();
        while let Some(start) = rest.find("```ir\n") {
            let body = &rest[start + "```ir\n".len()..];
            let end = body.find("```").expect("блок ```ir не закрыт");
            let block = &body[..end];
            if block.starts_with("ir ") {
                canonical(block);
            } else {
                canonical(&format!("ir 1\n\n{}", block));
            }
            blocks += 1;
            rest = &body[end + 3..];
        }
        assert!(
            blocks >= least,
            "в spec/{} меньше {} примеров IR",
            file,
            least
        );
    }
}

#[test]
fn reading_ignores_layout_and_comments() {
    let loose = "ir 1 ; заголовок\nstruct   P{x:u8,y:u8}\nfunc `f`(a: P) -> () uses () { x: u8 = copy a.x ; комментарий\nreturn }\ntest \"\\u{41}\\'\" {}";
    let canon = "ir 1\n\nstruct P { x: u8, y: u8 }\n\nfunc f(a: P) {\n  x: u8 = copy a.x\n  return\n}\n\ntest \"A'\" { }\n";
    assert_eq!(parse(loose), parse(canon));
    canonical(canon);
}

#[test]
fn errors_name_the_line() {
    let cases: &[(&str, u32, &str)] = &[
        ("", 1, "ожидалось: «ir»; стоит конец текста"),
        ("ir 2\n", 1, "версия IR 2 не поддерживается"),
        ("ir 1\n\nstruct copy { }\n", 3, "«copy» — слово текстовой формы"),
        // простота — реализация std.Copy, а не слово перед типом
        ("ir 1\n\ncopy struct P { }\n", 3, "ожидалось: объявление"),
        (
            "ir 1\n\nfunc f() {\n  x: (u8) = const 1\n}\n",
            4,
            "у кортежа не меньше двух элементов",
        ),
        ("ir 1\n\nfunc f() {\n  x: S = make S\n}\n", 4, "make T(…)"),
        (
            "ir 1\n\nfunc f() {\n  x: i64 = neg.i64(copy a, copy b)\n}\n",
            4,
            "операция neg берёт операндов: 1; дано: 2",
        ),
        (
            "ir 1\n\nfunc f() {\n  x: (u8, u8) = tuple(copy a)\n}\n",
            4,
            "у кортежа не меньше двух элементов",
        ),
        ("ir 1\n\nfunc f() {\n  x: u8 = foo\n}\n", 4, "ожидалось: значение"),
        ("ir 1\n\nfunc f() {\n  swap a b\n}\n", 4, "ожидалось: «,»"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy u8\n}\n", 4, "«u8» — слово текстовой формы"),
        (
            "ir 1\n\nfunc f() {\n  switch x {\n    case 1.5 { }\n  }\n}\n",
            5,
            "вариант, целое, символ",
        ),
        (
            "ir 1\n\nfunc f() {\n  x: Array[u8, -1] = array()\n}\n",
            4,
            "вне допустимых пределов",
        ),
        ("ir 1\n\nfunc f() {\n  crash \"\\q\"\n}\n", 4, "неизвестное экранирование \\q"),
        // опыт шага 3
        ("ir 1\n\nfunc f() {\n  x: u8 = copy *\n}\n", 5, "ожидалось: имя"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy a.*b\n}\n", 4, "ожидалось: имя"),
        ("ir 1\n\nfunc f() {\n  await tick()\n}\n", 4, "ожидалось: «call»"),
        ("ir 1\n\nfunc f() {\n  end 1\n}\n", 4, "ожидалось: имя"),
        (
            "ir 1\n\nfunc f() {\n  loop L [held:] [loans: ] { }\n}\n",
            4,
            "ожидалось: имя",
        ),
        (
            "ir 1\n\nfunc f() {\n  loop L [held:] [loans: r x] { }\n}\n",
            4,
            "ожидалось: «=»",
        ),
        ("ir 1\n\nfunc f(a: u8) -> ref(a i64 { }\n", 3, "ожидалось: «)»"),
        ("ir 1\n\nfunc f() {\n  crash \"не закрыта\n}\n", 4, "кавычка не закрыта"),
        ("ir 1\n\nfunc f() {\n  x: f64 = const 1e400\n}\n", 4, "не помещается в f64"),
        (
            "ir 1\n\nfunc f() {\n  x: i64 = const 999999999999999999999999999999999999999999\n}\n",
            4,
            "слишком велико",
        ),
        ("ir 1\n\nfunc f() {\n  x: char = const 'ab'\n}\n", 4, "ровно один символ"),
        ("ir 1\n\nfunc f() {\n  x: char = const '\\u{d800}'\n}\n", 4, "не символ Unicode"),
        ("ir 1\n\nfunc f() {\n  x: u8 = const 1abc\n}\n", 4, "слито со словом"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy `a\n}\n", 4, "не закрыто"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy ``\n}\n", 4, "пустое имя"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy @\n}\n", 4, "неожиданный знак «@»"),
        ("ir 1\n\nfunc a.`b.c`() { }\n", 3, "часть имени функции не может содержать точку"),
        ("ir 1\n\nfunc f() {\n  x: u8 = copy a\n", 5, "ожидалось: «}»; стоит конец текста"),
        // шаг 4
        ("ir 1\n\nfunc f[]() { }\n", 3, "пустые скобки параметров обобщения"),
        ("ir 1\n\nstruct P[] { }\n", 3, "пустые скобки параметров обобщения"),
        (
            "ir 1\n\nfunc f() {\n  call g[]()\n}\n",
            4,
            "пустые скобки аргументов обобщения",
        ),
        (
            "ir 1\n\nfunc f[T](x: T[i64]) { }\n",
            3,
            "у параметра типа T нет аргументов обобщения",
        ),
        (
            "ir 1\n\nfunc f[T, U: T]() { }\n",
            3,
            "T — параметр типа, а здесь нужен интерфейс",
        ),
        (
            "ir 1\n\nimpl[T] T for P { }\n",
            3,
            "перед «for» стоит интерфейс — имя",
        ),
        (
            "ir 1\n\nimpl (i64, i64) for P { }\n",
            3,
            "перед «for» стоит интерфейс — имя",
        ),
        ("ir 1\n\nimpl P {\n  func m()\n}\n", 5, "ожидалось: «{»"),
        ("ir 1\n\nimpl P {\n  func a.b() { }\n}\n", 4, "ожидалось: «(»"),
        ("ir 1\n\ninterface I {\n  x\n}\n", 4, "ожидалось: «}»"),
        ("ir 1\n\nstruct std { }\n", 3, "ожидалось: «.»"),
        ("ir 1\n\nfunc f[Self]() { }\n", 3, "«Self» — слово текстовой формы"),
        ("ir 1\n\nfunc f(r: R[uses fs]) { }\n", 3, "ожидалось: «(»"),
        (
            "ir 1\n\nfunc f() {\n  call (i64 as std.Eq)(copy x)\n}\n",
            4,
            "ожидалось: «.»",
        ),
        (
            "ir 1\n\nfunc f() uses ((i64 as std.Eq)) { }\n",
            3,
            "ожидалось: «.»",
        ),
        ("ir 1\n\nfunc f[T: Eq or Ord]() { }\n", 3, "ожидалось: «]»"),
        ("ir 1\n\nfunc f[T: Eq uses crash]() { }\n", 3, "ожидалось: «(»"),
        ("ir 1\n\nfunc f[T uses (crash)]() { }\n", 3, "ожидалось: «]»"),
        (
            "ir 1\n\nfunc f[T: Eq uses (crash) uses (fs)]() { }\n",
            3,
            "ожидалось: «]»",
        ),
        ("ir 1\n\ninterface I: Eq uses { }\n", 3, "ожидалось: «(»"),
        (
            "ir 1 ; заголовок\n; комментарий\n\nfunc f() {\n  ; ещё комментарий\n\n  return copy\n}\n",
            8,
            "ожидалось: имя",
        ),
    ];
    for (text, line, fragment) in cases {
        match parse(text) {
            Ok(_) => panic!("текст принят, а должен быть отвергнут:\n{}", text),
            Err(e) => {
                assert_eq!(
                    e.line, *line,
                    "строка ошибки «{}» в тексте:\n{}",
                    e.message, text
                );
                assert!(
                    e.message.contains(fragment),
                    "сообщение «{}» не содержит «{}»",
                    e.message,
                    fragment
                );
            }
        }
    }
}

// ───────── случайные модули ─────────

/// Генератор splitmix64 с постоянным зерном: прогон повторяется в точности.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// Имена: обычные, похожие на слова формы, сами слова формы и скаляры, непригодные для
/// записи без кавычек.
const NAMES: &[&str] = &[
    "x",
    "y",
    "t0",
    "_",
    "a1",
    "имя",
    "Значение",
    "名前",
    "x_y",
    "self",
    "Str",
    "len",
    "é",
    "add",
    "neg",
    "ge",
    "Copy",
    "Held",
    "array2",
    "u128",
    "isize",
    "ir",
    "struct",
    "enum",
    "copy",
    "func",
    "test",
    "uses",
    "mut",
    "take",
    "local",
    "drop",
    "swap",
    "call",
    "if",
    "else",
    "switch",
    "case",
    "loop",
    "break",
    "continue",
    "return",
    "crash",
    "move",
    "borrow",
    "const",
    "make",
    "tuple",
    "array",
    "conv",
    "held",
    "true",
    "false",
    "Array",
    "interface",
    "impl",
    "for",
    "as",
    "Self",
    "without",
    "std",
    "and",
    "i8",
    "i16",
    "i32",
    "i64",
    "u8",
    "u16",
    "u32",
    "u64",
    "f32",
    "f64",
    "bool",
    "char",
    "1x",
    "0",
    "два слова",
    "a-b",
    "a.b",
    ".",
    ";",
    "{",
    "}",
    "\"",
    "'",
    "()",
    "->",
    "[held:]",
    " ",
    "🙂",
    "x y z",
    "\u{a0}",
    "\u{2028}",
    "e\u{301}",
];

fn any_char(r: &mut Rng) -> char {
    const SPECIAL: &[char] = &[
        '\n',
        '\t',
        '\r',
        '\0',
        '\\',
        '\'',
        '"',
        '`',
        ';',
        '.',
        '\u{7}',
        '\u{1b}',
        '\u{7f}',
        '\u{85}',
        '\u{a0}',
        '\u{2028}',
        '\u{feff}',
        '🙂',
        'я',
        '\u{10ffff}',
    ];
    match r.below(3) {
        0 => *r.pick(SPECIAL),
        1 => (b' ' + r.below(95) as u8) as char,
        _ => loop {
            if let Some(c) = char::from_u32((r.next() % 0x11_0000) as u32) {
                return c;
            }
        },
    }
}

fn ident(r: &mut Rng) -> String {
    if !r.one_in(4) {
        return r.pick(NAMES).to_string();
    }
    loop {
        let len = 1 + r.below(5);
        let s: String = (0..len).map(|_| any_char(r)).collect();
        if !s.contains('`') && !s.chars().any(char::is_control) {
            return s;
        }
    }
}

/// Часть составного имени функции: без точки.
fn segment(r: &mut Rng) -> String {
    loop {
        let s = ident(r);
        if !s.contains('.') {
            return s;
        }
    }
}

fn func_name(r: &mut Rng) -> String {
    let n = 1 + r.below(3);
    (0..n).map(|_| segment(r)).collect::<Vec<_>>().join(".")
}

fn string(r: &mut Rng) -> String {
    let n = r.below(8);
    (0..n).map(|_| any_char(r)).collect()
}

fn int(r: &mut Rng) -> i128 {
    const EDGES: &[i128] = &[
        0,
        1,
        -1,
        255,
        -128,
        i128::MIN,
        i128::MAX,
        i64::MIN as i128,
        i64::MAX as i128,
        u64::MAX as i128,
    ];
    match r.below(5) {
        0 => *r.pick(EDGES),
        1 => r.next() as i128,
        2 => -(r.next() as i128),
        3 => (((r.next() as u128) << 64) | r.next() as u128) as i128,
        _ => r.below(100) as i128 - 50,
    }
}

/// Биты конечного f64.
fn float(r: &mut Rng) -> u64 {
    const EDGES: &[f64] = &[
        0.0,
        -0.0,
        1.0,
        -1.5,
        0.1,
        1e16,
        1e-7,
        1e300,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::EPSILON,
    ];
    match r.below(4) {
        0 => r.pick(EDGES).to_bits(),
        // субнормальные, обоих знаков
        1 => (r.below(1 << 20) as u64) | if r.one_in(2) { 1 << 63 } else { 0 },
        _ => loop {
            let bits = r.next();
            if f64::from_bits(bits).is_finite() {
                return bits;
            }
        },
    }
}

fn constant(r: &mut Rng) -> Const {
    match r.below(5) {
        0 => Const::Int(int(r)),
        1 => Const::Float(float(r)),
        2 => Const::Bool(r.one_in(2)),
        3 => Const::Char(any_char(r)),
        _ => Const::Unit,
    }
}

/// Шаг 4: имена, видимые в этом месте, — параметры типов и переменные требований. Текст читает
/// имя по области видимости, поэтому генератор пишет `Type::Param` и `Req::Var` только с этими
/// именами, а именованные типы, интерфейсы и службы — только с другими.
#[derive(Clone, Default)]
struct Scope {
    types: Vec<String>,
    reqs: Vec<String>,
}

/// Имя, которого нет среди `taken`.
fn ident_not_in(r: &mut Rng, taken: &[String]) -> String {
    loop {
        let s = ident(r);
        if !taken.contains(&s) {
            return s;
        }
    }
}

/// Имя записи, перечисления или интерфейса: своё или прелюдии `std.…`. Имя прелюдии параметром
/// не читается, своё — не из параметров типов.
fn type_ident(r: &mut Rng, sc: &Scope) -> String {
    if r.one_in(4) {
        format!("std.{}", ident(r))
    } else {
        ident_not_in(r, &sc.types)
    }
}

fn ty(r: &mut Rng, sc: &Scope, depth: u32) -> Type {
    let k = if depth == 0 { r.below(5) } else { r.below(8) };
    match k {
        0 => Type::Scalar(*r.pick(&SCALARS)),
        1 => Type::Unit,
        2 => {
            let name = type_ident(r, sc);
            Type::Named(name, gen_args(r, sc, depth))
        }
        // шаг 4: видимый параметр типа и `Self`
        3 if !sc.types.is_empty() => Type::Param(r.pick(&sc.types).clone()),
        3 | 4 => Type::SelfType,
        5 => {
            let n = 2 + r.below(3);
            Type::Tuple((0..n).map(|_| ty(r, sc, depth - 1)).collect())
        }
        6 => {
            let elem = ty(r, sc, depth - 1);
            let len = if r.one_in(4) {
                u64::MAX
            } else {
                r.below(10) as u64
            };
            Type::Array(Box::new(elem), len)
        }
        // опыт шага 3: ссылки, иногда с источником `ref(a)`
        _ => Type::Ref {
            mutable: r.one_in(2),
            source: if r.one_in(3) { Some(ident(r)) } else { None },
            target: Box::new(ty(r, sc, depth - 1)),
        },
    }
}

/// Шаг 4: аргументы обобщения — типы и наборы требований; на глубине 0 их нет.
fn gen_args(r: &mut Rng, sc: &Scope, depth: u32) -> Vec<GenArg> {
    if depth == 0 || !r.one_in(3) {
        return Vec::new();
    }
    let n = 1 + r.below(2);
    (0..n)
        .map(|_| {
            if r.one_in(4) {
                GenArg::Reqs(reqs(r, sc, depth - 1))
            } else {
                GenArg::Type(ty(r, sc, depth - 1))
            }
        })
        .collect()
}

fn iface_ref(r: &mut Rng, sc: &Scope, depth: u32) -> IfaceRef {
    let name = type_ident(r, sc);
    IfaceRef {
        name,
        args: gen_args(r, sc, depth),
    }
}

/// Шаг 4: ограничения параметра или требуемые интерфейсы — с границей требований и без неё.
fn bounds(r: &mut Rng, sc: &Scope, depth: u32) -> Vec<Bound> {
    let n = r.below(3);
    (0..n)
        .map(|_| {
            let iface = iface_ref(r, sc, depth);
            let uses = r.one_in(3).then(|| reqs(r, sc, depth));
            Bound { iface, uses }
        })
        .collect()
}

/// Шаг 4: требования или запреты.
fn reqs(r: &mut Rng, sc: &Scope, depth: u32) -> Vec<Req> {
    let n = r.below(4);
    (0..n).map(|_| req(r, sc, depth)).collect()
}

fn req(r: &mut Rng, sc: &Scope, depth: u32) -> Req {
    match r.below(5) {
        0 => Req::Crash,
        1 if !sc.reqs.is_empty() => Req::Var(r.pick(&sc.reqs).clone()),
        2 if depth > 0 => Req::Method {
            ty: ty(r, sc, depth - 1),
            iface: iface_ref(r, sc, depth - 1),
            method: ident(r),
        },
        _ => Req::Name(ident_not_in(r, &sc.reqs)),
    }
}

/// Шаг 4: параметры обобщения. Их имена видны во всём списке сразу, как при чтении, и дальше —
/// до конца объявления: генератор добавляет их в `sc`.
fn generics(r: &mut Rng, sc: &mut Scope) -> Vec<Generic> {
    if !r.one_in(3) {
        return Vec::new();
    }
    let n = 1 + r.below(3);
    let items: Vec<(bool, String)> = (0..n).map(|_| (r.one_in(3), ident(r))).collect();
    for (is_reqs, name) in &items {
        if *is_reqs {
            sc.reqs.push(name.clone());
        } else {
            sc.types.push(name.clone());
        }
    }
    items
        .into_iter()
        .map(|(is_reqs, name)| {
            if is_reqs {
                let without = if r.one_in(2) {
                    Vec::new()
                } else {
                    reqs(r, sc, 1)
                };
                Generic::Reqs { name, without }
            } else {
                let bounds = bounds(r, sc, 1);
                Generic::Type { name, bounds }
            }
        })
        .collect()
}

/// Шаг 4: кого вызывают — функцию, собственный метод типа или метод интерфейса.
fn callee(r: &mut Rng, sc: &Scope) -> Callee {
    match r.below(5) {
        0 => Callee::Inherent {
            ty: ty(r, sc, 1),
            method: ident(r),
            args: gen_args(r, sc, 1),
        },
        1 => Callee::Iface {
            ty: ty(r, sc, 1),
            iface: iface_ref(r, sc, 1),
            method: ident(r),
            args: gen_args(r, sc, 1),
        },
        _ => {
            let name = func_name(r);
            Callee::Func {
                name,
                args: gen_args(r, sc, 1),
            }
        }
    }
}

fn place(r: &mut Rng) -> Place {
    let base = ident(r);
    let n = r.below(4);
    let path = (0..n)
        .map(|_| match r.below(4) {
            0 => Seg::Field(ident(r)),
            1 => Seg::Pos(if r.one_in(4) {
                u32::MAX
            } else {
                r.below(5) as u32
            }),
            2 => Seg::Elem(Index::Var(ident(r))),
            _ => Seg::Elem(Index::Lit(if r.one_in(4) {
                u64::MAX
            } else {
                r.below(10) as u64
            })),
        })
        .collect();
    // опыт шага 3: место через ссылку
    let deref = r.one_in(4);
    Place { base, deref, path }
}

fn operand(r: &mut Rng) -> Operand {
    match r.below(5) {
        0 => Operand::Copy(place(r)),
        1 => Operand::Move(place(r)),
        2 => Operand::Borrow(place(r)),
        3 => Operand::BorrowMut(place(r)),
        _ => Operand::Const(constant(r)),
    }
}

fn operands(r: &mut Rng, n: usize) -> Vec<Operand> {
    (0..n).map(|_| operand(r)).collect()
}

fn args(r: &mut Rng) -> Vec<Arg> {
    let n = r.below(4);
    (0..n)
        .map(|_| {
            let name = if r.one_in(3) { None } else { Some(ident(r)) };
            Arg {
                name,
                value: operand(r),
            }
        })
        .collect()
}

fn rhs(r: &mut Rng, sc: &Scope) -> Rhs {
    match r.below(7) {
        0 => Rhs::Use(operand(r)),
        1 => {
            let op = *r.pick(&OPS);
            let ty = *r.pick(&SCALARS);
            let args = operands(r, op.arity());
            Rhs::Op { op, ty, args }
        }
        2 => {
            let from = *r.pick(&SCALARS);
            let to = *r.pick(&SCALARS);
            Rhs::Conv {
                from,
                to,
                arg: operand(r),
            }
        }
        3 => {
            let callee = callee(r, sc);
            let n = r.below(3);
            Rhs::Call {
                callee,
                args: operands(r, n),
                awaited: r.one_in(3),
            }
        }
        4 => {
            let ty = type_ident(r, sc);
            let targs = gen_args(r, sc, 1);
            if r.one_in(2) {
                Rhs::Make {
                    ty,
                    targs,
                    variant: None,
                    args: Some(args(r)),
                }
            } else {
                let variant = Some(ident(r));
                let args = if r.one_in(2) { None } else { Some(args(r)) };
                Rhs::Make {
                    ty,
                    targs,
                    variant,
                    args,
                }
            }
        }
        5 => {
            let n = 2 + r.below(3);
            Rhs::Tuple(operands(r, n))
        }
        _ => {
            let n = r.below(4);
            Rhs::Array(operands(r, n))
        }
    }
}

fn state(r: &mut Rng) -> State {
    let n = r.below(4);
    let held = (0..n).map(|_| place(r)).collect();
    // опыт шага 3: живые заёмы
    let k = r.below(3);
    let loans = (0..k)
        .map(|_| Loan {
            name: ident(r),
            place: place(r),
            mutable: r.one_in(2),
        })
        .collect();
    State { held, loans }
}

fn maybe_state(r: &mut Rng) -> Option<State> {
    if r.one_in(2) {
        None
    } else {
        Some(state(r))
    }
}

fn case_label(r: &mut Rng) -> CaseLabel {
    match r.below(4) {
        0 => CaseLabel::Variant(ident(r)),
        1 => CaseLabel::Value(Const::Int(int(r))),
        2 => CaseLabel::Value(Const::Char(any_char(r))),
        _ => CaseLabel::Value(Const::Bool(r.one_in(2))),
    }
}

fn block(r: &mut Rng, sc: &Scope, depth: u32) -> Block {
    let n = r.below(5);
    Block {
        stmts: (0..n).map(|_| stmt(r, sc, depth)).collect(),
    }
}

fn stmt(r: &mut Rng, sc: &Scope, depth: u32) -> Stmt {
    let k = if depth == 0 { r.below(9) } else { r.below(12) };
    match k {
        0 => {
            let name = ident(r);
            Stmt::Local {
                name,
                ty: ty(r, sc, 2),
            }
        }
        1 => {
            let name = ident(r);
            let ty = ty(r, sc, 2);
            Stmt::Define {
                name,
                ty,
                value: rhs(r, sc),
            }
        }
        2 => {
            let place = place(r);
            Stmt::Assign {
                place,
                value: rhs(r, sc),
            }
        }
        3 => match r.below(3) {
            0 => Stmt::Drop(place(r)),
            1 => Stmt::Swap(place(r), place(r)),
            // опыт шага 3
            _ => Stmt::End(ident(r)),
        },
        4 => {
            let callee = callee(r, sc);
            let n = r.below(3);
            Stmt::Call {
                callee,
                args: operands(r, n),
                awaited: r.one_in(3),
            }
        }
        5 => Stmt::Break(ident(r)),
        6 => Stmt::Continue(ident(r)),
        7 => Stmt::Return(if r.one_in(2) { None } else { Some(operand(r)) }),
        8 => Stmt::Crash(string(r)),
        9 => {
            let cond = place(r);
            let then = block(r, sc, depth - 1);
            let otherwise = block(r, sc, depth - 1);
            Stmt::If {
                cond,
                then,
                otherwise,
                after: maybe_state(r),
            }
        }
        10 => {
            let on = place(r);
            let n = r.below(4);
            let cases = (0..n)
                .map(|_| {
                    let label = case_label(r);
                    Case {
                        label,
                        body: block(r, sc, depth - 1),
                    }
                })
                .collect();
            let otherwise = if r.one_in(2) {
                None
            } else {
                Some(block(r, sc, depth - 1))
            };
            Stmt::Switch {
                on,
                cases,
                otherwise,
                after: maybe_state(r),
            }
        }
        _ => {
            let label = ident(r);
            let head = state(r);
            let body = block(r, sc, depth - 1);
            Stmt::Loop {
                label,
                head,
                body,
                after: maybe_state(r),
            }
        }
    }
}

fn fields(r: &mut Rng, sc: &Scope, min: usize) -> Vec<Field> {
    let n = min + r.below(4);
    (0..n)
        .map(|_| {
            let name = ident(r);
            Field {
                name,
                ty: ty(r, sc, 2),
            }
        })
        .collect()
}

/// Функция модуля или, шаг 4, метод интерфейса или реализации: у метода одно имя. Параметры
/// обобщения функции видны вместе с параметрами объявления, в котором она стоит.
fn func(r: &mut Rng, outer: &Scope, method: bool) -> Func {
    let mut sc = outer.clone();
    let name = if method { ident(r) } else { func_name(r) };
    let generics = generics(r, &mut sc);
    let n = r.below(4);
    let params = (0..n)
        .map(|_| {
            let name = ident(r);
            let ty = ty(r, &sc, 2);
            Param {
                name,
                ty,
                mode: *r.pick(&[Mode::Read, Mode::Mut, Mode::Take]),
            }
        })
        .collect();
    let result = if r.one_in(3) {
        Type::Unit
    } else {
        ty(r, &sc, 2)
    };
    let uses = reqs(r, &sc, 2);
    let without = if r.one_in(3) {
        reqs(r, &sc, 2)
    } else {
        Vec::new()
    };
    Func {
        name,
        generics,
        params,
        result,
        uses,
        without,
        body: block(r, &sc, 3),
    }
}

fn decl(r: &mut Rng) -> Decl {
    let mut sc = Scope::default();
    match r.below(6) {
        0 => {
            let name = type_ident(r, &sc);
            let generics = generics(r, &mut sc);
            Decl::Struct(StructDecl {
                name,
                generics,
                fields: fields(r, &sc, 0),
            })
        }
        1 => {
            let name = type_ident(r, &sc);
            let generics = generics(r, &mut sc);
            let n = r.below(4);
            let variants = (0..n)
                .map(|_| {
                    let name = ident(r);
                    let payload = match r.below(3) {
                        0 => Payload::None,
                        1 => Payload::One(ty(r, &sc, 2)),
                        _ => Payload::Fields(fields(r, &sc, 1)),
                    };
                    Variant { name, payload }
                })
                .collect();
            Decl::Enum(EnumDecl {
                name,
                generics,
                variants,
            })
        }
        2 => Decl::Func(func(r, &sc, false)),
        3 => {
            let name = string(r);
            Decl::Test(Test {
                name,
                body: block(r, &sc, 3),
            })
        }
        // шаг 4: интерфейс — у метода без реализации по умолчанию тела нет
        4 => {
            let name = type_ident(r, &sc);
            let generics = generics(r, &mut sc);
            let supers = bounds(r, &sc, 2);
            let n = r.below(3);
            let methods = (0..n)
                .map(|_| {
                    let default = r.one_in(2);
                    let mut func = func(r, &sc, true);
                    if !default {
                        func.body = Block::default();
                    }
                    IfaceMethod { func, default }
                })
                .collect();
            Decl::Interface(InterfaceDecl {
                name,
                generics,
                supers,
                methods,
            })
        }
        // шаг 4: реализация интерфейса или собственные методы
        _ => {
            let generics = generics(r, &mut sc);
            let iface = if r.one_in(3) {
                None
            } else {
                Some(iface_ref(r, &sc, 2))
            };
            let for_type = ty(r, &sc, 2);
            let n = r.below(3);
            let methods = (0..n).map(|_| func(r, &sc, true)).collect();
            Decl::Impl(ImplDecl {
                generics,
                iface,
                for_type,
                methods,
            })
        }
    }
}

fn module(r: &mut Rng) -> Module {
    let n = r.below(6);
    Module {
        version: VERSION,
        decls: (0..n).map(|_| decl(r)).collect(),
    }
}

#[test]
fn random_modules_survive_round_trip() {
    let mut r = Rng(0x4E55_4C49_5849_5231);
    for i in 0..2000 {
        let m = module(&mut r);
        let text = print(&m);
        let back = match parse(&text) {
            Ok(back) => back,
            Err(e) => panic!("модуль {}: строка {}: {}\n{}", i, e.line, e.message, text),
        };
        assert_eq!(
            back, m,
            "модуль {} прочитан не так, как записан:\n{}",
            i, text
        );
        assert_eq!(print(&back), text, "модуль {}: вторая запись отличается", i);

        // Одна порча: чтение не падает, а если текст всё же принят, прочитанное снова
        // переживает запись и чтение.
        let bad = spoil(&mut r, &text);
        if let Ok(other) = parse(&bad) {
            assert_eq!(
                parse(&print(&other)),
                Ok(other),
                "модуль {}: принятый испорченный текст не переживает запись:\n{}",
                i,
                bad
            );
        }
    }
}

/// Удаляет, повторяет или заменяет один символ текста.
fn spoil(r: &mut Rng, text: &str) -> String {
    const SIGNS: &[char] = &[
        '{', '}', '(', ')', '[', ']', ',', ':', '=', '.', '`', '"', '\'', ';', '\n', ' ', '-', '0',
        'a', '\\',
    ];
    let mut chars: Vec<char> = text.chars().collect();
    let at = r.below(chars.len());
    match r.below(3) {
        0 => {
            chars.remove(at);
        }
        1 => chars.insert(at, chars[at]),
        _ => chars[at] = *r.pick(SIGNS),
    }
    chars.into_iter().collect()
}
