//! Работа на потоке с большим стеком.
//!
//! Разборщик рекурсивный. Его глубина ограничена пределом вложенности, но стека по умолчанию
//! на этот предел может не хватить: в отладочной сборке уровень вложенных блоков стоит
//! десятки килобайт. Поэтому компилятор работает на потоке со стеком `STACK_BYTES`.

/// Размер стека рабочего потока: с запасом в несколько раз на предел вложенности.
pub const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Стек интерпретатора. Его рекурсия идёт и по вызовам, и по вложенности блоков в каждом
/// вызове: глубина вызовов по умолчанию (1000) на наибольшую вложенность исходника (256) —
/// четверть миллиона уровней, а уровень стоит около 1,3 КБ стека в выпускной сборке. Память
/// стека занимается по мере надобности.
pub const INTERP_STACK_BYTES: usize = 1024 * 1024 * 1024;

/// Как `run`, но со стеком `bytes`; если поток с таким стеком система не даёт — со стеком
/// `STACK_BYTES`.
pub fn run_with<T, F>(bytes: usize, work: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    use std::sync::{Arc, Mutex};
    // работа достаётся тому потоку, который удалось создать
    let slot = Arc::new(Mutex::new(Some(work)));
    for size in [bytes, STACK_BYTES] {
        let mine = Arc::clone(&slot);
        let spawned = std::thread::Builder::new()
            .stack_size(size)
            .spawn(move || mine.lock().ok().and_then(|mut w| w.take()).map(|w| w()));
        if let Ok(handle) = spawned {
            match handle.join() {
                Ok(Some(value)) => return value,
                Ok(None) => break,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    }
    panic!("не удалось создать рабочий поток")
}

/// Выполняет работу на потоке с большим стеком и возвращает её результат.
/// Авария внутри работы продолжается в вызывающем потоке.
pub fn run<T, F>(work: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let handle = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(work)
        .expect("не удалось создать рабочий поток");
    match handle.join() {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// То же для работы, которая берёт данные вызывающего по ссылке: поток живёт, пока идёт
/// работа, поэтому данные не копируются. Копия глубоко вложенного значения сама шла бы
/// рекурсивно на стеке вызывающего.
pub fn run_scoped<T, F>(work: F) -> T
where
    F: FnOnce() -> T + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("не удалось создать рабочий поток");
        match handle.join() {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}
