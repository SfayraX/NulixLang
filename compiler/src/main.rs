//! Командная строка начального компилятора: лексемы и дерево разбора файла, а также запуск
//! программы и её тестов — от текста через проверку и перевод в IR до интерпретатора.

#![forbid(unsafe_code)]

use nulixc::dump;
use nulixc::interp::{self, Limits, Stop};
use nulixc::ir;
use nulixc::lexer::lex;
use nulixc::parser::parse_file;

fn main() {
    nulixc::stack::run(work);
}

const USAGE: &str = "использование: nulixc lex <файл>
               nulixc parse <файл>
               nulixc run <файл>
               nulixc test <файл>";

/// Коды выхода: 0 — всё прошло; 1 — ошибка в программе, авария или проваленный тест; 2 — не та
/// командная строка или файл не прочитан; 3 — внутренняя ошибка компилятора.
fn work() {
    let args: Vec<String> = std::env::args().collect();
    let commands = ["lex", "parse", "run", "test"];
    if args.len() != 3 || !commands.contains(&args[1].as_str()) {
        eprintln!("{}", USAGE);
        std::process::exit(2);
    }
    let path = &args[2];
    let source = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("не удалось прочитать {}: {}", path, error);
            std::process::exit(2);
        }
    };
    match args[1].as_str() {
        "lex" => lex_file(path, &source),
        "parse" => parse(path, &source),
        "run" => run(path, &source),
        _ => test(path, &source),
    }
}

fn lex_file(path: &str, source: &str) {
    match lex(source, true) {
        Ok(tokens) => {
            for token in tokens {
                println!("{}\t{}", token.line, token.dump().escape_debug());
            }
        }
        Err(error) => {
            eprintln!("{}:{}: {}", path, error.line, error.message);
            std::process::exit(1);
        }
    }
}

fn parse(path: &str, source: &str) {
    match parse_file(source) {
        Ok(file) => {
            // по одной записи на строку: заголовок, импорты, объявления и инструкции
            if let Some(header) = &file.header {
                println!("{}", dump::header(header));
            }
            for item in &file.imports {
                println!("{}", dump::import(item));
            }
            for item in &file.items {
                match item {
                    nulixc::ast::TopItem::Decl(d) => println!("{}", dump::decl(d)),
                    nulixc::ast::TopItem::Stmt(s) => println!("{}", dump::stmt(s)),
                }
            }
        }
        Err(error) => {
            eprintln!("{}:{}: {}", path, error.line, error.message);
            std::process::exit(1);
        }
    }
}

/// Текст программы — в проверенный IR: разбор, проверка исходника, перевод и проверщик IR.
fn compile(path: &str, source: &str) -> ir::Module {
    let file = match parse_file(source) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{}:{}: {}", path, error.line, error.message);
            std::process::exit(1);
        }
    };
    let program = match nulixc::check::check(&file) {
        Ok(program) => program,
        Err(error) => {
            eprintln!("{}:{}: {}", path, error.line, error.message);
            std::process::exit(1);
        }
    };
    let module = match nulixc::lower::lower(&program) {
        Ok(module) => module,
        Err(error) => {
            eprintln!("{}: {}", path, error.message);
            std::process::exit(3);
        }
    };
    // перевод обязан дать IR, который принимает проверщик; иначе это ошибка компилятора
    if let Err(error) = nulixc::verify::verify(&module) {
        eprintln!(
            "{}: внутренняя ошибка компилятора: проверщик отверг перевод: {}: {}",
            path, error.at, error.message
        );
        std::process::exit(3);
    }
    module
}

/// Почему исполнение остановилось — одной строкой.
fn stop_text(stop: &Stop) -> String {
    match stop {
        Stop::Crash(message) => format!("авария: {}", message),
        Stop::OutOfSteps => "исчерпан бюджет шагов".to_string(),
        Stop::Limit(message) => format!("предел интерпретатора: {}", message),
        Stop::InvalidIr(message) => format!("внутренняя ошибка: неверный IR: {}", message),
        Stop::Cancelled(log) => format!("задача отменена; уничтожено: {}", log.join(", ")),
    }
}

/// `nulixc run`: выполняет `func main()` (12.94). Бюджета шагов у программы нет, глубина
/// вызовов — как у интерпретатора по умолчанию.
fn run(path: &str, source: &str) {
    let module = compile(path, source);
    let entry = module.decls.iter().find_map(|d| match d {
        ir::Decl::Func(f) if f.name == "main" => Some(f),
        _ => None,
    });
    match entry {
        None => {
            eprintln!("{}: нет точки входа: func main() (12.94)", path);
            std::process::exit(1);
        }
        Some(f) if !f.params.is_empty() || f.result != ir::Type::Unit => {
            eprintln!(
                "{}: точка входа шага 2 — func main() без параметров и результата (12.94)",
                path
            );
            std::process::exit(1);
        }
        Some(_) => {}
    }
    let limits = Limits {
        steps: u64::MAX,
        ..Limits::default()
    };
    if let Err(stop) = interp::call(&module, "main", Vec::new(), limits) {
        eprintln!("{}: {}", path, stop_text(&stop));
        let code = if matches!(stop, Stop::InvalidIr(_)) {
            3
        } else {
            1
        };
        std::process::exit(code);
    }
}

/// `nulixc test`: выполняет тесты файла по порядку, каждый отдельно (раздел «Исполнение»).
fn test(path: &str, source: &str) {
    let module = compile(path, source);
    let results = match interp::run_tests(&module, Limits::default()) {
        Ok(results) => results,
        Err(stop) => {
            eprintln!("{}: {}", path, stop_text(&stop));
            std::process::exit(3);
        }
    };
    let mut failed = 0;
    let mut invalid = false;
    for r in &results {
        match &r.stop {
            None => println!("прошёл: {}", r.name),
            Some(stop) => {
                failed += 1;
                invalid |= matches!(stop, Stop::InvalidIr(_));
                println!("не прошёл: {} — {}", r.name, stop_text(stop));
            }
        }
    }
    println!(
        "тестов: {}, прошли: {}, не прошли: {}",
        results.len(),
        results.len() - failed,
        failed
    );
    if invalid {
        std::process::exit(3);
    }
    if failed > 0 {
        std::process::exit(1);
    }
}
