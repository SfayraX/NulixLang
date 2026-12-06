//! Опыт шага 3, часть 4 (`spec/ir-borrows.md`, раздел 5 и решение 6). Восемь функций опыта
//! записаны вручную в IR (`tests/ir/borrows.ir`), а их эквиваленты на Rust — здесь, в модуле
//! `rust`. Проверщик принимает функции за один проход, интерпретатор даёт те же результаты, что
//! Rust, а отмена в `await` уничтожает то же и в том же порядке. Эквиваленты здесь собирает тот
//! же rustc, что и тесты: это и есть «rustc принимает» из таблицы плана. Функцию 4 и эквиваленты
//! порч rustc отвергает с кодами из плана — файлы в `tests/rust`, по одному на случай.

use nulixc::interp::{self, Limits, Stop, Value};
use nulixc::ir::{Module, Scalar};
use nulixc::ir_text::parse;
use nulixc::verify::verify;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const BORROWS: &str = include_str!("ir/borrows.ir");

fn module() -> Module {
    parse(BORROWS).expect("borrows.ir читается")
}

fn int(n: i64) -> Value {
    Value::Int(Scalar::I64, i128::from(n))
}

fn pair(a: i64, b: i64) -> Value {
    Value::Struct("Pair".to_string(), vec![Some(int(a)), Some(int(b))])
}

fn cell(v: i64) -> Value {
    Value::Struct("Cell".to_string(), vec![Some(int(v))])
}

fn arr(xs: [i64; 4]) -> Value {
    Value::Array(xs.iter().map(|x| Some(int(*x))).collect())
}

fn run(m: &Module, func: &str, args: Vec<Value>) -> i64 {
    match interp::call(m, func, args, Limits::default()) {
        Ok(Value::Int(Scalar::I64, n)) => i64::try_from(n).expect("значение i64"),
        other => panic!("{}: {:?}", func, other),
    }
}

/// Эквиваленты функций опыта на Rust. Параметр для чтения в Nulix — ссылка `&T`, параметр
/// `mut` — `&mut T`, забранный — значение; `end` в Rust нет: заём кончается последним
/// использованием ссылки.
mod rust {
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    pub struct Pair {
        pub a: i64,
        pub b: i64,
    }

    pub struct Cell {
        pub v: i64,
    }

    fn add2(x: &i64, y: &i64) -> i64 {
        x + y
    }

    fn consume(p: Pair) -> i64 {
        p.a - p.b
    }

    // 1
    pub fn sum_pair(p: Pair) -> i64 {
        let r = &p.a;
        let t0 = *r;
        let t1 = add2(&p.b, r);
        let t2 = p.a;
        let t4 = t0 + t1 + t2;
        let t5 = consume(p);
        t4 + t5
    }

    // 2
    pub fn bump(mut p: Pair, k: i64) -> i64 {
        let m = &mut p.a;
        *m += k;
        *m *= 2;
        p.a + p.b
    }

    // 3
    pub fn choose(mut p: Pair, c: bool) -> i64 {
        let m = &mut p.a;
        let out;
        if c {
            *m += 1;
            out = p.a;
        } else {
            p.a = 0;
            out = p.b;
        }
        out + p.a
    }

    // 4: как в IR rustc её отвергает (tests/rust/pick.rs); здесь — обход, который он принимает,
    // с тем же смыслом
    pub fn pick(a: &mut [i64; 4], i: usize) -> &mut i64 {
        if a[i] > 0 {
            return &mut a[i];
        }
        a[0] = 1;
        &mut a[0]
    }

    pub fn use_pick(mut a: [i64; 4], i: usize) -> i64 {
        let m = pick(&mut a, i);
        *m += 100;
        a[0] * 1000 + a[i]
    }

    // 5
    pub fn walk(a: &[i64; 4]) -> i64 {
        // заём параметра для чтения через весь цикл; в Rust параметр уже ссылка
        let r = a;
        let mut i = 0;
        let mut s = 0;
        while i < 4 {
            s += r[i];
            i += 1;
        }
        s
    }

    pub fn walk_mut(mut a: [i64; 4]) -> i64 {
        let mut i = 0;
        while i < 4 {
            let m = &mut a[i];
            *m = *m * *m;
            i += 1;
        }
        a[1] * 100 + a[3]
    }

    // 6
    fn peek(x: &i64) -> i64 {
        x * 10
    }

    pub fn reborrow(mut c: Cell) -> i64 {
        let m = &mut c;
        let r = &m.v;
        let t0 = peek(r);
        m.v = t0 + 1;
        c.v
    }

    // 7: запись с журналом уничтожения — чтобы сверить отмену
    thread_local!(static DROPPED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });

    pub struct Logged {
        pub a: i64,
        pub b: i64,
        pub name: &'static str,
    }

    impl Drop for Logged {
        fn drop(&mut self) {
            DROPPED.with(|d| d.borrow_mut().push(self.name));
        }
    }

    /// Приостановка: первый опрос — `Pending`, второй — готово.
    struct Yield(bool);

    impl Future for Yield {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                Poll::Ready(())
            } else {
                self.0 = true;
                Poll::Pending
            }
        }
    }

    async fn tick() {
        Yield(false).await
    }

    pub async fn await_read(p: Logged) -> i64 {
        let q = Logged {
            a: 10,
            b: 20,
            name: "q",
        };
        let r = &p.a;
        tick().await;
        let t0 = *r;
        t0 + q.b
    }

    /// Опрашивает до конца.
    pub fn finish<F: Future>(f: F) -> F::Output {
        let mut f = Box::pin(f);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    /// Опрашивает один раз — до приостановки — и отменяет: будущее уничтожается. Итог — что
    /// уничтожено, по порядку.
    pub fn cancel<F: Future>(f: F) -> Vec<&'static str> {
        DROPPED.with(|d| d.borrow_mut().clear());
        {
            let mut f = Box::pin(f);
            let mut cx = Context::from_waker(Waker::noop());
            assert!(f.as_mut().poll(&mut cx).is_pending());
        }
        DROPPED.with(|d| d.borrow().clone())
    }

    // 8
    pub fn first(a: &[i64; 4]) -> &i64 {
        &a[0]
    }

    pub fn use_first(mut a: [i64; 4]) -> i64 {
        let x = first(&a);
        let v = *x;
        let t0 = a[3];
        let w = *x;
        a[1] = v + t0;
        a[1] + w
    }
}

/// Критерий 6.1: все функции опыта проходят проверщик за один проход.
#[test]
fn the_experiment_functions_pass_the_verifier() {
    assert_eq!(verify(&module()), Ok(()));
}

/// Критерий 6.3: результаты интерпретатора совпадают с Rust.
#[test]
fn the_interpreter_agrees_with_rust() {
    let m = module();
    let pairs = [(3, 4), (-5, 7), (0, 0), (100, -1)];
    for (a, b) in pairs {
        let p = || rust::Pair { a, b };
        assert_eq!(
            run(&m, "sum_pair", vec![pair(a, b)]),
            rust::sum_pair(p()),
            "sum_pair {} {}",
            a,
            b
        );
        for k in [5, 0, -7] {
            assert_eq!(
                run(&m, "bump", vec![pair(a, b), int(k)]),
                rust::bump(p(), k),
                "bump {} {} {}",
                a,
                b,
                k
            );
        }
        for c in [true, false] {
            assert_eq!(
                run(&m, "choose", vec![pair(a, b), Value::Bool(c)]),
                rust::choose(p(), c),
                "choose {} {} {}",
                a,
                b,
                c
            );
        }
        assert_eq!(
            rust::finish(rust::await_read(rust::Logged { a, b, name: "p" })),
            run(&m, "await_read", vec![pair(a, b)]),
            "await_read {} {}",
            a,
            b
        );
    }
    let arrays = [
        [5, 6, 7, 8],
        [5, 6, -7, 8],
        [0, 0, 0, 0],
        [1, 2, 3, 4],
        [-3, 0, 5, -2],
    ];
    for xs in arrays {
        for i in 0..4 {
            assert_eq!(
                run(&m, "use_pick", vec![arr(xs), int(i as i64)]),
                rust::use_pick(xs, i),
                "use_pick {:?} {}",
                xs,
                i
            );
        }
        assert_eq!(
            run(&m, "walk", vec![arr(xs)]),
            rust::walk(&xs),
            "walk {:?}",
            xs
        );
        assert_eq!(
            run(&m, "walk_mut", vec![arr(xs)]),
            rust::walk_mut(xs),
            "walk_mut {:?}",
            xs
        );
        assert_eq!(
            run(&m, "use_first", vec![arr(xs)]),
            rust::use_first(xs),
            "use_first {:?}",
            xs
        );
    }
    for v in [4, -1, 0, 1000] {
        assert_eq!(
            run(&m, "reborrow", vec![cell(v)]),
            rust::reborrow(rust::Cell { v }),
            "reborrow {}",
            v
        );
    }
}

/// Решения 5 и 6: отмена в `await` функции 7 уничтожает то же и в том же порядке, что Rust,
/// когда отменяет приостановленное будущее. В перечне интерпретатора ещё и концы заёмов — у
/// ссылок Rust уничтожать нечего.
#[test]
fn cancelling_await_read_destroys_what_rust_destroys() {
    let m = module();
    let log =
        match interp::call_cancelled_at(&m, "await_read", vec![pair(1, 2)], 1, Limits::default()) {
            Err(Stop::Cancelled(log)) => log,
            other => panic!("ожидалась отмена: {:?}", other),
        };
    assert_eq!(
        log,
        [
            "await_read: end r",
            "await_read: drop q",
            "await_read: drop p"
        ]
    );
    let dropped: Vec<&str> = log
        .iter()
        .filter_map(|e| e.strip_prefix("await_read: drop "))
        .collect();
    let rust = rust::cancel(rust::await_read(rust::Logged {
        a: 1,
        b: 2,
        name: "p",
    }));
    assert_eq!(dropped, rust);
}

/// rustc того же набора инструментов, что собирает тесты: рядом с cargo, который их запустил.
fn rustc() -> PathBuf {
    if let Some(cargo) = std::env::var_os("CARGO") {
        let r =
            PathBuf::from(cargo).with_file_name(format!("rustc{}", std::env::consts::EXE_SUFFIX));
        if r.exists() {
            return r;
        }
    }
    PathBuf::from("rustc")
}

/// Решение 6 и критерий 6.3: функцию 4 в том виде, как она записана в IR, и эквиваленты порч
/// rustc отвергает, и ровно с кодами из строки `// rustc:` файла. Эквиваленты есть не у всех
/// порч раздела 5: записанных состояний, `end` и незакрытого к `return` займа в Rust нет.
#[test]
fn rustc_rejects_pick_and_the_spoils() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/rust");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("tests/rust читается")
        .map(|e| e.expect("файл").path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 13, "{:?}", files);
    let out = std::env::temp_dir().join(format!("nulix-borrows-{}", std::process::id()));
    std::fs::create_dir_all(&out).expect("временный каталог");
    for f in &files {
        let name = f.file_name().expect("имя").to_string_lossy().to_string();
        let text = std::fs::read_to_string(f).expect("файл читается");
        let want: BTreeSet<String> = text
            .lines()
            .find_map(|l| l.strip_prefix("// rustc: "))
            .unwrap_or_else(|| panic!("{}: нет строки // rustc:", name))
            .split(", ")
            .map(str::to_string)
            .collect();
        let res = Command::new(rustc())
            .args([
                "--edition",
                "2021",
                "--crate-type",
                "lib",
                "--emit=metadata",
                "-o",
            ])
            .arg(out.join(format!("{}.rmeta", name)))
            .arg(f)
            .output()
            .expect("rustc запускается");
        assert!(!res.status.success(), "{}: rustc принял", name);
        let stderr = String::from_utf8_lossy(&res.stderr);
        let got: BTreeSet<String> = stderr
            .lines()
            .filter_map(|l| l.strip_prefix("error["))
            .filter_map(|l| l.split(']').next())
            .map(str::to_string)
            .collect();
        assert_eq!(got, want, "{}:\n{}", name, stderr);
    }
    let _ = std::fs::remove_dir_all(&out);
}
