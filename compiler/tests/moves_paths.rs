//! Сверка двух путей проверки владения: проверки исходника (`check.rs`, `moves.rs`) и
//! проверщика IR после перевода (`verify.rs`), с интерпретатором как оракулом. Программы дают
//! генераторы `tools/moves/gen_moves.py` (генератор внешнего рецензента: общее подмножество Nulix
//! и Rust) и `tools/moves/gen_calls.py` (один вызов: копия простого значения и элементы массива с
//! разными числами — правила, где Nulix мягче Rust, решение 30). Тесту нужен каталог программ,
//! поэтому в общий `cargo test` он не входит; на GitHub его запускает отдельная проверка.
//! Запуск из корня репозитория:
//!
//!     python3 tools/moves/gen_moves.py 3000 6 --tests      (программы — в $MV_ROOT/nx, по умолчанию /tmp/nulix_moves)
//!     python3 tools/moves/gen_calls.py /tmp/nulix_calls 4000 3
//!     cd compiler && MV_DIR=/tmp/nulix_moves/nx cargo test --release --test moves_paths -- --ignored --nocapture
//!
//! Для каждой программы:
//! 1. Обычная проверка исходника. Её вердикт пишется в файл MV_OUT, если он задан: по строке
//!    `имя\tOK`, `имя\tERR\tстрока\tсообщение` или `имя\tPARSE\tстрока\tсообщение` — так его
//!    читает сверка с rustc `tools/moves/compare_moves.py`.
//! 2. Принятая программа переводится, и проверщик обязан принять перевод. Её тесты исполняются
//!    без аварий и без «неверного IR»; исчерпанный бюджет шагов — бесконечный цикл самой
//!    программы — допустим.
//! 3. Отвергнутая за владение проверяется ещё раз без остановки на нарушениях
//!    (`check::check_lenient`): первое нарушение обязано совпасть с ошибкой обычной проверки.
//!    Программа переводится, и проверщик обязан отвергнуть перевод. Исключение — правила
//!    представлений из `match` (12.62 и решение 29): в IR нет ссылок, представление там — путь
//!    к месту, которым функция владеет, и такой IR верен. Принятый перевод исполняется без
//!    «неверного IR».
//!
//! Программы, отвергнутые раньше владения (имена, типы, запись в неизменяемое), IR не имеют и
//! только считаются.

use nulixc::check::{check, check_lenient, CheckError};
use nulixc::interp::{self, Limits, Stop};
use nulixc::ir::Module;
use nulixc::lower::lower;
use nulixc::parser::parse_file;
use nulixc::verify::verify;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Сообщения правил представлений из `match`, которых в IR нет (12.62, решение 29).
const VIEW_RULES: [&str; 3] = [
    "представление из match",
    "представления частей",
    "(решение 29)",
];

/// Итог исполнения тестов модуля.
#[derive(Default)]
struct Runs {
    ok: usize,
    steps: usize,
    crash: Vec<String>,
    invalid: Vec<String>,
}

fn run(m: &Module) -> Runs {
    let mut runs = Runs::default();
    let limits = Limits {
        steps: 50_000,
        depth: 100,
    };
    match catch_unwind(AssertUnwindSafe(|| interp::run_tests(m, limits))) {
        Ok(Ok(results)) => {
            for r in results {
                match r.stop {
                    None => runs.ok += 1,
                    Some(Stop::OutOfSteps) => runs.steps += 1,
                    Some(Stop::Crash(msg)) => runs.crash.push(format!("{}: {}", r.name, msg)),
                    Some(Stop::InvalidIr(msg)) => runs.invalid.push(format!("{}: {}", r.name, msg)),
                    // предел поиска реализаций: в исходнике обобщений ещё нет
                    Some(Stop::Limit(msg)) => runs.invalid.push(format!("{}: {}", r.name, msg)),
                    // крючка отмены здесь нет: отмена — ошибка интерпретатора
                    Some(Stop::Cancelled(log)) => runs
                        .invalid
                        .push(format!("{}: отмена без крючка: {:?}", r.name, log)),
                }
            }
        }
        Ok(Err(stop)) => runs.invalid.push(format!("модуль: {:?}", stop)),
        Err(_) => runs.invalid.push("интерпретатор упал".to_string()),
    }
    runs
}

/// Перевод и проверщик: модуль, который принял проверщик, или почему его нет.
fn lower_and_verify(p: &nulixc::core::Program) -> Result<Module, String> {
    let m = match catch_unwind(AssertUnwindSafe(|| lower(p))) {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => return Err(format!("перевод: {}", e.message)),
        Err(_) => return Err("перевод упал".to_string()),
    };
    match catch_unwind(AssertUnwindSafe(|| verify(&m))) {
        Ok(Ok(())) => Ok(m),
        Ok(Err(e)) => Err(format!("проверщик: {}: {}", e.at, e.message)),
        Err(_) => Err("проверщик упал".to_string()),
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

#[derive(Default)]
struct Stats {
    programs: usize,
    accepted: usize,
    runs_ok: usize,
    runs_steps: usize,
    before_ownership: usize,
    rejected_both: usize,
    views: usize,
    no_ir: usize,
}

#[test]
#[ignore = "нужен каталог программ из tools/moves: MV_DIR=… cargo test --release --test moves_paths -- --ignored"]
fn ownership_checks_agree_through_translation() {
    let dir = std::env::var("MV_DIR").expect("MV_DIR — каталог программ .nx из tools/moves");
    let out_path = std::env::var("MV_OUT").ok();
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .expect("каталог MV_DIR не читается")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "nx"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "в {} нет программ .nx", dir);
    let texts: Vec<(String, String)> = paths
        .iter()
        .map(|p| {
            let name = p.file_stem().unwrap().to_string_lossy().to_string();
            (name, std::fs::read_to_string(p).unwrap())
        })
        .collect();
    let (verdicts, stats, failures) = nulixc::stack::run(move || {
        let mut verdicts = Vec::new();
        let mut stats = Stats::default();
        let mut failures: Vec<String> = Vec::new();
        for (name, text) in texts {
            stats.programs += 1;
            let file = match parse_file(&text) {
                Ok(f) => f,
                Err(e) => {
                    verdicts.push(format!(
                        "{}\tPARSE\t{}\t{}",
                        name,
                        e.line,
                        one_line(&e.message)
                    ));
                    failures.push(format!("{}: не разобрана: {}: {}", name, e.line, e.message));
                    continue;
                }
            };
            let strict = check(&file);
            let lenient = check_lenient(&file);
            match strict {
                Ok(program) => {
                    verdicts.push(format!("{}\tOK", name));
                    stats.accepted += 1;
                    if !matches!(&lenient, Ok((_, None))) {
                        failures.push(format!(
                            "{}: принята, а проверка без остановки нашла нарушение",
                            name
                        ));
                    }
                    match lower_and_verify(&program) {
                        Err(why) => failures.push(format!("{}: принятая программа: {}", name, why)),
                        Ok(m) => {
                            let runs = run(&m);
                            stats.runs_ok += runs.ok;
                            stats.runs_steps += runs.steps;
                            for c in runs.crash {
                                failures.push(format!("{}: авария в тесте {}", name, c));
                            }
                            for c in runs.invalid {
                                failures.push(format!("{}: неверный IR в тесте {}", name, c));
                            }
                        }
                    }
                }
                Err(error) => {
                    verdicts.push(format!(
                        "{}\tERR\t{}\t{}",
                        name,
                        error.line,
                        one_line(&error.message)
                    ));
                    rejected(&name, &error, lenient, &mut stats, &mut failures);
                }
            }
        }
        (verdicts, stats, failures)
    });
    if let Some(path) = out_path {
        std::fs::write(path, verdicts.join("\n") + "\n").unwrap();
    }
    let rejected = stats.programs - stats.accepted;
    println!(
        "программ {} | приняты {}: тестов прошло {}, упёрлось в бюджет шагов {} | отвергнуты {}: раньше владения {}, проверщик отверг перевод {}, представления из match {}, перевода нет {} | расхождений {}",
        stats.programs,
        stats.accepted,
        stats.runs_ok,
        stats.runs_steps,
        rejected,
        stats.before_ownership,
        stats.rejected_both,
        stats.views,
        stats.no_ir,
        failures.len()
    );
    for f in failures.iter().take(20) {
        println!("  {}", f);
    }
    assert!(failures.is_empty(), "расхождений {}", failures.len());
}

/// Программа, которую отвергла обычная проверка.
fn rejected(
    name: &str,
    error: &CheckError,
    lenient: Result<(nulixc::core::Program, Option<CheckError>), CheckError>,
    stats: &mut Stats,
    failures: &mut Vec<String>,
) {
    let program = match lenient {
        // ошибка не владения — та же и без остановки, IR нет; другая — в теле дальше, после
        // нарушения владения, и IR нет тоже
        Err(e) => {
            if e == *error {
                stats.before_ownership += 1;
            } else {
                stats.no_ir += 1;
            }
            return;
        }
        Ok((program, first)) => {
            if first.as_ref() != Some(error) {
                failures.push(format!(
                    "{}: первое нарушение без остановки {:?}, а обычная проверка — {:?}",
                    name, first, error
                ));
                return;
            }
            program
        }
    };
    match lower_and_verify(&program) {
        // перевод отвергнут или его нет: вердикты путей совпали
        Err(why) => {
            if why.starts_with("проверщик:") {
                stats.rejected_both += 1;
            } else if why.ends_with("упал") {
                failures.push(format!("{}: отвергнутая программа: {}", name, why));
            } else {
                stats.no_ir += 1;
            }
        }
        Ok(m) => {
            if !VIEW_RULES.iter().any(|r| error.message.contains(r)) {
                failures.push(format!(
                    "{}: проверка отвергла ({}: {}), а проверщик принял перевод",
                    name, error.line, error.message
                ));
                return;
            }
            stats.views += 1;
            for c in run(&m).invalid {
                failures.push(format!("{}: неверный IR в тесте {}", name, c));
            }
        }
    }
}
